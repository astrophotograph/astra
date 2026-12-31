//! Single-image upload for non-browser clients (`astra-cli`): register one
//! image, then stream its bytes through the push asset route.
//!
//! The push protocol ([`super::ingest`]) is a whole-collection sync — the
//! pushed set *is* the collection. A CLI dropping one stacked frame into a
//! collection must not have to know the rest of its membership, so this
//! route is additive instead:
//!
//! 1. `POST /api/upload/images` — body carries the file's blake3 hash and
//!    its metadata. If the caller already owns an image with exactly that
//!    content the existing row is reused (`created: false`, asset
//!    `present`), so a watch loop that restarts, or a file that is copied
//!    twice, never produces duplicates. A row registered for that content
//!    whose bytes never arrived (a run cut off mid-upload) is reused too
//!    (`created: false`, asset `needed`), so a chunked upload resumes into
//!    the same image. Otherwise a row is inserted with a server-minted id
//!    (`created: true`, asset `needed`). Either way the
//!    image is linked into the target collection — by id, or by name,
//!    creating the collection on first use — without touching the rest of
//!    that collection.
//! 2. `PUT /api/push/images/{id}/asset` — the existing hash-verified asset
//!    route stores the bytes. For FITS content it also fills in what the
//!    desktop importer would have ([`fits_enrichment`]): header map into
//!    `metadata`, target name as `summary`, exposure/frames/filter as
//!    `description` — only where the client left them blank.
//!
//! With `session_log: true` the image is also filed into the observation
//! log — the `astrolog` collection of the night it was taken
//! ([`super::session_log`]) — at step 1 when the content is already here,
//! otherwise at step 2 once the FITS headers have been read.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use diesel::prelude::*;
use serde::Deserialize;

use super::auth::AuthedUser;
use super::session_log::{self, SESSION_LOG_KEY};
use super::DaemonState;
use crate::commands::auto_import::{describe_stack, extract_target_name};
use crate::commands::collections::fetch_owned_collection;
use crate::commands::scan::parse_fits_metadata;
use crate::db::models::{Image, NewCollection, NewCollectionImage, NewImage};
use crate::db::schema::{collections, images};
use crate::db::{repository, DbPool};

#[derive(Debug, Deserialize)]
pub struct UploadImageBody {
    /// Display filename; any directory part is dropped.
    filename: String,
    /// blake3 of the file bytes, hex, optionally `blake3:`-prefixed.
    content_hash: String,
    content_type: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    /// Comma-separated, as the desktop stores them.
    tags: Option<String>,
    visibility: Option<String>,
    /// Link into this collection (must be the caller's) …
    collection_id: Option<String>,
    /// … or into the caller's collection with this name, created if absent.
    /// Ignored when `collection_id` is set.
    collection_name: Option<String>,
    /// JSON object string merged into `images.metadata`.
    metadata: Option<String>,
    /// Where the file lived on the client — kept in metadata and used as a
    /// target-name hint for FITS files without an OBJECT header (ASI Air
    /// and SharpCap put the target in the directory name).
    source_path: Option<String>,
    /// Also file the image into the observation log: the `astrolog`
    /// collection of the night its `DATE-OBS` falls in, created on first
    /// use ([`super::session_log`]). Independent of `collection_*`; an
    /// image without an observation date is not filed.
    #[serde(default)]
    session_log: bool,
}

enum UploadError {
    Bad(&'static str),
    CollectionNotFound,
    Db(String),
}

impl From<diesel::result::Error> for UploadError {
    fn from(e: diesel::result::Error) -> Self {
        Self::Db(e.to_string())
    }
}

impl UploadError {
    fn into_response(self) -> Response {
        match self {
            Self::Bad(message) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "bad request", "message": message })),
            )
                .into_response(),
            Self::CollectionNotFound => (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "collection not found" })),
            )
                .into_response(),
            Self::Db(e) => {
                log::error!("upload: {e}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": "internal error" })),
                )
                    .into_response()
            }
        }
    }
}

/// `blake3:<hex>` — the form `images.blob_id` holds (HoardFS `BlobId`
/// `Display`).
fn normalize_blob_id(hash: &str) -> Result<String, UploadError> {
    let hex = hash
        .trim()
        .trim_start_matches("blake3:")
        .to_ascii_lowercase();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UploadError::Bad(
            "content_hash must be 64 hex characters (blake3)",
        ));
    }
    Ok(format!("blake3:{hex}"))
}

fn basename(filename: &str) -> Result<String, UploadError> {
    let name = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(UploadError::Bad("filename is required"));
    }
    Ok(name)
}

/// MIME type from the extension; what the desktop importer would record.
pub fn content_type_for(filename: &str) -> &'static str {
    let ext = filename
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "fit" | "fits" | "fts" => "image/fits",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "tif" | "tiff" => "image/tiff",
        "xisf" => "application/x-xisf",
        _ => "application/octet-stream",
    }
}

/// Resolve (or create) the target collection. `Ok(None)` when the body
/// names none.
fn resolve_collection(
    conn: &mut SqliteConnection,
    user_id: &str,
    body: &UploadImageBody,
) -> Result<Option<(String, bool)>, UploadError> {
    if let Some(id) = body
        .collection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match fetch_owned_collection(conn, user_id, id).map_err(UploadError::Db)? {
            Some(c) => Ok(Some((c.id, false))),
            None => Err(UploadError::CollectionNotFound),
        };
    }
    let Some(name) = body
        .collection_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    // Case-insensitive match among the caller's live collections; the
    // oldest wins so repeated uploads always land in the same one.
    let existing: Option<String> = collections::table
        .filter(collections::user_id.eq(user_id))
        .filter(collections::archived.eq(false))
        .filter(
            diesel::dsl::sql::<diesel::sql_types::Bool>("lower(name) = lower(")
                .bind::<diesel::sql_types::Text, _>(name)
                .sql(")"),
        )
        .order(collections::created_at.asc())
        .select(collections::id)
        .first(conn)
        .optional()?;
    if let Some(id) = existing {
        return Ok(Some((id, false)));
    }

    let created = repository::create_collection(
        conn,
        &NewCollection {
            id: uuid::Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            name: name.to_string(),
            description: None,
            visibility: "private".to_string(),
            template: None,
            favorite: false,
            tags: None,
            metadata: None,
            archived: false,
        },
    )?;
    Ok(Some((created.id, true)))
}

fn link(
    conn: &mut SqliteConnection,
    collection_id: &str,
    image_id: &str,
) -> Result<(), UploadError> {
    if repository::is_image_in_collection(conn, collection_id, image_id)? {
        return Ok(());
    }
    repository::add_image_to_collection(
        conn,
        &NewCollectionImage {
            id: uuid::Uuid::new_v4().to_string(),
            collection_id: collection_id.to_string(),
            image_id: image_id.to_string(),
        },
    )?;
    Ok(())
}

/// Metadata key naming the content a registered-but-assetless image waits
/// for; lets a repeat registration find the pending row. Dropped once the
/// bytes land.
pub const PENDING_HASH_KEY: &str = "pending_content_hash";

/// Client metadata (a JSON object string, or nothing) plus `source_path`
/// and the pending content hash.
fn initial_metadata(body: &UploadImageBody, blob_id: &str) -> Result<Option<String>, UploadError> {
    let mut value = match body
        .metadata
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .filter(serde_json::Value::is_object)
            .ok_or(UploadError::Bad("metadata must be a JSON object"))?,
        None => serde_json::json!({}),
    };
    if let Some(path) = body
        .source_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        value["source_path"] = serde_json::Value::String(path.to_string());
    }
    value[PENDING_HASH_KEY] = serde_json::Value::String(blob_id.to_string());
    if body.session_log {
        value[SESSION_LOG_KEY] = serde_json::Value::Bool(true);
    }
    Ok(Some(value.to_string()))
}

fn register(
    db: &DbPool,
    user_id: &str,
    body: &UploadImageBody,
) -> Result<(StatusCode, serde_json::Value), UploadError> {
    let blob_id = normalize_blob_id(&body.content_hash)?;
    let filename = basename(&body.filename)?;
    let metadata = initial_metadata(body, &blob_id)?;
    let mut conn = db.get().map_err(|e| UploadError::Db(e.to_string()))?;

    conn.transaction::<_, UploadError, _>(|conn| {
        let collection = resolve_collection(conn, user_id, body)?;
        let collection_id = collection.as_ref().map(|(id, _)| id.clone());
        let collection_created = collection.as_ref().is_some_and(|(_, created)| *created);

        let existing: Option<String> = images::table
            .filter(images::user_id.eq(user_id))
            .filter(images::blob_id.eq(&blob_id))
            .order(images::created_at.asc())
            .select(images::id)
            .first(conn)
            .optional()?;
        // Registered earlier for this content, bytes never arrived.
        let pending: Option<String> = match existing {
            Some(_) => None,
            None => images::table
                .filter(images::user_id.eq(user_id))
                .filter(images::blob_id.is_null())
                .filter(images::metadata.like(format!(
                    "%{}%",
                    serde_json::json!({ PENDING_HASH_KEY: &blob_id })
                        .to_string()
                        .trim_matches(|c| c == '{' || c == '}')
                )))
                .order(images::created_at.asc())
                .select(images::id)
                .first(conn)
                .optional()?,
        };

        let (status, id, created, present) = match (existing, pending) {
            (Some(id), _) => (StatusCode::OK, id, false, true),
            (None, Some(id)) => (StatusCode::OK, id, false, false),
            (None, None) => {
                let content_type = body
                    .content_type
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| content_type_for(&filename).to_string());
                let image = repository::create_image(
                    conn,
                    &NewImage {
                        id: uuid::Uuid::new_v4().to_string(),
                        user_id: user_id.to_string(),
                        collection_id: collection_id.clone(),
                        filename: filename.clone(),
                        url: None,
                        summary: body.summary.clone().filter(|s| !s.trim().is_empty()),
                        description: body.description.clone().filter(|s| !s.trim().is_empty()),
                        content_type: Some(content_type),
                        favorite: false,
                        tags: body.tags.clone().filter(|s| !s.trim().is_empty()),
                        visibility: Some(
                            body.visibility
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| "private".to_string()),
                        ),
                        location: None,
                        annotations: None,
                        metadata,
                        thumbnail: None,
                        fits_url: None,
                        blob_id: None,
                    },
                )?;
                (StatusCode::CREATED, image.id, true, false)
            }
        };

        if let Some(cid) = &collection_id {
            link(conn, cid, &id)?;
        }

        // Observation log. Content already here has its headers in the
        // row, so it is filed now; a row still waiting for its bytes
        // carries the request forward to the asset route (a new row got
        // the marker from `initial_metadata`, a pending one may predate
        // this request).
        let mut session = None;
        if body.session_log && !created {
            let stored: Option<String> = images::table
                .find(&id)
                .select(images::metadata)
                .first(conn)?;
            let mut value = stored
                .as_deref()
                .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
                .unwrap_or_else(|| serde_json::json!({}));
            if present {
                session = session_log::file_image(conn, user_id, &id, &value)?;
            } else if let Some(obj) = value.as_object_mut() {
                obj.insert(SESSION_LOG_KEY.to_string(), serde_json::Value::Bool(true));
                diesel::update(images::table.find(&id))
                    .set(images::metadata.eq(Some(value.to_string())))
                    .execute(conn)?;
            }
        }

        Ok((
            status,
            serde_json::json!({
                "id": id,
                "created": created,
                "assetStatus": if present { "present" } else { "needed" },
                "collectionId": collection_id,
                "collectionCreated": collection_created,
                "sessionCollectionId": session.as_ref().map(|s| s.collection_id.clone()),
                "sessionDate": session.as_ref().map(|s| s.date.to_string()),
            }),
        ))
    })
}

/// `POST /api/upload/images` — see the module docs. 201 with
/// `assetStatus: "needed"` for a new image (follow with the asset PUT),
/// 200 with `"present"` when the caller already holds that content.
pub async fn create_upload(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Json(body): Json<UploadImageBody>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || register(&db, &user_id, &body)).await {
        Ok(Ok((status, value))) => (status, Json(value)).into_response(),
        Ok(Err(e)) => e.into_response(),
        Err(e) => UploadError::Db(format!("upload task: {e}")).into_response(),
    }
}

/// `GET /api/upload/images/by-hash/{blake3}` — the caller's image holding
/// exactly this content, if any. Read-only counterpart of the register
/// route's dedup (that one also files into a collection and creates a row
/// when nothing matches): what `astra-cli attach` uses to find the image a
/// local original was uploaded as, with no side effects.
pub async fn lookup_by_hash(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    axum::extract::Path(hash): axum::extract::Path<String>,
) -> Response {
    let blob_id = match normalize_blob_id(&hash) {
        Ok(id) => id,
        Err(e) => return e.into_response(),
    };
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let found = tokio::task::spawn_blocking(move || -> Result<Option<Image>, UploadError> {
        let mut conn = db.get().map_err(|e| UploadError::Db(e.to_string()))?;
        Ok(images::table
            .filter(images::user_id.eq(&user_id))
            .filter(images::blob_id.eq(&blob_id))
            .order(images::created_at.asc())
            .first::<Image>(&mut conn)
            .optional()?)
    })
    .await;
    match found {
        Ok(Ok(Some(image))) => {
            Json(super::api::image_out_linked(&state, image).await).into_response()
        }
        Ok(Ok(None)) => super::api::not_found(),
        Ok(Err(e)) => e.into_response(),
        Err(e) => UploadError::Db(format!("lookup task: {e}")).into_response(),
    }
}

// ============================================================================
// FITS enrichment at asset time
// ============================================================================

/// What a FITS asset contributes to its row, each part only where the row
/// has nothing yet.
#[derive(Debug, Default)]
pub struct FitsEnrichment {
    pub summary: Option<String>,
    pub description: Option<String>,
    pub headers: HashMap<String, String>,
}

/// A FITS primary HDU starts with the `SIMPLE  =` card; one header block
/// is the minimum size.
pub fn looks_like_fits(bytes: &[u8]) -> bool {
    bytes.len() >= 2880 && bytes.starts_with(b"SIMPLE  =")
}

/// Why the primary header of a FITS file cannot describe the bytes that
/// carry it, if it cannot. `None` for bytes that are not FITS and for a
/// header that is self-consistent.
///
/// Checked before an asset is stored: the FITS readers downstream (fitrs,
/// processinator) panic on some malformed headers, and a file whose header
/// is wrong cannot be previewed, solved or processed anyway. Seen in the
/// wild: a live-stack writer that put `NAXIS1 = 12919261629376`,
/// `NAXIS2 = 0` on a 3008×3008 frame.
pub fn fits_header_problem(bytes: &[u8]) -> Option<String> {
    if !looks_like_fits(bytes) {
        return None;
    }
    // Far beyond any real header; keeps a FITS-looking blob without an
    // END card from being scanned to its last byte.
    const MAX_CARDS: usize = 36 * 2000;

    let mut bitpix: Option<Result<i64, String>> = None;
    let mut naxis: Option<Result<i64, String>> = None;
    let mut axes: HashMap<usize, Result<i64, String>> = HashMap::new();
    let mut end_card = None;
    for (index, card) in bytes.chunks_exact(80).take(MAX_CARDS).enumerate() {
        let key = String::from_utf8_lossy(&card[..8]);
        let key = key.trim_end();
        if key == "END" {
            end_card = Some(index);
            break;
        }
        if &card[8..10] != b"= " {
            continue;
        }
        let integer = || {
            let text = String::from_utf8_lossy(&card[10..]);
            let text = text.split('/').next().unwrap_or("").trim().to_string();
            text.parse::<i64>().map_err(|_| text)
        };
        match key {
            "BITPIX" => bitpix = Some(integer()),
            "NAXIS" => naxis = Some(integer()),
            _ => {
                if let Some(n) = key
                    .strip_prefix("NAXIS")
                    .and_then(|n| n.parse::<usize>().ok())
                {
                    axes.insert(n, integer());
                }
            }
        }
    }

    let Some(end_card) = end_card else {
        return Some("the header has no END card".to_string());
    };
    let bitpix = match bitpix {
        Some(Ok(b)) if [8, 16, 32, 64, -32, -64].contains(&b) => b,
        Some(Ok(b)) => return Some(format!("BITPIX = {b} is not a FITS pixel type")),
        Some(Err(raw)) => return Some(format!("BITPIX = {raw} is not an integer")),
        None => return Some("the header has no BITPIX".to_string()),
    };
    let naxis = match naxis {
        Some(Ok(n)) if (0..=999).contains(&n) => n as usize,
        Some(Ok(n)) => return Some(format!("NAXIS = {n} is out of range")),
        Some(Err(raw)) => return Some(format!("NAXIS = {raw} is not an integer")),
        None => return Some("the header has no NAXIS".to_string()),
    };
    let mut lengths = Vec::with_capacity(naxis);
    for n in 1..=naxis {
        match axes.get(&n) {
            Some(Ok(len)) if *len >= 0 => lengths.push(*len as u64),
            Some(Ok(len)) => return Some(format!("NAXIS{n} = {len} is negative")),
            Some(Err(raw)) => return Some(format!("NAXIS{n} = {raw} is not an integer")),
            None => return Some(format!("NAXIS = {naxis} but the header has no NAXIS{n}")),
        }
    }
    // An empty primary HDU (NAXIS = 0, data in extensions) is fine, and so
    // is the random-groups convention (NAXIS1 = 0). An image with one axis
    // of length zero beside real ones has no pixels.
    if lengths.first().is_some_and(|first| *first != 0) {
        if let Some(n) = lengths.iter().position(|len| *len == 0) {
            let described = lengths
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(" x ");
            return Some(format!(
                "NAXIS{} = 0, so the header describes an image with no pixels ({described})",
                n + 1
            ));
        }
    }
    let header_len = ((end_card + 1) * 80).div_ceil(2880) as u64 * 2880;
    let available = (bytes.len() as u64).saturating_sub(header_len);
    if naxis == 0 || lengths[0] == 0 {
        // No primary image to size (random groups are sized by GCOUNT /
        // PCOUNT, which nothing here reads).
        return None;
    }
    match lengths
        .iter()
        .try_fold(bitpix.unsigned_abs() / 8, |acc, len| acc.checked_mul(*len))
    {
        None => Some("the header describes more data than any file holds".to_string()),
        Some(need) if need > available => Some(format!(
            "the header describes {need} bytes of image data but the file holds {available}"
        )),
        Some(_) => None,
    }
}

/// Parse the FITS headers of an asset that arrived for `image` and derive
/// the fields the desktop importer fills. `None` when the bytes are not
/// FITS or the row already carries headers (a desktop push sends the
/// header map itself — `BITPIX` is the tell).
pub fn fits_enrichment(image: &Image, bytes: &[u8]) -> Option<FitsEnrichment> {
    if !looks_like_fits(bytes) {
        return None;
    }
    let metadata = image
        .metadata
        .as_deref()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok());
    if metadata.as_ref().is_some_and(|m| m.get("BITPIX").is_some()) {
        return None;
    }

    // fitrs reads from a path; spool the bytes to a temp file.
    let mut tmp = tempfile::Builder::new()
        .prefix("astra-upload-")
        .suffix(".fits")
        .tempfile()
        .ok()?;
    std::io::Write::write_all(&mut tmp, bytes).ok()?;
    // The reader panics on some malformed headers; enrichment is optional.
    let parsed = match std::panic::catch_unwind(|| parse_fits_metadata(tmp.path())) {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => {
            log::warn!("fits enrichment for {}: {e}", image.id);
            return None;
        }
        Err(_) => {
            log::warn!("fits enrichment for {}: header parse panicked", image.id);
            return None;
        }
    };

    let hint = metadata
        .as_ref()
        .and_then(|m| m.get("source_path"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| image.filename.clone());
    let summary = extract_target_name(std::path::Path::new(&hint), &parsed);
    let description = describe_stack(&image.filename, &parsed);

    Some(FitsEnrichment {
        summary,
        description,
        headers: parsed.raw_headers,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::daemon::auth::mint_token;
    use crate::daemon::ingest::CONTENT_HASH_HEADER;
    use crate::db::test_support::{insert_user, test_pool};
    use axum::body::to_bytes;
    use std::sync::Mutex;
    use tower::ServiceExt;

    fn tiny_png(seed: u8) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(32, 32, image::Rgb([seed, 120, 220]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    /// Minimal valid FITS: a 2×2 16-bit primary image with a few headers.
    pub(crate) fn tiny_fits(object: Option<&str>) -> Vec<u8> {
        tiny_fits_with(object, None)
    }

    /// [`tiny_fits`] with a `DATE-OBS` card.
    pub(crate) fn tiny_fits_dated(object: &str, date_obs: &str) -> Vec<u8> {
        tiny_fits_with(Some(object), Some(date_obs))
    }

    /// A FITS file with the header a buggy live-stack writer produced:
    /// real pixel data behind `NAXIS1 = 12919261629376`, `NAXIS2 = 0`.
    /// fitrs panics on it.
    pub(crate) fn malformed_fits() -> Vec<u8> {
        let mut out = Vec::new();
        for card in [
            "SIMPLE  =                    T / file does conform to FITS standard",
            "BITPIX  =                  -32 / number of bits per data pixel",
            "NAXIS   =                    2 / number of data axes",
            "NAXIS1  =       12919261629376 / length of data axis 1",
            "NAXIS2  =                    0 / length of data axis 2",
            "DATE-OBS= '2026-11-29T03:47:35.705' / Time of observation (UTC)",
            "OBJECT  = 'SH2-240 '           / Name of the object of interest",
            "END",
        ] {
            out.extend(format!("{card:<80}").into_bytes());
        }
        out.resize(2880, b' ');
        out.resize(2880 * 2, 0);
        out
    }

    /// A filter stack as a live-stacking program writes it: `size`x`size`
    /// 32-bit float, sky noise with one bright square, and the headers
    /// that say which target, filter and night it is. `seed` moves the
    /// square and the noise, so two files differ in content.
    pub(crate) fn filter_fits(
        object: &str,
        filter: Option<&str>,
        date_obs: &str,
        size: usize,
        seed: u64,
    ) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut noise = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        };
        let at = 2 + (seed as usize * 5) % size.saturating_sub(8).max(1);
        let mut pixels = Vec::with_capacity(size * size);
        for y in 0..size {
            for x in 0..size {
                let square = (at..at + 4).contains(&x) && (at..at + 4).contains(&y);
                pixels.push(if square {
                    5000.0
                } else {
                    100.0 + 20.0 * noise()
                });
            }
        }
        stack_fits(object, filter, date_obs, size, size, &pixels)
    }

    /// A stack file of the given pixels (row major, `width` x `height`),
    /// with the headers a live-stacking program writes.
    pub(crate) fn stack_fits(
        object: &str,
        filter: Option<&str>,
        date_obs: &str,
        width: usize,
        height: usize,
        pixels: &[f32],
    ) -> Vec<u8> {
        assert_eq!(pixels.len(), width * height);
        let mut cards: Vec<String> = vec![
            "SIMPLE  =                    T".into(),
            "BITPIX  =                  -32".into(),
            "NAXIS   =                    2".into(),
            format!("NAXIS1  = {width:>20}"),
            format!("NAXIS2  = {height:>20}"),
            "EXPTIME =                 90.0".into(),
            "IMGCOUNT=                   17".into(),
            format!("OBJECT  = '{object:<8}'"),
            format!("DATE-OBS= '{date_obs}'"),
        ];
        if let Some(filter) = filter {
            cards.push(format!("FILTER  = '{filter:<8}'"));
        }
        cards.push("END".into());
        let mut out = Vec::new();
        for card in cards {
            out.extend(format!("{card:<80}").into_bytes());
        }
        out.resize(2880, b' ');
        for value in pixels {
            out.extend(value.to_be_bytes());
        }
        let padded = out.len().div_ceil(2880) * 2880;
        out.resize(padded, 0);
        out
    }

    fn tiny_fits_with(object: Option<&str>, date_obs: Option<&str>) -> Vec<u8> {
        let mut cards: Vec<String> = vec![
            "SIMPLE  =                    T".into(),
            "BITPIX  =                   16".into(),
            "NAXIS   =                    2".into(),
            "NAXIS1  =                    2".into(),
            "NAXIS2  =                    2".into(),
            "EXPTIME =                 10.0".into(),
            "NCOMBINE=                   20".into(),
            "FILTER  = 'LP      '".into(),
        ];
        if let Some(object) = object {
            cards.push(format!("OBJECT  = '{object:<8}'"));
        }
        if let Some(date_obs) = date_obs {
            cards.push(format!("DATE-OBS= '{date_obs}'"));
        }
        cards.push("END".into());
        let mut out = Vec::new();
        for card in cards {
            out.extend(format!("{card:<80}").into_bytes());
        }
        out.resize(2880, b' ');
        out.resize(2880 * 2, 0);
        out
    }

    fn hash_of(bytes: &[u8]) -> String {
        hoardfs_core::BlobId::from_hash(blake3::hash(bytes)).to_hex()
    }

    pub(crate) async fn seeded() -> (Arc<DaemonState>, tempfile::TempDir, String, String) {
        let tmp = tempfile::tempdir().unwrap();
        let db = test_pool();
        insert_user(&db, "alice");
        insert_user(&db, "bob");
        let alice = mint_token(&db, "alice", "t").unwrap().token;
        let bob = mint_token(&db, "bob", "t").unwrap().token;
        let mut hfs = hoardfs_volume::HoardFs::init(&tmp.path().join("hoardfs"))
            .await
            .unwrap();
        hfs.set_variant_pipeline(hoardfs_variant::VariantPipeline::new().with_image_generator());
        let state = Arc::new(DaemonState {
            db,
            hoardfs: Arc::new(Mutex::new(hfs)),
            oidc: None,
            limits: Default::default(),
            session_key: [7u8; 32],
            processing: Default::default(),
            tetra3_db: None,
            tetra3_cache: Default::default(),
            uploads_dir: std::env::temp_dir().join("astra-test-uploads"),
            handles: Default::default(),
            signer: None,
            mailer: Arc::new(crate::mail::LogMailer::default()),
            magic: Default::default(),
            refine: Default::default(),
            versions: Default::default(),
        });
        (state, tmp, alice, bob)
    }

    pub(crate) async fn send(
        router: &axum::Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Vec<u8>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, serde_json::Value) {
        let mut req = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json");
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let resp = router
            .clone()
            .oneshot(req.body(axum::body::Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, value)
    }

    async fn register_json(
        router: &axum::Router,
        token: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        send(
            router,
            "POST",
            "/api/upload/images",
            token,
            body.to_string().into_bytes(),
            &[],
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn upload_registers_stores_and_dedups_by_content() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let png = tiny_png(1);
        let hash = hash_of(&png);

        let (status, first) = register_json(
            &router,
            &alice,
            serde_json::json!({
                "filename": "/mnt/seestar/MyWorks/M42/Stacked_120_M42.jpg",
                "content_hash": format!("blake3:{hash}"),
                "tags": "seestar, m42",
                "collection_name": "Seestar",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        assert_eq!(first["created"], true);
        assert_eq!(first["assetStatus"], "needed");
        assert_eq!(first["collectionCreated"], true);
        let id = first["id"].as_str().unwrap().to_string();
        let collection_id = first["collectionId"].as_str().unwrap().to_string();

        let (status, image) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            image["filename"], "Stacked_120_M42.jpg",
            "directory part dropped"
        );
        assert_eq!(image["content_type"], "image/jpeg");
        assert_eq!(image["tags"], "seestar, m42");
        assert_eq!(image["visibility"], "private");

        let (status, stored) = send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            png.clone(),
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        assert_eq!(stored["status"], "stored");

        // Same bytes again (watch loop restarted, file copied twice): reused,
        // and the collection name matches case-insensitively.
        let (status, again) = register_json(
            &router,
            &alice,
            serde_json::json!({
                "filename": "copy-of-M42.jpg",
                "content_hash": hash,
                "collection_name": "seestar",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["created"], false);
        assert_eq!(again["assetStatus"], "present");
        assert_eq!(again["id"], id);
        assert_eq!(again["collectionId"], collection_id);
        assert_eq!(again["collectionCreated"], false);

        let (_, detail) = send(
            &router,
            "GET",
            &format!("/api/collections/{collection_id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(detail["images"].as_array().unwrap().len(), 1);
        let (_, all) = send(&router, "GET", "/api/collections", &alice, vec![], &[]).await;
        assert_eq!(all.as_array().unwrap().len(), 1, "one collection, not two");

        // Bob's identical bytes are Bob's own image; Alice's collection is
        // invisible to him.
        let (status, bobs) = register_json(
            &router,
            &bob,
            serde_json::json!({ "filename": "mine.jpg", "content_hash": hash }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_ne!(bobs["id"], id);
        let (status, _) = register_json(
            &router,
            &bob,
            serde_json::json!({
                "filename": "mine.jpg",
                "content_hash": hash,
                "collection_id": collection_id,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pending_registration_is_reused_until_the_asset_lands() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let png = tiny_png(3);
        let hash = hash_of(&png);
        let body = serde_json::json!({ "filename": "Stack_M31.fit", "content_hash": hash });

        let (status, first) = register_json(&router, &alice, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = first["id"].as_str().unwrap().to_string();

        // Cut off before the bytes arrived; the next run lands on the same row.
        let (status, again) = register_json(&router, &alice, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["id"], id);
        assert_eq!(again["created"], false);
        assert_eq!(again["assetStatus"], "needed");

        // Another user's pending row is theirs alone.
        let (status, bobs) = register_json(&router, &bob, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_ne!(bobs["id"], id);

        let (_, image) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        let meta: serde_json::Value =
            serde_json::from_str(image["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(meta[PENDING_HASH_KEY], format!("blake3:{hash}"));

        let (status, _) = send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            png.clone(),
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, image) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        let meta: serde_json::Value =
            serde_json::from_str(image["metadata"].as_str().unwrap()).unwrap();
        assert!(
            meta.get(PENDING_HASH_KEY).is_none(),
            "dropped once stored: {meta}"
        );
        let (status, third) = register_json(&router, &alice, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(third["assetStatus"], "present");
        assert_eq!(third["id"], id);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn upload_validates_hash_and_filename() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        for body in [
            serde_json::json!({ "filename": "a.fit", "content_hash": "nope" }),
            serde_json::json!({ "filename": "   ", "content_hash": "0".repeat(64) }),
            serde_json::json!({ "filename": "a.fit", "content_hash": "0".repeat(64), "metadata": "[1]" }),
        ] {
            let (status, _) = register_json(&router, &alice, body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fits_asset_fills_summary_description_and_headers() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let fits = tiny_fits(Some("M42 (Orion Nebula)"));
        let hash = hash_of(&fits);

        let (status, reg) = register_json(
            &router,
            &alice,
            serde_json::json!({
                "filename": "Stack_16bits_20frames_200s.fit",
                "content_hash": hash,
                "source_path": "/asiair/Autorun/Light/M42/Stacked/Stack_16bits_20frames_200s.fit",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{reg}");
        let id = reg["id"].as_str().unwrap().to_string();

        let (status, stored) = send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            fits,
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");

        let (_, image) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(
            image["summary"], "M42",
            "OBJECT header, parenthetical stripped"
        );
        let description = image["description"].as_str().unwrap();
        assert!(description.contains("10.0s exposure"), "{description}");
        assert!(description.contains("20 frames stacked"), "{description}");
        assert!(description.contains("Filter: LP"), "{description}");
        let metadata: serde_json::Value =
            serde_json::from_str(image["metadata"].as_str().unwrap()).unwrap();
        assert!(metadata.get("BITPIX").is_some(), "{metadata}");
        assert!(metadata.get("NCOMBINE").is_some(), "{metadata}");
        assert_eq!(
            metadata["source_path"],
            "/asiair/Autorun/Light/M42/Stacked/Stack_16bits_20frames_200s.fit"
        );
        assert!(metadata.get("hoardfs").is_some(), "server placement kept");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fits_without_object_falls_back_to_the_source_directory() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let fits = tiny_fits(None);
        let hash = hash_of(&fits);
        let (_, reg) = register_json(
            &router,
            &alice,
            serde_json::json!({
                "filename": "Stacked_42.fit",
                "content_hash": hash,
                "summary": "  ",
                "source_path": "/asiair/Autorun/Light/NGC 7000/Stacked/Stacked_42.fit",
            }),
        )
        .await;
        let id = reg["id"].as_str().unwrap().to_string();
        send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            fits,
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        let (_, image) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(image["summary"], "NGC 7000");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn client_summary_wins_over_fits_enrichment() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let fits = tiny_fits(Some("M42"));
        let hash = hash_of(&fits);
        let (_, reg) = register_json(
            &router,
            &alice,
            serde_json::json!({
                "filename": "x.fit",
                "content_hash": hash,
                "summary": "Orion, first light",
                "description": "hand-written",
            }),
        )
        .await;
        let id = reg["id"].as_str().unwrap().to_string();
        send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            fits,
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        let (_, image) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(image["summary"], "Orion, first light");
        assert_eq!(image["description"], "hand-written");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lookup_by_hash_finds_only_the_callers_stored_image() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state);
        let png = tiny_png(3);
        let hash = hash_of(&png);
        let by_hash = format!("/api/upload/images/by-hash/{hash}");

        // Nothing registered yet
        let (status, _) = send(&router, "GET", &by_hash, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (_, registered) = register_json(
            &router,
            &alice,
            serde_json::json!({ "filename": "m42.png", "content_hash": hash }),
        )
        .await;
        let id = registered["id"].as_str().unwrap().to_string();
        // Registered but bytes not stored: still not found (blob_id unset)
        let (status, _) = send(&router, "GET", &by_hash, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            png,
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        let (status, image) = send(&router, "GET", &by_hash, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert_eq!(image["id"], id);

        // Prefixed form accepted; other users see nothing; junk is a 400
        let (status, _) = send(
            &router,
            "GET",
            &format!("/api/upload/images/by-hash/blake3:{hash}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(&router, "GET", &by_hash, &bob, vec![], &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = send(
            &router,
            "GET",
            "/api/upload/images/by-hash/nope",
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// Register + PUT one file for `token`; returns (image id, register
    /// response, asset response).
    pub(crate) async fn upload_bytes(
        router: &axum::Router,
        token: &str,
        filename: &str,
        bytes: Vec<u8>,
        session_log: bool,
    ) -> (String, serde_json::Value, serde_json::Value) {
        let hash = hash_of(&bytes);
        let (status, reg) = register_json(
            router,
            token,
            serde_json::json!({
                "filename": filename,
                "content_hash": hash,
                "session_log": session_log,
            }),
        )
        .await;
        assert!(status.is_success(), "{reg}");
        let id = reg["id"].as_str().unwrap().to_string();
        if reg["assetStatus"] == "present" {
            return (id, reg, serde_json::Value::Null);
        }
        let (status, stored) = send(
            router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            token,
            bytes,
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        (id, reg, stored)
    }

    /// (name, template, image ids) of every collection `user` owns.
    fn collections_of(
        state: &DaemonState,
        user: &str,
    ) -> Vec<(String, Option<String>, Vec<String>)> {
        use crate::db::schema::collection_images;
        let mut conn = state.db.get().unwrap();
        let rows: Vec<(String, String, Option<String>)> = collections::table
            .filter(collections::user_id.eq(user))
            .order(collections::name.asc())
            .select((collections::id, collections::name, collections::template))
            .load(&mut conn)
            .unwrap();
        rows.into_iter()
            .map(|(id, name, template)| {
                let mut members: Vec<String> = collection_images::table
                    .filter(collection_images::collection_id.eq(&id))
                    .select(collection_images::image_id)
                    .load(&mut conn)
                    .unwrap();
                members.sort();
                (name, template, members)
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_log_files_a_fits_under_its_night_once_the_bytes_land() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());

        // 04:09 UTC on the 15th is the night of the 14th.
        let (first, reg, stored) = upload_bytes(
            &router,
            &alice,
            "IC 1848-H.fits",
            tiny_fits_dated("IC 1848", "2026-12-15T04:09:52.877"),
            true,
        )
        .await;
        assert!(reg["sessionDate"].is_null(), "no headers at registration");
        assert_eq!(stored["session_date"], "2026-12-14", "{stored}");
        assert!(stored["session_collection_id"].is_string(), "{stored}");

        // Same night, later frame: same session, no second collection.
        let (second, _, stored) = upload_bytes(
            &router,
            &alice,
            "IC 1848-O.fits",
            tiny_fits_dated("IC 1848", "2026-12-15T05:30:00"),
            true,
        )
        .await;
        assert_eq!(stored["session_date"], "2026-12-14");

        // Not asked for: stays out of the log. No date: nothing to file.
        let (_, _, stored) = upload_bytes(
            &router,
            &alice,
            "M42-H.fits",
            tiny_fits_dated("M42", "2026-12-16T02:00:00"),
            false,
        )
        .await;
        assert!(stored["session_date"].is_null(), "{stored}");
        let (_, _, stored) =
            upload_bytes(&router, &alice, "undated.fit", tiny_fits(Some("M31")), true).await;
        assert!(stored["session_date"].is_null(), "{stored}");

        let mut expected = vec![first.clone(), second.clone()];
        expected.sort();
        assert_eq!(
            collections_of(&state, "alice"),
            vec![(
                "2026-12-14".to_string(),
                Some("astrolog".to_string()),
                expected
            )]
        );

        // The marker never outlives the upload.
        let (_, image) = send(
            &router,
            "GET",
            &format!("/api/images/{first}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        let metadata = image["metadata"].as_str().unwrap();
        assert!(!metadata.contains(SESSION_LOG_KEY), "{metadata}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_log_files_known_content_at_registration() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let fits = tiny_fits_dated("NGC 1499", "2026-11-05T05:07:23.371498");

        let (id, _, _) = upload_bytes(&router, &alice, "Stacked.fit", fits.clone(), false).await;
        assert!(collections_of(&state, "alice").is_empty());

        // Same bytes again, now asking for the log: filed on the spot,
        // and a third time changes nothing.
        for _ in 0..2 {
            let (again, reg, _) =
                upload_bytes(&router, &alice, "Stacked.fit", fits.clone(), true).await;
            assert_eq!(again, id);
            assert_eq!(reg["assetStatus"], "present");
            assert_eq!(reg["sessionDate"], "2026-11-04", "{reg}");
        }
        assert_eq!(
            collections_of(&state, "alice"),
            vec![(
                "2026-11-04".to_string(),
                Some("astrolog".to_string()),
                vec![id]
            )]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_log_request_survives_a_pending_registration() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let fits = tiny_fits_dated("M 33", "2026-11-02T02:58:39");
        let hash = hash_of(&fits);

        // Registered without the log, bytes never sent …
        let (status, first) = register_json(
            &router,
            &alice,
            serde_json::json!({ "filename": "M33.fit", "content_hash": hash }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        // … then the retry asks for it: same row, filed when bytes land.
        let (id, reg, stored) = upload_bytes(&router, &alice, "M33.fit", fits, true).await;
        assert_eq!(id, first["id"].as_str().unwrap());
        assert_eq!(reg["created"], false);
        assert_eq!(stored["session_date"], "2026-11-01", "{stored}");
        assert_eq!(collections_of(&state, "alice").len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backfill_files_unfiled_visible_images_and_is_repeatable() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());

        let (a1, _, _) = upload_bytes(
            &router,
            &alice,
            "a1.fit",
            tiny_fits_dated("M 31", "2026-11-06T02:10:20"),
            false,
        )
        .await;
        let (a2, _, _) = upload_bytes(
            &router,
            &alice,
            "a2.fit",
            tiny_fits_dated("M 45", "2026-11-06T04:27:43"),
            false,
        )
        .await;
        let (a3, _, _) = upload_bytes(
            &router,
            &alice,
            "a3.fit",
            tiny_fits_dated("M 42", "2026-11-04T07:40:01"),
            false,
        )
        .await;
        // Hidden on purpose, undated, and someone else's: all left alone.
        let (hidden, _, _) = upload_bytes(
            &router,
            &alice,
            "hidden.fit",
            tiny_fits_dated("M 1", "2026-11-06T03:00:00"),
            false,
        )
        .await;
        diesel::update(images::table.find(&hidden))
            .set(images::hidden.eq(true))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
        upload_bytes(&router, &alice, "preview.png", tiny_png(9), false).await;
        upload_bytes(
            &router,
            &bob,
            "bob.fit",
            tiny_fits_dated("M 13", "2026-11-06T02:00:00"),
            false,
        )
        .await;

        let backfill = |body: serde_json::Value| {
            let router = router.clone();
            let alice = alice.clone();
            async move {
                send(
                    &router,
                    "POST",
                    "/api/session-log/backfill",
                    &alice,
                    body.to_string().into_bytes(),
                    &[],
                )
                .await
            }
        };

        let (status, dry) = backfill(serde_json::json!({ "dry_run": true })).await;
        assert_eq!(status, StatusCode::OK, "{dry}");
        assert_eq!(dry["filed"], 3, "{dry}");
        assert_eq!(dry["withoutDate"], 1, "{dry}");
        assert_eq!(dry["collectionsCreated"], 2, "{dry}");
        assert!(
            collections_of(&state, "alice").is_empty(),
            "dry run writes nothing"
        );

        let (status, bad) = backfill(serde_json::json!({ "since": "November" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        let (_, future) = backfill(serde_json::json!({ "since": "2999-01-01" })).await;
        assert_eq!(future["filed"], 0, "{future}");

        let (status, done) = backfill(serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{done}");
        assert_eq!(done["filed"], 3, "{done}");
        assert_eq!(done["collectionsCreated"], 2, "{done}");
        let mut night = vec![a1, a2];
        night.sort();
        assert_eq!(
            collections_of(&state, "alice"),
            vec![
                (
                    "2026-11-03".to_string(),
                    Some("astrolog".to_string()),
                    vec![a3]
                ),
                (
                    "2026-11-05".to_string(),
                    Some("astrolog".to_string()),
                    night
                ),
            ]
        );
        assert!(collections_of(&state, "bob").is_empty());

        let (_, again) = backfill(serde_json::json!({})).await;
        assert_eq!(again["filed"], 0, "{again}");
        assert_eq!(collections_of(&state, "alice").len(), 2);
    }

    #[test]
    fn fits_header_problem_spots_headers_that_do_not_fit_their_file() {
        assert_eq!(fits_header_problem(&tiny_fits(Some("M42"))), None);
        assert_eq!(fits_header_problem(&tiny_png(1)), None, "not FITS");

        let problem = fits_header_problem(&malformed_fits()).unwrap();
        assert!(problem.contains("NAXIS2 = 0"), "{problem}");

        // A header for a 2000 x 2000 frame on a two-block file.
        let truncated = String::from_utf8(tiny_fits(Some("M42")))
            .unwrap()
            .replace(
                "NAXIS1  =                    2",
                "NAXIS1  =                 2000",
            )
            .replace(
                "NAXIS2  =                    2",
                "NAXIS2  =                 2000",
            )
            .into_bytes();
        let problem = fits_header_problem(&truncated).unwrap();
        assert!(problem.contains("8000000 bytes"), "{problem}");

        // An empty primary HDU is a normal multi-extension file.
        let empty_primary = String::from_utf8(tiny_fits(None))
            .unwrap()
            .replace(
                "NAXIS   =                    2",
                "NAXIS   =                    0",
            )
            .into_bytes();
        assert_eq!(fits_header_problem(&empty_primary), None);

        let mut no_end = b"SIMPLE  =                    T".to_vec();
        no_end.resize(2880 * 2, b' ');
        assert_eq!(
            fits_header_problem(&no_end).as_deref(),
            Some("the header has no END card")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn malformed_fits_is_refused_and_leaves_storage_usable() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let bad = malformed_fits();
        let hash = hash_of(&bad);

        let (status, reg) = register_json(
            &router,
            &alice,
            serde_json::json!({
                "filename": "SH2-240-R_OSC.fits",
                "content_hash": hash,
                "session_log": true,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{reg}");
        let id = reg["id"].as_str().unwrap().to_string();

        let (status, refused) = send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            bad,
            &[(CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(refused["error"], "malformed FITS");
        assert!(
            refused["message"].as_str().unwrap().contains("NAXIS2 = 0"),
            "{refused}"
        );

        // The row registered for it is gone, nothing was filed …
        let (status, _) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(collections_of(&state, "alice").is_empty());

        // … and the next upload goes through: storage is not poisoned.
        let (_, _, stored) = upload_bytes(
            &router,
            &alice,
            "good.fit",
            tiny_fits_dated("M 42", "2026-11-29T03:47:35"),
            true,
        )
        .await;
        assert_eq!(stored["status"], "stored", "{stored}");
        assert_eq!(stored["session_date"], "2026-11-28");
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type_for("a.FIT"), "image/fits");
        assert_eq!(content_type_for("a.jpeg"), "image/jpeg");
        assert_eq!(content_type_for("a.xisf"), "application/x-xisf");
        assert_eq!(content_type_for("noext"), "application/octet-stream");
    }
}

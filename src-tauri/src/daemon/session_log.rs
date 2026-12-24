//! Observation-log filing: put an image into the collection of the night
//! it was taken.
//!
//! The Observations page lists collections whose template is `astrolog`,
//! one per observing night, named `YYYY-MM-DD`. The desktop importers
//! (`commands::scan`, `commands::auto_import`) created those as they
//! imported. The hosted daemon had no counterpart, so images that arrived
//! through `astra-cli` landed in the library without a session. This
//! module is that counterpart, with the same night rule
//! ([`get_session_date`]: a frame taken before 12:00 belongs to the
//! previous date) and the same collection naming, so desktop-era and
//! upload-era sessions share one list.
//!
//! Three callers:
//!
//! - the upload register route, for content the server already holds
//!   (the headers are in `images.metadata`, so it files on the spot);
//! - the asset route, for content that is arriving: the register route
//!   leaves [`SESSION_LOG_KEY`] in the row's metadata and the asset route
//!   consumes it once the FITS headers are known;
//! - [`backfill_route`], for images uploaded before any of this existed.
//!
//! Filing is additive and idempotent: it links the image into the session
//! collection (creating it on first use) and touches nothing else.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::NaiveDate;
use diesel::prelude::*;
use serde::Deserialize;

use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::scan::{extract_string_value, generate_collection_name, get_session_date};
use crate::db::models::{NewCollection, NewCollectionImage};
use crate::db::repository;
use crate::db::schema::{collection_images, collections, images};

/// Metadata key the register route leaves on a row whose bytes are still
/// to come: "file this into the observation log once the headers are
/// known". Dropped by the asset route.
pub const SESSION_LOG_KEY: &str = "file_in_session_log";

/// Template of the collections the Observations page lists.
pub const SESSION_TEMPLATE: &str = "astrolog";

/// The observing night an image belongs to, from its stored metadata:
/// `date_obs` (what the desktop importer recorded) or the raw `DATE-OBS`
/// header (what FITS enrichment records, in fitrs debug form).
pub fn session_date_of(metadata: &serde_json::Value) -> Option<NaiveDate> {
    ["date_obs", "DATE-OBS"].iter().find_map(|key| {
        let raw = metadata.get(key)?.as_str()?;
        let value = extract_string_value(raw)?;
        get_session_date(value.trim().trim_end_matches('Z'))
    })
}

fn find_session_collection(
    conn: &mut SqliteConnection,
    user_id: &str,
    date: NaiveDate,
) -> QueryResult<Option<String>> {
    // An archived session is still that night's session: file into it
    // rather than growing a second one beside it.
    collections::table
        .filter(collections::user_id.eq(user_id))
        .filter(collections::name.eq(generate_collection_name(&date, None)))
        .filter(collections::template.eq(SESSION_TEMPLATE))
        .order((collections::archived.asc(), collections::created_at.asc()))
        .select(collections::id)
        .first(conn)
        .optional()
}

/// The caller's session collection for `date`, created if absent.
/// Returns `(id, created)`.
fn session_collection(
    conn: &mut SqliteConnection,
    user_id: &str,
    date: NaiveDate,
) -> QueryResult<(String, bool)> {
    if let Some(id) = find_session_collection(conn, user_id, date)? {
        return Ok((id, false));
    }
    let created = repository::create_collection(
        conn,
        &NewCollection {
            id: uuid::Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            name: generate_collection_name(&date, None),
            description: Some(format!("Observing session {date}")),
            visibility: "private".to_string(),
            template: Some(SESSION_TEMPLATE.to_string()),
            favorite: false,
            tags: Some("session".to_string()),
            metadata: Some(
                serde_json::json!({
                    "session_date": date.to_string(),
                    "auto_imported": true,
                    "source": "upload",
                })
                .to_string(),
            ),
            archived: false,
        },
    )?;
    Ok((created.id, true))
}

/// Where [`file_image`] put an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filed {
    pub collection_id: String,
    pub date: NaiveDate,
    pub collection_created: bool,
}

/// Link `image_id` into the session collection of the night `metadata`
/// dates it to. `Ok(None)` when the metadata carries no usable date (a
/// JPEG, a FITS without `DATE-OBS`): such an image is simply not filed.
pub fn file_image(
    conn: &mut SqliteConnection,
    user_id: &str,
    image_id: &str,
    metadata: &serde_json::Value,
) -> QueryResult<Option<Filed>> {
    let Some(date) = session_date_of(metadata) else {
        return Ok(None);
    };
    let (collection_id, collection_created) = session_collection(conn, user_id, date)?;
    if !repository::is_image_in_collection(conn, &collection_id, image_id)? {
        repository::add_image_to_collection(
            conn,
            &NewCollectionImage {
                id: uuid::Uuid::new_v4().to_string(),
                collection_id: collection_id.clone(),
                image_id: image_id.to_string(),
            },
        )?;
    }
    Ok(Some(Filed {
        collection_id,
        date,
        collection_created,
    }))
}

// ============================================================================
// Backfill
// ============================================================================

#[derive(Debug, Default, Deserialize)]
pub struct BackfillBody {
    /// Report what would be filed without writing.
    #[serde(default)]
    dry_run: bool,
    /// Only images added to the library on or after this date
    /// (`YYYY-MM-DD`, by `created_at`).
    since: Option<String>,
}

#[derive(Debug, Default)]
struct SessionTally {
    collection_id: Option<String>,
    created: bool,
    images: usize,
}

/// File every visible image of `user_id` that has an observation date and
/// sits in no session collection yet. Hidden images are left alone: they
/// were put out of sight on purpose.
fn backfill(
    conn: &mut SqliteConnection,
    user_id: &str,
    since: Option<NaiveDate>,
    dry_run: bool,
) -> QueryResult<serde_json::Value> {
    conn.transaction(|conn| {
        let session_ids: Vec<String> = collections::table
            .filter(collections::user_id.eq(user_id))
            .filter(collections::template.eq(SESSION_TEMPLATE))
            .select(collections::id)
            .load(conn)?;
        let mut filed_already: HashSet<String> = HashSet::new();
        // Chunked: SQLite caps bound parameters per statement.
        for chunk in session_ids.chunks(500) {
            filed_already.extend(
                collection_images::table
                    .filter(collection_images::collection_id.eq_any(chunk))
                    .select(collection_images::image_id)
                    .load::<String>(conn)?,
            );
        }

        let mut query = images::table
            .filter(images::user_id.eq(user_id))
            .filter(images::hidden.eq(false))
            .select((images::id, images::metadata))
            .order(images::created_at.asc())
            .into_boxed();
        if let Some(since) = since {
            query = query.filter(images::created_at.ge(since.and_time(chrono::NaiveTime::MIN)));
        }
        let candidates: Vec<(String, Option<String>)> = query.load(conn)?;

        let mut sessions: BTreeMap<NaiveDate, SessionTally> = BTreeMap::new();
        let mut filed = 0usize;
        let mut without_date = 0usize;
        for (image_id, metadata) in candidates {
            if filed_already.contains(&image_id) {
                continue;
            }
            let metadata = metadata
                .as_deref()
                .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
                .unwrap_or(serde_json::Value::Null);
            let Some(date) = session_date_of(&metadata) else {
                without_date += 1;
                continue;
            };
            let tally = sessions.entry(date).or_default();
            if dry_run {
                if tally.images == 0 {
                    tally.collection_id = find_session_collection(conn, user_id, date)?;
                    tally.created = tally.collection_id.is_none();
                }
            } else if let Some(done) = file_image(conn, user_id, &image_id, &metadata)? {
                tally.created |= done.collection_created;
                tally.collection_id = Some(done.collection_id);
            }
            tally.images += 1;
            filed += 1;
        }

        Ok(serde_json::json!({
            "dryRun": dry_run,
            "filed": filed,
            "withoutDate": without_date,
            "collectionsCreated": sessions.values().filter(|s| s.created).count(),
            "sessions": sessions
                .iter()
                .map(|(date, s)| serde_json::json!({
                    "date": date.to_string(),
                    "collectionId": s.collection_id,
                    "created": s.created,
                    "images": s.images,
                }))
                .collect::<Vec<_>>(),
        }))
    })
}

/// `POST /api/session-log/backfill` — file the caller's unfiled images
/// into their observing sessions. Body (optional): `{ "dry_run": bool,
/// "since": "YYYY-MM-DD" }`. Safe to repeat: an image already in a session
/// collection is skipped.
pub async fn backfill_route(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    body: Option<Json<BackfillBody>>,
) -> Response {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let since = match body
        .since
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            Ok(date) => Some(date),
            Err(_) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": "bad request",
                        "message": "since must be YYYY-MM-DD",
                    })),
                )
                    .into_response()
            }
        },
        None => None,
    };
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let dry_run = body.dry_run;
    let result = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
        let mut conn = db.get().map_err(|e| e.to_string())?;
        backfill(&mut conn, &user_id, since, dry_run).map_err(|e| e.to_string())
    })
    .await;
    match result {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(e)) => {
            log::error!("session-log backfill: {e}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "internal error" })),
            )
                .into_response()
        }
        Err(e) => {
            log::error!("session-log backfill task: {e}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "internal error" })),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_date_reads_both_metadata_forms() {
        // Desktop importer: clean value under `date_obs`.
        let desktop = serde_json::json!({ "date_obs": "2026-01-01T03:57:11.305231" });
        assert_eq!(
            session_date_of(&desktop),
            NaiveDate::from_ymd_opt(2025, 12, 31),
            "03:57 UTC belongs to the previous night"
        );
        // Upload enrichment: the raw header in fitrs debug form.
        let upload = serde_json::json!({
            "DATE-OBS": "Some(CharacterString(\"2026-12-15T04:09:52.877\"))"
        });
        assert_eq!(
            session_date_of(&upload),
            NaiveDate::from_ymd_opt(2026, 12, 14)
        );
        let evening = serde_json::json!({ "DATE-OBS": "2026-12-15T23:10:00Z" });
        assert_eq!(
            session_date_of(&evening),
            NaiveDate::from_ymd_opt(2026, 12, 15)
        );
    }

    #[test]
    fn session_date_is_none_without_a_usable_date() {
        assert_eq!(session_date_of(&serde_json::json!({})), None);
        assert_eq!(session_date_of(&serde_json::Value::Null), None);
        assert_eq!(
            session_date_of(&serde_json::json!({ "DATE-OBS": "None" })),
            None
        );
        assert_eq!(
            session_date_of(&serde_json::json!({ "date_obs": "last tuesday" })),
            None
        );
    }
}

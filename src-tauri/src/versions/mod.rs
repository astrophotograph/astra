//! Versions of an image's picture.
//!
//! Everything made from an image's original used to be kept one deep: one
//! shown picture, one recipe, one refined master, one attached file, each
//! overwritten by the next run. Here every finished picture is kept as a
//! **version**: the picture, how it was made, the crop it was made with,
//! and when. A version never changes after it is written, except for its
//! name and description. The newest is the image's default; the owner can
//! make any version the default.
//!
//! Where things are:
//!
//! - `image_versions`: one row per version.
//! - The pictures: HoardFS variants of the image's own file, named by the
//!   version's id and written once: `v/<id>/full`, `v/<id>/preview`,
//!   `v/<id>/thumb`, and for a refined version `r/<id>/master`, the whole
//!   frame the pass returned (a crop of a refined version is cut from it).
//! - `images.default_version_id` and `images.default_pinned`.
//!
//! The plain `Preview` and `Thumbnail` variants stay what every reader
//! uses. They hold the default version's bytes; the same bytes are one
//! blob in HoardFS, so that costs two rows and no copy.
//!
//! **The mirror.** The keys that used to say what the shown picture is
//! (`metadata.processing`, `metadata.refined`, `metadata.rendition`,
//! `images.crop_rect`, and the `refined` and `Full` variants) go on
//! saying it: they describe the default version. A version stores those
//! keys as they were when it was the shown one (`params`), and
//! [`make_default`] puts them back. So the editors, the crop route and
//! the object overlay read what they always read.
//!
//! **Who writes versions.** The routes that make a picture call
//! [`before_run`] first (an image from before versions gets its versions
//! from what is stored: [`ensure`]) and [`record`] after. A version of the
//! look an upload gets (`fast`) is made on first touch from the stored
//! preview, so it has no full-size picture.
//!
//! Off unless `ASTRA_VERSIONS_USERS` names the user.

use std::sync::{Arc, RwLock};

use chrono::NaiveDateTime;
use diesel::prelude::*;
use hoardfs_core::Quality;
use serde_json::{json, Map, Value};
use tokio::runtime::Handle;

use crate::commands::hoardfs::resolve_hfs_path;
use crate::crop::CropRect;
use crate::daemon::DaemonState;
use crate::db::models::{Image, ImageVersion};
use crate::db::schema::{image_versions, images};
use crate::db::tenancy;

pub mod linear;
#[cfg(test)]
mod tests;

/// User ids versions are kept for, comma separated; `*` for everyone.
/// Unset: nobody.
pub const USERS_ENV: &str = "ASTRA_VERSIONS_USERS";

/// JPEG quality of a full-size picture made here.
pub const FULL_QUALITY: u8 = 95;

/// The daemon's handle on the feature; `default()` is off.
#[derive(Clone, Default)]
pub struct Versions(Arc<RwLock<Vec<String>>>);

impl Versions {
    pub fn from_env() -> Self {
        let users: Vec<String> = std::env::var(USERS_ENV)
            .ok()
            .map(|v| {
                v.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if users.is_empty() {
            log::info!("picture versions off: {USERS_ENV} not set");
        } else {
            log::info!("picture versions on for {}", users.join(", "));
        }
        Self(Arc::new(RwLock::new(users)))
    }

    /// Keep versions for these users (`*`: everyone).
    pub fn set_users(&self, users: &[&str]) {
        if let Ok(mut all) = self.0.write() {
            *all = users.iter().map(|u| u.to_string()).collect();
        }
    }

    /// Whether versions are kept for this user.
    pub fn for_user(&self, user_id: &str) -> bool {
        self.0
            .read()
            .is_ok_and(|users| users.iter().any(|u| u == "*" || u == user_id))
    }
}

/// Whether versions are kept of this image's picture: on for its owner,
/// and not a composite (drawn from its components by its own code, with
/// its own crop and no recipe of this kind; not in this cut).
pub fn kept(state: &DaemonState, image: &Image) -> bool {
    state.versions.for_user(&image.user_id) && !crate::composite::is_composite(image)
}

/// What made a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The look an upload gets.
    Fast,
    /// Process, Stretch, or a crop of one of those.
    Processed,
    /// The refined pass (`crate::refine`).
    Refined,
    /// A file attached from outside Astra.
    External,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Fast => "fast",
            Kind::Processed => "processed",
            Kind::Refined => "refined",
            Kind::External => "external",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Kind::Fast, Kind::Processed, Kind::Refined, Kind::External]
            .into_iter()
            .find(|k| k.as_str() == name)
    }

    /// The kind of the picture an image shows, from its metadata.
    pub fn shown(image: &Image) -> Self {
        let engine = crate::daemon::rendition::processing_info(image)
            .and_then(|p| p.get("engine").and_then(|e| e.as_str().map(str::to_string)));
        match engine.as_deref() {
            None => Kind::Fast,
            Some(crate::daemon::rendition::ENGINE_EXTERNAL) => Kind::External,
            Some(crate::refine::ENGINE) => Kind::Refined,
            Some(_) => Kind::Processed,
        }
    }
}

/// One of a version's pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Full,
    Preview,
    Thumbnail,
}

/// The variant a version's picture of that size is stored as.
pub fn quality(version_id: &str, size: Size) -> Quality {
    let size = match size {
        Size::Full => "full",
        Size::Preview => "preview",
        Size::Thumbnail => "thumb",
    };
    Quality::Custom(format!("v/{version_id}/{size}"))
}

/// The variant a refined version's whole-frame master is stored as.
pub fn master_quality(version_id: &str) -> Quality {
    Quality::Custom(format!("r/{version_id}/master"))
}

/// The variant a refined pass's linear intermediate is stored as, named
/// by the version the pass made.
pub fn linear_quality(version_id: &str) -> Quality {
    Quality::Custom(format!("r/{version_id}/linear"))
}

/// The linear intermediate a refined version is drawn from.
pub enum Linear {
    /// Of the pass that made the version: stored with it, packed
    /// ([`linear::pack`]).
    Kept(Vec<u8>),
    /// Of the version it was tweaked from: the same file, by its key.
    Shared(String),
}

/// A version's pictures, as bytes.
pub struct Pictures {
    /// The picture at full size and its content type; `None` when there is
    /// none (a version made from what was stored before versions).
    pub full: Option<(Vec<u8>, String)>,
    pub preview: Vec<u8>,
    pub thumbnail: Vec<u8>,
    /// Width and height of the full picture (0, 0 when not known).
    pub size: (u32, u32),
}

/// A version about to be written.
pub struct NewVersion {
    pub kind: Kind,
    pub pictures: Pictures,
    /// The version it was tweaked from.
    pub parent: Option<String>,
    /// Refined: the whole frame the pass returned, as JPEG.
    pub master: Option<Vec<u8>>,
    /// Refined only: the linear intermediate the picture was stretched
    /// from.
    pub linear: Option<Linear>,
    /// The metadata keys that describe this version when it is the shown
    /// one ([`mirror_of`]). `None`: the image row's, as it is now, which
    /// is right whenever the caller has just made this the shown picture.
    pub mirror: Option<Value>,
    /// The crop it was made with. `None`: the image row's.
    pub crop: Option<Option<CropRect>>,
    pub created_at: Option<NaiveDateTime>,
}

impl NewVersion {
    pub fn new(kind: Kind, pictures: Pictures) -> Self {
        Self {
            kind,
            pictures,
            parent: None,
            master: None,
            linear: None,
            mirror: None,
            crop: None,
            created_at: None,
        }
    }
}

/// Why a version could not be read or changed.
#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    /// No such version of this image.
    NotFound,
    /// The version was made from an original the image no longer has.
    Stale,
    /// The default version cannot be deleted.
    IsDefault,
    Other(String),
}

impl From<String> for Problem {
    fn from(e: String) -> Self {
        Problem::Other(e)
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::NotFound => write!(f, "no such version"),
            Problem::Stale => write!(
                f,
                "the version was made from an original the image no longer has"
            ),
            Problem::IsDefault => write!(f, "the default version cannot be deleted"),
            Problem::Other(e) => write!(f, "{e}"),
        }
    }
}

fn lock(state: &DaemonState) -> Result<std::sync::MutexGuard<'_, hoardfs_volume::HoardFs>, String> {
    state
        .hoardfs
        .lock()
        .map_err(|_| "HoardFS lock poisoned".to_string())
}

fn metadata_root(image: &Image) -> Map<String, Value> {
    image
        .metadata
        .as_deref()
        .and_then(|m| serde_json::from_str::<Value>(m).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// The keys of the mirror, in `metadata`.
const MIRROR_KEYS: [&str; 3] = ["processing", "refined", "rendition"];

/// The metadata keys that describe an image's shown picture, as they are
/// on the row: what [`make_default`] puts back.
pub fn mirror_of(image: &Image) -> Value {
    let root = metadata_root(image);
    let mut mirror = Map::new();
    for key in MIRROR_KEYS {
        if let Some(value) = root.get(key) {
            mirror.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(mirror)
}

/// What a version of that kind shows as its recipe, from its mirror.
fn recipe_of(kind: Kind, mirror: &Value) -> Option<Value> {
    match kind {
        Kind::Fast | Kind::Processed => mirror.pointer("/processing/recipe").cloned(),
        Kind::Refined => mirror.get("refined").cloned(),
        Kind::External => None,
    }
    .filter(|v| !v.is_null())
}

/// The stored variant of that exact quality, with its content type.
fn read(
    state: &DaemonState,
    rt: &Handle,
    volume: &str,
    path: &str,
    quality: &Quality,
) -> Result<Option<(Vec<u8>, String)>, String> {
    let hfs = lock(state)?;
    // A file with no variant of that quality answers with the original
    match rt.block_on(hfs.get_file_quality(volume, path, quality.clone())) {
        Ok((bytes, found, content_type)) if &found == quality => Ok(Some((bytes, content_type))),
        Ok(_) => Ok(None),
        Err(e) => Err(format!("{quality} of {path}: {e}")),
    }
}

fn write(
    state: &DaemonState,
    rt: &Handle,
    volume: &str,
    path: &str,
    variants: &[(Quality, &[u8], &str)],
) -> Result<(), String> {
    let hfs = lock(state)?;
    for (quality, bytes, content_type) in variants {
        rt.block_on(hfs.add_variant(volume, path, quality.clone(), bytes, content_type))
            .map_err(|e| format!("store {quality} of {path}: {e}"))?;
    }
    Ok(())
}

fn place(image: &Image) -> Result<(String, String, String), String> {
    let blob = image
        .blob_id
        .clone()
        .ok_or("the image has no stored original")?;
    let path = resolve_hfs_path(image).ok_or("the image has no file")?;
    Ok((tenancy::volume_name(&image.user_id), path, blob))
}

fn fresh(state: &DaemonState, image_id: &str) -> Result<Image, String> {
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    images::table
        .find(image_id)
        .first::<Image>(&mut conn)
        .map_err(|e| e.to_string())
}

/// The image's row as it is now; `image` itself when it cannot be read.
pub fn current(state: &DaemonState, image: &Image) -> Image {
    fresh(state, &image.id).unwrap_or_else(|_| image.clone())
}

/// What a route that made a version says about it.
pub fn brief(version: &ImageVersion) -> Value {
    json!({ "id": version.id, "seq": version.seq, "kind": version.kind })
}

/// The versions of an image, newest first.
pub fn list(state: &DaemonState, image_id: &str) -> Result<Vec<ImageVersion>, String> {
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    image_versions::table
        .filter(image_versions::image_id.eq(image_id))
        .order(image_versions::seq.desc())
        .load::<ImageVersion>(&mut conn)
        .map_err(|e| e.to_string())
}

/// One version of an image.
pub fn get(state: &DaemonState, image_id: &str, version_id: &str) -> Result<ImageVersion, Problem> {
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    image_versions::table
        .filter(image_versions::image_id.eq(image_id))
        .filter(image_versions::id.eq(version_id))
        .first::<ImageVersion>(&mut conn)
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or(Problem::NotFound)
}

/// How many versions each of these images has.
pub fn counts(
    state: &DaemonState,
    image_ids: &[String],
) -> Result<std::collections::HashMap<String, i64>, String> {
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    let rows: Vec<(String, i64)> = image_versions::table
        .filter(image_versions::image_id.eq_any(image_ids))
        .group_by(image_versions::image_id)
        .select((image_versions::image_id, diesel::dsl::count_star()))
        .load(&mut conn)
        .map_err(|e| e.to_string())?;
    Ok(rows.into_iter().collect())
}

/// Whether the version was made from the original the image has now.
pub fn is_current(image: &Image, version: &ImageVersion) -> bool {
    image.blob_id.as_deref() == Some(version.source_blob.as_str())
}

/// Write a version: its pictures, then its row. With `shown` it becomes
/// the image's default, which says the caller has made (or is making) it
/// the shown picture: the plain Preview and Thumbnail are the caller's to
/// write. Blocking; the caller holds the owner's processing slot.
pub fn record(
    state: &DaemonState,
    rt: &Handle,
    image: &Image,
    new: NewVersion,
    shown: bool,
) -> Result<ImageVersion, String> {
    let (volume, path, blob) = place(image)?;
    let id = uuid::Uuid::new_v4().to_string();

    let (full_q, preview_q, thumb_q, master_q, linear_q) = (
        quality(&id, Size::Full),
        quality(&id, Size::Preview),
        quality(&id, Size::Thumbnail),
        master_quality(&id),
        linear_quality(&id),
    );
    let mut variants: Vec<(Quality, &[u8], &str)> = vec![
        (preview_q, &new.pictures.preview, "image/jpeg"),
        (thumb_q, &new.pictures.thumbnail, "image/jpeg"),
    ];
    if let Some((bytes, content_type)) = &new.pictures.full {
        variants.push((full_q, bytes, content_type));
    }
    if let Some(master) = &new.master {
        variants.push((master_q.clone(), master, "image/jpeg"));
    }
    let linear_key = match &new.linear {
        Some(Linear::Kept(packed)) => {
            variants.push((linear_q.clone(), packed, linear::CONTENT_TYPE));
            Some(linear_q.to_string())
        }
        Some(Linear::Shared(key)) => Some(key.clone()),
        None => None,
    };
    // Pictures before the row: a crash between leaves bytes nothing
    // points at, never a version without its pictures
    write(state, rt, &volume, &path, &variants)?;

    let mirror = new.mirror.unwrap_or_else(|| mirror_of(image));
    let crop = new.crop.unwrap_or_else(|| CropRect::of(image));
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    conn.transaction::<ImageVersion, diesel::result::Error, _>(|conn| {
        let last: Option<i32> = image_versions::table
            .filter(image_versions::image_id.eq(&image.id))
            .select(diesel::dsl::max(image_versions::seq))
            .first(conn)?;
        let row = ImageVersion {
            id: id.clone(),
            image_id: image.id.clone(),
            user_id: image.user_id.clone(),
            seq: last.unwrap_or(0) + 1,
            kind: new.kind.as_str().to_string(),
            name: None,
            description: None,
            recipe: recipe_of(new.kind, &mirror).map(|r| r.to_string()),
            params: Some(mirror.to_string()),
            crop_rect: crop.map(CropRect::to_stored),
            parent_id: new.parent.clone(),
            source_blob: blob.clone(),
            width: new.pictures.size.0 as i32,
            height: new.pictures.size.1 as i32,
            has_full: new.pictures.full.is_some(),
            master_key: new.master.as_ref().map(|_| master_q.to_string()),
            created_at: new
                .created_at
                .unwrap_or_else(|| chrono::Utc::now().naive_utc()),
            linear_key: linear_key.clone(),
        };
        diesel::insert_into(image_versions::table)
            .values(&row)
            .execute(conn)?;
        if shown {
            diesel::update(images::table.find(&image.id))
                .set((
                    images::default_version_id.eq(Some(&id)),
                    images::default_pinned.eq(false),
                ))
                .execute(conn)?;
        }
        Ok(row)
    })
    .map_err(|e| format!("record a version of {}: {e}", image.id))
}

/// The linear intermediate a refined version was stretched from, as the
/// FITS file the service answered with. `Problem::NotFound` when the
/// version has none (made before they were kept, or not refined).
pub fn linear_fits(
    state: &DaemonState,
    rt: &Handle,
    image: &Image,
    version: &ImageVersion,
) -> Result<Vec<u8>, Problem> {
    if !is_current(image, version) {
        return Err(Problem::Stale);
    }
    let key = version.linear_key.as_deref().ok_or(Problem::NotFound)?;
    let quality = Quality::Custom(key.strip_prefix("custom:").unwrap_or(key).to_string());
    let (volume, path, _) = place(image)?;
    let (packed, _) = read(state, rt, &volume, &path, &quality)?.ok_or(Problem::NotFound)?;
    Ok(linear::unpack(&packed)?)
}

/// A version's picture of that size. `Problem::NotFound` when the version
/// has no picture of that size.
pub fn picture(
    state: &DaemonState,
    rt: &Handle,
    image: &Image,
    version: &ImageVersion,
    size: Size,
) -> Result<(Vec<u8>, String), Problem> {
    if !is_current(image, version) {
        // Variants belong to the blob they were made from; the path now
        // names another
        return Err(Problem::Stale);
    }
    let (volume, path, _) = place(image)?;
    read(state, rt, &volume, &path, &quality(&version.id, size))?.ok_or(Problem::NotFound)
}

fn jpeg(picture: &image::RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            picture.as_raw(),
            picture.width(),
            picture.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("JPEG encode: {e}"))?;
    Ok(out.into_inner())
}

/// `picture` at full size as a JPEG, for a version's `full`.
pub fn full_jpeg(picture: &image::RgbImage) -> Result<(Vec<u8>, String), String> {
    Ok((jpeg(picture, FULL_QUALITY)?, "image/jpeg".to_string()))
}

/// The preview and thumbnail of a picture, as an upload's are made.
fn small(picture: &image::RgbImage) -> Result<(Vec<u8>, Vec<u8>), String> {
    let draw = |quality: Quality| {
        let (edge, jpeg) = crate::fits_variant::sizes(&quality).expect("a size for it");
        crate::fits_variant::encode(picture, edge, jpeg)
            .map(|out| out.data)
            .map_err(|e| e.to_string())
    };
    Ok((draw(Quality::Preview)?, draw(Quality::Thumbnail)?))
}

fn cut(picture: image::RgbImage, crop: Option<CropRect>) -> image::RgbImage {
    match crop {
        Some(crop)
            if crop.check((picture.width(), picture.height())).is_ok()
                && !crop.is_whole((picture.width(), picture.height())) =>
        {
            image::imageops::crop_imm(&picture, crop.x, crop.y, crop.w, crop.h).to_image()
        }
        _ => picture,
    }
}

fn time_of(value: Option<&Value>) -> Option<NaiveDateTime> {
    chrono::DateTime::parse_from_rfc3339(value?.as_str()?)
        .ok()
        .map(|t| t.naive_utc())
}

type Stored = Option<(Vec<u8>, String)>;

/// The picture an image shows, as a version made from what is stored:
/// its Preview and Thumbnail, and its full-size picture where one is
/// kept (the attached file; the refined master, cut to the crop).
/// `master` and `attached`: the image's `refined` and `Full` variants.
/// `None` when the image has no stored preview.
fn shown_as_stored(
    state: &DaemonState,
    rt: &Handle,
    image: &Image,
    master: Stored,
    attached: Stored,
) -> Result<Option<NewVersion>, String> {
    let (volume, path, _) = place(image)?;
    let root = metadata_root(image);
    let crop = CropRect::of(image);
    let shown = Kind::shown(image);
    let preview = read(state, rt, &volume, &path, &Quality::Preview)?;
    let thumbnail = read(state, rt, &volume, &path, &Quality::Thumbnail)?;
    let (preview, thumbnail) = match (preview, thumbnail) {
        (Some((preview, _)), Some((thumbnail, _))) => (preview, thumbnail),
        // An upload whose preview was never drawn (it is drawn when first
        // asked for): the look an upload gets, drawn here
        _ if shown == Kind::Fast => {
            let source = rt
                .block_on(lock(state)?.get_file(&volume, &path))
                .map_err(|e| format!("FITS fetch {path}: {e}"))?;
            if !source.starts_with(b"SIMPLE") {
                return Ok(None);
            }
            let (preview, thumbnail) = crate::fits_variant::render_default(&source, crop)?;
            (preview.data, thumbnail.data)
        }
        _ => return Ok(None),
    };
    let full = match shown {
        Kind::External => attached,
        Kind::Refined => match (&master, crop) {
            (Some((bytes, _)), None) => Some((bytes.clone(), "image/jpeg".to_string())),
            (Some((bytes, _)), Some(_)) => {
                let whole = image::load_from_memory(bytes)
                    .map_err(|e| format!("refined master of {path}: {e}"))?
                    .to_rgb8();
                Some(full_jpeg(&cut(whole, crop))?)
            }
            (None, _) => None,
        },
        Kind::Fast | Kind::Processed => None,
    };
    let size = full
        .as_ref()
        .and_then(|(bytes, _)| {
            image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        })
        .unwrap_or((0, 0));
    let mut new = NewVersion::new(
        shown,
        Pictures {
            full,
            preview,
            thumbnail,
            size,
        },
    );
    if shown == Kind::Refined {
        new.master = master.map(|(bytes, _)| bytes);
    }
    new.created_at = time_of(root.get("processing").and_then(|p| p.get("processed_at")))
        .or(Some(image.created_at));
    Ok(Some(new))
}

/// What says which run made a version of that kind, in its mirror: two
/// versions of one kind and one crop with the same mark are one picture.
fn mark(kind: Kind, mirror: &Value) -> Option<&Value> {
    match kind {
        Kind::Fast => None,
        Kind::Processed => mirror.pointer("/processing/processed_at"),
        Kind::Refined => mirror.pointer("/refined/finished_at"),
        Kind::External => mirror.pointer("/rendition/attached_at"),
    }
}

/// After a route from before versions changed what an image shows (the
/// look route, attaching a file, going back to the attached file): the
/// default version follows. The version that is this picture becomes the
/// default; when there is none, the picture is kept as a new one, from
/// what the route stored. `pin`: the owner chose it over a newer one.
/// `image` is the row as the route left it. Nothing for a user versions
/// are not kept for; a failure is logged and the route's work stands.
pub fn follow(state: &DaemonState, rt: &Handle, image: &Image, pin: bool) -> Image {
    if !kept(state, image) {
        return image.clone();
    }
    let followed = (|| -> Result<(), String> {
        let kind = Kind::shown(image);
        let now = mirror_of(image);
        let same = list(state, &image.id)?.into_iter().find(|v| {
            let mirror: Value = v
                .params
                .as_deref()
                .and_then(|p| serde_json::from_str(p).ok())
                .unwrap_or(Value::Null);
            v.kind == kind.as_str()
                && is_current(image, v)
                && v.crop_rect == image.crop_rect
                && mark(kind, &mirror) == mark(kind, &now)
        });
        let id = match same {
            Some(version) => version.id,
            None => {
                let (volume, path, _) = place(image)?;
                let master = read(state, rt, &volume, &path, &crate::refine::quality())?;
                let attached = read(state, rt, &volume, &path, &Quality::Full)?;
                let mut new = shown_as_stored(state, rt, image, master, attached)?
                    .ok_or("the image has no stored preview")?;
                new.created_at = None;
                record(state, rt, image, new, true)?.id
            }
        };
        let mut conn = state.db.get().map_err(|e| e.to_string())?;
        diesel::update(images::table.find(&image.id))
            .set((
                images::default_version_id.eq(Some(id)),
                images::default_pinned.eq(pin),
            ))
            .execute(&mut conn)
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = followed {
        log::warn!("versions: the default of {} did not follow: {e}", image.id);
    }
    current(state, image)
}

/// A run the owner asked for is about to make the picture: whatever they
/// pinned before no longer holds it.
pub fn unpin(state: &DaemonState, image_id: &str) {
    let done = state
        .db
        .get()
        .map_err(|e| e.to_string())
        .and_then(|mut conn| {
            diesel::update(images::table.find(image_id))
                .set(images::default_pinned.eq(false))
                .execute(&mut conn)
                .map_err(|e| e.to_string())
        });
    if let Err(e) = done {
        log::warn!("versions: unpin {image_id}: {e}");
    }
}

/// [`before_run`] from a route (off the async threads).
pub async fn before_run_in(state: &Arc<DaemonState>, image: Image) -> Image {
    let (task_state, rt, before) = (state.clone(), Handle::current(), image.clone());
    tokio::task::spawn_blocking(move || before_run(&task_state, &rt, &before))
        .await
        .unwrap_or(image)
}

/// [`follow`] from a route (off the async threads).
pub async fn follow_in(state: &Arc<DaemonState>, image: Image, pin: bool) -> Image {
    let (task_state, rt, after) = (state.clone(), Handle::current(), image.clone());
    tokio::task::spawn_blocking(move || follow(&task_state, &rt, &after, pin))
        .await
        .unwrap_or(image)
}

/// The versions of an image from before versions, made from what is
/// stored: the shown picture, a refined master that is not shown, an
/// attached file that is not shown. Nothing is processed again. Does
/// nothing to an image that has versions. Blocking; the caller holds the
/// owner's processing slot (or is the only writer, as a reader is not).
pub fn ensure(state: &DaemonState, rt: &Handle, image: &Image) -> Result<Image, String> {
    if image.default_version_id.is_some() || !list(state, &image.id)?.is_empty() {
        return Ok(image.clone());
    }
    let (volume, path, _) = place(image)?;
    let root = metadata_root(image);
    let crop = CropRect::of(image);
    let shown = Kind::shown(image);

    let master = read(state, rt, &volume, &path, &crate::refine::quality())?
        .filter(|_| crate::refine::has_master(image));
    let attached = read(state, rt, &volume, &path, &Quality::Full)?
        .filter(|_| root.get("rendition").is_some_and(Value::is_object));

    let mut found: Vec<(NewVersion, bool)> = Vec::new();

    // A refined master beside another picture
    if let (Some((bytes, _)), false) = (&master, shown == Kind::Refined) {
        let whole = image::load_from_memory(bytes)
            .map_err(|e| format!("refined master of {path}: {e}"))?
            .to_rgb8();
        let picture = cut(whole, crop);
        let (preview, thumbnail) = small(&picture)?;
        let mut new = NewVersion::new(
            Kind::Refined,
            Pictures {
                size: (picture.width(), picture.height()),
                full: Some(if crop.is_some() {
                    full_jpeg(&picture)?
                } else {
                    (bytes.clone(), "image/jpeg".to_string())
                }),
                preview,
                thumbnail,
            },
        );
        new.master = Some(bytes.clone());
        new.mirror = Some(json!({
            "processing": { "processed_at": root.get("refined").and_then(|r| r.get("finished_at")).cloned(), "engine": crate::refine::ENGINE, "crop": crop },
            "refined": root.get("refined").cloned(),
        }));
        new.created_at = time_of(root.get("refined").and_then(|r| r.get("finished_at")));
        found.push((new, false));
    }

    // An attached file under a picture made here
    if let (Some((bytes, content_type)), false) = (&attached, shown == Kind::External) {
        let picture = image::load_from_memory(bytes)
            .map_err(|e| format!("attached file of {path}: {e}"))?
            .to_rgb8();
        let (preview, thumbnail) = small(&picture)?;
        let rendition = root.get("rendition").cloned().unwrap_or(Value::Null);
        let mut new = NewVersion::new(
            Kind::External,
            Pictures {
                size: (picture.width(), picture.height()),
                full: Some((bytes.clone(), content_type.clone())),
                preview,
                thumbnail,
            },
        );
        new.mirror = Some(json!({
            "processing": crate::daemon::rendition::external_processing(&rendition, true),
            "rendition": rendition,
        }));
        new.crop = Some(None);
        new.created_at = time_of(rendition.get("attached_at"));
        found.push((new, false));
    }

    // The shown picture, as stored
    if let Some(new) = shown_as_stored(state, rt, image, master, attached)? {
        found.push((new, true));
    }

    // Oldest first, so the numbers read in the order things were made;
    // the shown one is the default whatever its number
    found.sort_by_key(|(new, _)| new.created_at);
    for (new, shown) in found {
        record(state, rt, image, new, shown)?;
    }
    fresh(state, &image.id)
}

/// Before a run that makes a picture: an image from before versions gets
/// its versions first, while what it shows is still stored. Nothing for a
/// user versions are not kept for. Never fails the run: a first touch
/// that cannot be made is logged, and the run's own version is still
/// recorded.
pub fn before_run(state: &DaemonState, rt: &Handle, image: &Image) -> Image {
    if !kept(state, image) {
        return image.clone();
    }
    ensure(state, rt, image).unwrap_or_else(|e| {
        log::warn!("versions: first touch of {} failed: {e}", image.id);
        image.clone()
    })
}

/// After a run made `image`'s shown picture: keep it as a version and
/// make it the default. `image` is the row as the run left it. Nothing
/// for a user versions are not kept for; a failure is logged and the
/// run stands.
pub fn after_run(
    state: &DaemonState,
    rt: &Handle,
    image: &Image,
    new: NewVersion,
) -> Option<ImageVersion> {
    if !kept(state, image) {
        return None;
    }
    let mut new = new;
    if new.parent.is_none() && new.kind == Kind::Processed {
        new.parent = image.default_version_id.clone();
    }
    match record(state, rt, image, new, true) {
        Ok(version) => Some(version),
        Err(e) => {
            log::warn!("versions: {e}");
            None
        }
    }
}

/// Make a version the image's picture: the plain Preview and Thumbnail
/// become its, and the mirror (the metadata keys, the crop, the `refined`
/// and `Full` variants) says so. `pin`: the owner chose it by hand.
/// Blocking; the caller holds the owner's processing slot.
pub fn make_default(
    state: &DaemonState,
    rt: &Handle,
    image: &Image,
    version_id: &str,
    pin: bool,
) -> Result<Image, Problem> {
    let version = get(state, &image.id, version_id)?;
    if !is_current(image, &version) {
        return Err(Problem::Stale);
    }
    let (volume, path, _) = place(image)?;
    let take = |quality: Quality| -> Result<(Vec<u8>, String), Problem> {
        read(state, rt, &volume, &path, &quality)?
            .ok_or_else(|| Problem::Other(format!("version {version_id} has no {quality}")))
    };
    let (preview, _) = take(quality(version_id, Size::Preview))?;
    let (thumbnail, _) = take(quality(version_id, Size::Thumbnail))?;

    let mut variants: Vec<(Quality, Vec<u8>, String)> = vec![
        (Quality::Preview, preview, "image/jpeg".to_string()),
        (Quality::Thumbnail, thumbnail, "image/jpeg".to_string()),
    ];
    // The variants the older code reads, back in step with the mirror
    match Kind::parse(&version.kind) {
        Some(Kind::Refined) => {
            if let Some((master, _)) = read(state, rt, &volume, &path, &master_quality(version_id))?
            {
                variants.push((crate::refine::quality(), master, "image/jpeg".to_string()));
            }
        }
        Some(Kind::External) => {
            if let Some((full, content_type)) =
                read(state, rt, &volume, &path, &quality(version_id, Size::Full))?
            {
                variants.push((Quality::Full, full, content_type));
            }
        }
        _ => {}
    }
    let borrowed: Vec<(Quality, &[u8], &str)> = variants
        .iter()
        .map(|(q, bytes, content_type)| (q.clone(), bytes.as_slice(), content_type.as_str()))
        .collect();
    write(state, rt, &volume, &path, &borrowed)?;

    let mirror: Value = version
        .params
        .as_deref()
        .and_then(|p| serde_json::from_str(p).ok())
        .unwrap_or_else(|| json!({}));
    let mut root = metadata_root(image);
    match mirror.get("processing").filter(|p| !p.is_null()) {
        Some(processing) => root.insert("processing".to_string(), processing.clone()),
        None => root.remove("processing"),
    };
    for key in ["refined", "rendition"] {
        if let Some(value) = mirror.get(key).filter(|v| !v.is_null()) {
            root.insert(key.to_string(), value.clone());
        }
    }
    // The pin says what this key used to
    root.remove(crate::refine::LOOK_KEY);

    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    diesel::update(images::table.find(&image.id))
        .set((
            images::metadata.eq(Some(Value::Object(root).to_string())),
            images::crop_rect.eq(version.crop_rect.clone()),
            images::default_version_id.eq(Some(version_id)),
            images::default_pinned.eq(pin),
            images::updated_at.eq(chrono::Utc::now().naive_utc()),
        ))
        .execute(&mut conn)
        .map_err(|e| e.to_string())?;
    drop(conn);

    let updated = fresh(state, &image.id)?;
    crate::refine::pass::pictures_changed(state, &updated);
    Ok(updated)
}

/// The newest version of that kind made from the original the image has.
pub fn newest_of(
    state: &DaemonState,
    image: &Image,
    kind: Kind,
) -> Result<Option<ImageVersion>, String> {
    Ok(list(state, &image.id)?
        .into_iter()
        .find(|v| v.kind == kind.as_str() && is_current(image, v)))
}

/// Longest name and description a version takes.
pub const NAME_MAX: usize = 80;
pub const DESCRIPTION_MAX: usize = 2000;

/// Change a version's name and description; `None` leaves one as it is,
/// an empty string clears it.
pub fn rename(
    state: &DaemonState,
    image_id: &str,
    version_id: &str,
    name: Option<&str>,
    description: Option<&str>,
) -> Result<ImageVersion, Problem> {
    let version = get(state, image_id, version_id)?;
    let tidy = |text: &str, max: usize, what: &str| -> Result<Option<String>, Problem> {
        let text = text.trim();
        if text.chars().count() > max {
            return Err(Problem::Other(format!(
                "a {what} is at most {max} characters"
            )));
        }
        Ok((!text.is_empty()).then(|| text.to_string()))
    };
    let name = match name {
        Some(name) => tidy(name, NAME_MAX, "name")?,
        None => version.name.clone(),
    };
    let description = match description {
        Some(description) => tidy(description, DESCRIPTION_MAX, "description")?,
        None => version.description.clone(),
    };
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    diesel::update(image_versions::table.find(version_id))
        .set((
            image_versions::name.eq(name),
            image_versions::description.eq(description),
        ))
        .execute(&mut conn)
        .map_err(|e| e.to_string())?;
    drop(conn);
    get(state, image_id, version_id)
}

/// Take a version off the list. Not the default. Its pictures stay in
/// storage until HoardFS can remove one variant.
pub fn delete(state: &DaemonState, image: &Image, version_id: &str) -> Result<(), Problem> {
    let version = get(state, &image.id, version_id)?;
    if image.default_version_id.as_deref() == Some(version.id.as_str()) {
        return Err(Problem::IsDefault);
    }
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    diesel::delete(image_versions::table.find(version_id))
        .execute(&mut conn)
        .map_err(|e| e.to_string())?;
    Ok(())
}

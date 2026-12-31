//! Server-side image processing: `POST /api/images/{id}/process`.
//!
//! Runs the native processinator pipeline (see [`crate::processing`]) over
//! the image's FITS asset in the caller's HoardFS volume and stores the
//! result as the image's Preview/Thumbnail variants — the same variants
//! `/api/images/{id}/preview` and `/thumbnail` serve, so the processed look
//! replaces the auto-generated stretch everywhere the API serves bytes.
//! The `UNIQUE(source_blob_id, quality)` constraint in the variant store
//! makes the replacement atomic per quality; re-processing overwrites.
//!
//! Synchronous by design (seconds-scale work, web `listen()` is a no-op)
//! with a per-user concurrency cap of 1 to protect the VM: a second
//! concurrent request from the same user gets 429.

use std::collections::HashSet;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hoardfs_core::Quality;
use serde::Deserialize;

use super::api::{if_none_match_hits, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::hoardfs::resolve_hfs_path;
use crate::commands::images::get_image_core;
use crate::db::models::Image;
use crate::db::tenancy;
use crate::processing;
use crate::python::image_process::ProcessingParams;

/// Who may run a pipeline now: one run per user, and no more than a few
/// on the whole server.
///
/// One entry per user currently processing; a second request of theirs
/// 429s instead of queueing a second worker. On top of that the server
/// has [`ProcessingLocks::slots`] slots for everyone: a run peaks above a
/// gigabyte and pins the VM's cores for its whole length, so users are
/// not stacked on each other without limit. A request that finds every
/// slot taken waits a short while for one ([`ProcessingLocks::acquire`])
/// before it is refused.
///
/// It also counts the background passes (automation after an upload) that
/// are queued or running, which wait for a slot here.
#[derive(Clone)]
pub struct ProcessingLocks {
    held: Arc<Mutex<HashSet<String>>>,
    background: Arc<std::sync::atomic::AtomicUsize>,
    slots: Arc<tokio::sync::Semaphore>,
    /// How many runs the server takes at once, all users together.
    capacity: usize,
    /// How long a request waits for one of them.
    wait: Duration,
}

/// Runs at once on the whole server unless `ASTRA_PROCESSING_SLOTS` says
/// otherwise: the production VM has two cores.
pub const DEFAULT_SLOTS: usize = 2;
/// How long a request waits for a slot unless
/// `ASTRA_PROCESSING_WAIT_SECS` says otherwise: about half a run.
pub const DEFAULT_SLOT_WAIT: Duration = Duration::from_secs(10);

impl Default for ProcessingLocks {
    fn default() -> Self {
        Self::with_limits(DEFAULT_SLOTS, DEFAULT_SLOT_WAIT)
    }
}

/// Why a processing slot was not given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// The user has a run of their own in flight (or waiting for a slot).
    User,
    /// Every slot of the server is taken by other runs.
    Server,
}

/// A background pass that is queued or running; counted until dropped.
pub struct BackgroundPass(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for BackgroundPass {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ProcessingLocks {
    /// `slots` runs at once on the whole server (at least one), and
    /// requests that wait `wait` for one of them.
    pub fn with_limits(slots: usize, wait: Duration) -> Self {
        let capacity = slots.max(1);
        Self {
            held: Default::default(),
            background: Default::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(capacity)),
            capacity,
            wait,
        }
    }

    /// The limits the environment names (`ASTRA_PROCESSING_SLOTS`,
    /// `ASTRA_PROCESSING_WAIT_SECS`), else the defaults. A value that is
    /// not a number (or a slot count of zero) is ignored.
    pub fn from_env() -> Self {
        let named = |name: &str| std::env::var(name).ok();
        Self::from_settings(
            named("ASTRA_PROCESSING_SLOTS").as_deref(),
            named("ASTRA_PROCESSING_WAIT_SECS").as_deref(),
        )
    }

    /// [`Self::from_env`] of the two values as text.
    fn from_settings(slots: Option<&str>, wait_secs: Option<&str>) -> Self {
        let number = |text: Option<&str>| text?.trim().parse::<u64>().ok();
        let slots = number(slots)
            .filter(|n| *n > 0)
            .map_or(DEFAULT_SLOTS, |n| n as usize);
        let wait = number(wait_secs).map_or(DEFAULT_SLOT_WAIT, Duration::from_secs);
        Self::with_limits(slots, wait)
    }

    /// How many runs the server takes at once.
    pub fn slots(&self) -> usize {
        self.capacity
    }

    /// Count a background pass from now until the handle is dropped.
    pub fn background_pass(&self) -> BackgroundPass {
        self.background
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        BackgroundPass(self.background.clone())
    }

    /// Background passes queued or running, for every user.
    pub fn background_passes(&self) -> usize {
        self.background.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The user's own slot, or None when a run of theirs is in flight.
    fn user_slot(&self, user_id: &str) -> Option<UserSlot> {
        let mut held = self.held.lock().expect("processing lock poisoned");
        if !held.insert(user_id.to_string()) {
            return None;
        }
        Some(UserSlot {
            held: self.held.clone(),
            user_id: user_id.to_string(),
        })
    }

    /// A slot for a run of this user's, here and now: None when a run of
    /// theirs is in flight or the server is full. For callers that poll
    /// (background passes); a request waits with [`Self::acquire`].
    pub fn try_acquire(&self, user_id: &str) -> Option<ProcessingPermit> {
        let user = self.user_slot(user_id)?;
        let slot = self.slots.clone().try_acquire_owned().ok()?;
        Some(ProcessingPermit { user, _slot: slot })
    }

    /// A slot for a run of this user's. Refused at once when a run of
    /// theirs is in flight; when it is the server that is full, waits for
    /// a slot for as long as these locks allow and is refused after that.
    ///
    /// The user's own slot is held while waiting (a second request of
    /// theirs is refused meanwhile) and given back if the wait ends
    /// without a slot or the request goes away.
    pub async fn acquire(&self, user_id: &str) -> Result<ProcessingPermit, Busy> {
        let user = self.user_slot(user_id).ok_or(Busy::User)?;
        match tokio::time::timeout(self.wait, self.slots.clone().acquire_owned()).await {
            Ok(Ok(slot)) => Ok(ProcessingPermit { user, _slot: slot }),
            _ => Err(Busy::Server),
        }
    }
}

/// A user's own slot — given back on drop.
struct UserSlot {
    held: Arc<Mutex<HashSet<String>>>,
    user_id: String,
}

impl Drop for UserSlot {
    fn drop(&mut self) {
        if let Ok(mut held) = self.held.lock() {
            held.remove(&self.user_id);
        }
    }
}

/// RAII slot handle — releases the user's slot and the server's on drop
/// (including panics and early returns).
pub struct ProcessingPermit {
    #[allow(dead_code)]
    user: UserSlot,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

/// The answer to a request that got no slot: 429 either way, saying which
/// (`reason`: `user_busy` or `server_busy`). A full server also says when
/// to come back.
pub(crate) fn busy_response(busy: Busy) -> Response {
    match busy {
        Busy::User => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "error": "processing already in progress",
                "reason": "user_busy",
            })),
        )
            .into_response(),
        Busy::Server => (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, HeaderValue::from_static("10"))],
            Json(serde_json::json!({
                "error": "the server is busy processing other images: try again in a moment",
                "reason": "server_busy",
            })),
        )
            .into_response(),
    }
}

/// Whether this image has a FITS asset the daemon can process. The
/// server-truth flag behind the web Process button.
pub(crate) fn processable(image: &Image) -> bool {
    let Some(path) = resolve_hfs_path(image) else {
        return false;
    };
    let lower = path.to_lowercase();
    lower.ends_with(".fit")
        || lower.ends_with(".fits")
        || image
            .content_type
            .as_deref()
            .is_some_and(|t| t.to_lowercase().contains("fits"))
}

/// Request body — the desktop `ProcessImageInput` minus the id (which is
/// in the path). Absent fields take the `ProcessingParams` defaults.
///
/// `stretchMethod: "mtf"` selects the live-stretch Apply path instead:
/// the exact desktop `regenerate_preview` pipeline, parameterized by
/// `bgPercent`/`sigma` (the two live-preview sliders); the other fields
/// are ignored there.
///
/// `recipe` is the third form and the general one: the ordered steps with
/// their numbers (`processinator::Recipe`). Whichever form is sent, the
/// recipe that ran is stored as `metadata.processing.recipe` and returned
/// as `recipe`, so a client can send it back, changed or not, to process
/// the image again from where it was left.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessBody {
    target_type: Option<String>,
    stretch_method: Option<String>,
    stretch_factor: Option<f64>,
    background_removal: Option<bool>,
    star_reduction: Option<bool>,
    color_calibration: Option<bool>,
    noise_reduction: Option<f64>,
    contrast: Option<f64>,
    /// The form's "Protect highlights" switch: the stretch rolls off above
    /// `processing::HIGHLIGHT_SHOULDER`. Off when absent. (A recipe or a
    /// view says it itself, as `shoulder`.)
    protect_highlights: Option<bool>,
    bg_percent: Option<f64>,
    sigma: Option<f64>,
    green_removal: Option<f64>,
    saturation: Option<f64>,
    /// A whole recipe (`processinator::Recipe`): the ordered steps with
    /// their numbers. When present it is what runs and every other field is
    /// ignored. It is kept as a value here and checked in the handler, so an
    /// invalid one gets a 422 that names the step, not a body-parse error.
    recipe: Option<serde_json::Value>,
    /// With `stretchMethod: "mtf"`: the stretchinator view the live stretch
    /// editor drew with, sent when it holds curves or a stretch per channel.
    /// The run is then [`processing::view_recipe`]: the usual steps before
    /// the stretch, then the view. Checked in the handler like `recipe`.
    view: Option<serde_json::Value>,
    /// The version of this image's picture the run was tweaked from
    /// (`crate::versions`); the image's default when absent.
    parent: Option<String>,
    /// `"linear"`: run over the linear data `parent`'s refined pass kept,
    /// not over the original (`crate::refine::Tweak`). The run is queued
    /// like a refined pass and the answer is a 202.
    base: Option<String>,
    /// With `base: "linear"`: the noise reduction after the stretch,
    /// `suite` (the default: the GPU service's, as the pass ends), `astra`
    /// (a wavelet denoise step in the recipe) or `none`.
    denoise: Option<String>,
}

/// The live-stretch Apply parameters carved out of a `ProcessBody` when
/// `stretchMethod` is "mtf".
struct MtfApply {
    bg_percent: f64,
    sigma: f64,
    green_removal: Option<f64>,
    saturation: Option<f64>,
    /// The editor's gradient switch: the body's `backgroundRemoval`, on
    /// when absent (what this path always did)
    gradient: bool,
    /// The editor's contrast slider: the body's `contrast`. Absent or at
    /// most 1 is off (this path ignored the field before 2026-12-19)
    contrast: Option<f64>,
}

impl ProcessBody {
    fn into_params(self) -> ProcessingParams {
        let d = ProcessingParams::default();
        ProcessingParams {
            target_type: self.target_type.unwrap_or(d.target_type),
            stretch_method: self.stretch_method.unwrap_or(d.stretch_method),
            stretch_factor: self.stretch_factor.unwrap_or(d.stretch_factor),
            background_removal: self.background_removal.unwrap_or(d.background_removal),
            star_reduction: self.star_reduction.unwrap_or(d.star_reduction),
            color_calibration: self.color_calibration.unwrap_or(d.color_calibration),
            noise_reduction: self.noise_reduction.unwrap_or(d.noise_reduction),
            contrast: self.contrast.unwrap_or(d.contrast),
            protect_highlights: self.protect_highlights.unwrap_or(d.protect_highlights),
        }
    }
}

/// Failure modes of fetching + running a pipeline over a user's FITS asset.
pub(crate) enum PipelineError {
    /// The fetch came back with non-FITS bytes: the original is an
    /// external ref whose source path isn't reachable from this host,
    /// so HoardFS substituted the cached JPEG variant (the right call
    /// for serving, useless for processing).
    SourceUnavailable,
    Other(String),
}

impl From<String> for PipelineError {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

/// The 422 for a trial preparation that cannot be run, in the shape the
/// composite routes answer with.
fn invalid_prep(message: String) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": "invalid_prep", "message": message })),
    )
        .into_response()
}

/// The 422 for [`PipelineError::SourceUnavailable`].
pub(crate) fn source_unavailable() -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({
            "error": "the original FITS file isn't reachable from the server, only its cached preview; processing needs the original"
        })),
    )
        .into_response()
}

/// Query for `POST /api/images/{id}/process`.
#[derive(Debug, Default, Deserialize)]
pub struct ProcessQuery {
    /// `1` / `true`: replace an externally attached rendition
    /// ([`super::rendition`]) instead of refusing with 409.
    force: Option<String>,
}

impl ProcessQuery {
    fn force(&self) -> bool {
        self.force
            .as_deref()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
    }
}

/// The 409 for processing over an external rendition without `force`.
fn external_conflict(image: &Image) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": "external_processing",
            "message": "this image's preview was attached from outside Astra; processing here would replace it (pass force=1 to do so)",
            "processing": super::rendition::processing_info(image),
        })),
    )
        .into_response()
}

pub async fn process_image(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    Query(query): Query<ProcessQuery>,
    body: Option<Json<ProcessBody>>,
) -> Response {
    let started = std::time::Instant::now();
    let mut body = body.map(|Json(b)| b).unwrap_or_default();
    let parent = body.parent.take();
    let invalid = |error: &str, message: String| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "error": error, "message": message })),
        )
            .into_response()
    };
    // Over the linear data a refined pass kept, with the noise reduction
    // the body names
    let linear = match (body.base.take().as_deref(), body.denoise.take()) {
        (None, _) => None,
        (Some("linear"), None) => Some(crate::refine::Denoise::Suite),
        (Some("linear"), Some(name)) => match crate::refine::Denoise::parse(&name) {
            Some(denoise) => Some(denoise),
            None => {
                return invalid(
                    "invalid_denoise",
                    format!("no such noise reduction: {name} (suite, astra or none)"),
                )
            }
        },
        (Some(other), _) => {
            return invalid("invalid_base", format!("no such base: {other} (linear)"))
        }
    };
    // The MTF path bypasses ProcessingParams: it is the desktop
    // regenerate_preview pipeline, not the target-classified one
    let mtf = (body.stretch_method.as_deref() == Some("mtf")).then(|| MtfApply {
        bg_percent: body.bg_percent.unwrap_or(0.15),
        sigma: body.sigma.unwrap_or(3.0),
        green_removal: body.green_removal,
        saturation: body.saturation,
        // On unless the body says otherwise; over the linear data, where
        // the pass already removed the gradient, off unless it says so
        gradient: body.background_removal.unwrap_or(linear.is_none()),
        contrast: body.contrast,
    });
    // A recipe, when sent, is the whole instruction. Check it before taking
    // the processing slot or touching storage
    let recipe = match body.recipe.take() {
        Some(value) => match processinator::Recipe::from_value(value) {
            Ok(recipe) => Some(recipe),
            Err(e) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": "invalid_recipe",
                        "message": e.message,
                        "step": e.step,
                    })),
                )
                    .into_response();
            }
        },
        None => None,
    };
    // The live stretch with a view is a recipe too, made here so that it is
    // refused, if it must be, before anything is touched
    let recipe = match (recipe, &mtf, body.view.take()) {
        (None, Some(m), Some(value)) => {
            let made = serde_json::from_value::<processinator::View>(value)
                .map_err(|e| format!("view: {e}"))
                .and_then(|view| {
                    processing::view_recipe(m.bg_percent, m.sigma, view, m.gradient, m.contrast)
                        .map_err(|e| e.message)
                });
            match made {
                Ok(recipe) => Some(recipe),
                Err(message) => {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({
                            "error": "invalid_view",
                            "message": message,
                        })),
                    )
                        .into_response();
                }
            }
        }
        // The plain live stretch runs a recipe as well. Check its numbers
        // here: left to the pipeline, a slider value out of a step's range
        // was a 500, and only after the slot was taken and the FITS fetched
        (None, Some(m), None) => {
            if let Err(e) = processing::stretch_recipe(
                m.bg_percent,
                m.sigma,
                m.green_removal,
                m.saturation,
                m.gradient,
                m.contrast,
            )
            .validate()
            {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(serde_json::json!({
                        "error": "invalid_params",
                        "message": e.message,
                        "step": e.step,
                    })),
                )
                    .into_response();
            }
            None
        }
        (recipe, _, _) => recipe,
    };
    let params = body.into_params();

    // A new stretch of a refined version's linear data is the last part
    // of a refined pass: it is queued like one
    if let Some(denoise) = linear {
        let recipe = match (recipe, &mtf) {
            (Some(recipe), _) => Some(recipe),
            (None, Some(m)) => Some(processing::stretch_recipe(
                m.bg_percent,
                m.sigma,
                m.green_removal,
                m.saturation,
                m.gradient,
                m.contrast,
            )),
            (None, None) => None,
        };
        return super::refine::tweak(&state, &user.user_id, &id, parent, recipe, params, denoise)
            .await;
    }

    // One run per user at a time — the permit lives until this handler
    // returns, covering the fetch + pipeline + store sequence
    let _permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return busy_response(busy),
    };

    // Owner-scoped lookup: someone else's image id is indistinguishable
    // from a missing one
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let lookup_id = id.clone();
    let image = match tokio::task::spawn_blocking(move || get_image_core(&db, &user_id, &lookup_id))
        .await
    {
        Ok(Ok(Some(image))) => image,
        Ok(Ok(None)) => return not_found(),
        Ok(Err(e)) => return internal("process lookup", e),
        Err(e) => return internal("process lookup task", e.to_string()),
    };

    if !processable(&image) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "error": "image has no processable FITS asset" })),
        )
            .into_response();
    }
    let hfs_path = resolve_hfs_path(&image).expect("processable implies hfs path");

    // An externally attached rendition is the user's own work: never
    // overwrite it silently
    if !query.force() && super::rendition::is_externally_processed(&image) {
        return external_conflict(&image);
    }

    // Object name for auto-classification, matching the desktop flow:
    // metadata.object_name, then the summary
    let object_name = image
        .metadata
        .as_deref()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .and_then(|v| {
            v.get("object_name")
                .and_then(|n| n.as_str().map(String::from))
        })
        .or_else(|| image.summary.clone());

    // The picture about to be replaced is kept first, where versions are
    // kept and the image has none yet
    let rt = tokio::runtime::Handle::current();
    let (versions_state, versions_rt, before) = (state.clone(), rt.clone(), image.clone());
    let image = tokio::task::spawn_blocking(move || {
        crate::versions::before_run(&versions_state, &versions_rt, &before)
    })
    .await
    .unwrap_or(image);

    // Fetch FITS bytes, run the pipeline, and store the processed variants
    // in one blocking task (pipeline is seconds of CPU)
    let hfs_arc = state.hoardfs.clone();
    let volume = tenancy::volume_name(&user.user_id);
    let path_for_task = hfs_path.clone();
    let params_for_task = params.clone();
    // The owner's crop is the image's, whatever is run over it: every
    // form of Apply cuts the frame to it first
    let crop = crate::crop::CropRect::of(&image);
    let result = tokio::task::spawn_blocking(move || {
        let hfs = hfs_arc
            .lock()
            .map_err(|_| "HoardFS lock poisoned".to_string())?;
        let bytes = rt
            .block_on(hfs.get_file(&volume, &path_for_task))
            .map_err(|e| format!("FITS fetch {path_for_task}: {e}"))?;

        // Every FITS file begins with a "SIMPLE" card; anything else means
        // we got the variant fallback, not the original
        if !bytes.starts_with(b"SIMPLE") {
            return Err(PipelineError::SourceUnavailable);
        }

        let processed = match (recipe, mtf) {
            (Some(recipe), _) => processing::recipe_fits_bytes(bytes, recipe, crop)?,
            (None, Some(m)) => processing::stretch_fits_bytes(
                bytes,
                m.bg_percent,
                m.sigma,
                m.green_removal,
                m.saturation,
                m.gradient,
                m.contrast,
                crop,
            )?,
            (None, None) => processing::process_fits_bytes(
                bytes,
                &params_for_task,
                object_name.as_deref(),
                crop,
            )?,
        };

        rt.block_on(hfs.add_variant(
            &volume,
            &path_for_task,
            Quality::Preview,
            &processed.preview_jpeg,
            "image/jpeg",
        ))
        .map_err(|e| format!("store preview variant: {e}"))?;
        rt.block_on(hfs.add_variant(
            &volume,
            &path_for_task,
            Quality::Thumbnail,
            &processed.thumbnail_jpeg,
            "image/jpeg",
        ))
        .map_err(|e| format!("store thumbnail variant: {e}"))?;

        Ok::<_, PipelineError>(processed)
    })
    .await;

    let processed = match result {
        Ok(Ok(processed)) => processed,
        Ok(Err(PipelineError::SourceUnavailable)) => {
            log::warn!(
                "process {id} for {}: original FITS at {hfs_path} unreachable from this host",
                user.user_id
            );
            return source_unavailable();
        }
        Ok(Err(PipelineError::Other(e))) => return internal("process pipeline", e),
        Err(e) => return internal("process pipeline task", e.to_string()),
    };

    // Record the processing on the image row; bumping updated_at busts the
    // versioned preview/thumbnail URLs and the variant ETag
    let db = state.db.clone();
    let hoardfs_for_hook = state.hoardfs.clone();
    let signer_for_hook = state.signer.clone();
    let blob_for_hook = image.blob_id.clone();
    let record_id = id.clone();
    let applied = serde_json::to_value(&processed.applied).unwrap_or_default();
    let applied_for_row = applied.clone();
    // The recipe is the record of what ran; `params` is its flat summary,
    // kept for readers that predate recipes
    let recipe_json = serde_json::to_value(&processed.recipe).unwrap_or_default();
    let recipe_for_row = recipe_json.clone();
    let existing_metadata = image.metadata.clone();
    let updated = tokio::task::spawn_blocking(move || {
        use crate::db::schema::images;
        use diesel::prelude::*;

        let mut root = existing_metadata
            .as_deref()
            .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        if let Some(obj) = root.as_object_mut() {
            obj.insert(
                "processing".to_string(),
                serde_json::json!({
                    "processed_at": chrono::Utc::now().to_rfc3339(),
                    "engine": "processinator-native",
                    "params": applied_for_row,
                    "recipe": recipe_for_row,
                    // What the frame was cut to for this run (null: the
                    // whole frame). The crop itself lives on the row
                    "crop": crop,
                }),
            );
        }

        let mut conn = db.get().map_err(|e| e.to_string())?;
        diesel::update(images::table.find(&record_id))
            .set((
                images::metadata.eq(Some(root.to_string())),
                images::updated_at.eq(chrono::Utc::now().naive_utc()),
            ))
            .execute(&mut conn)
            .map_err(|e| e.to_string())?;
        let image = images::table
            .find(&record_id)
            .first::<Image>(&mut conn)
            .map_err(|e| e.to_string())?;
        drop(conn);

        // The preview/thumbnail renditions were rewritten: their cached
        // digests are stale and any signed record referencing them must
        // follow the bytes (share::records). Best-effort, logged.
        if let Some(blob_id) = blob_for_hook.as_deref() {
            if let Err(e) = crate::share::records::on_variant_written(
                &db,
                &hoardfs_for_hook,
                signer_for_hook.as_deref(),
                blob_id,
                &crate::share::records::PUBLIC_RENDITIONS,
            ) {
                log::warn!(
                    "process {record_id}: digest invalidation after variant rewrite failed: {e}"
                );
            }
        }
        Ok::<_, String>(image)
    })
    .await;

    let image = match updated {
        Ok(Ok(image)) => image,
        Ok(Err(e)) => return internal("process record update", e),
        Err(e) => return internal("process record update task", e.to_string()),
    };

    // The run as a version of the image's picture, now its default. The
    // full-size picture is encoded only when it is kept
    let (versions_state, versions_rt, after) = (
        state.clone(),
        tokio::runtime::Handle::current(),
        image.clone(),
    );
    let (preview_dims, target_type) = (
        processed.preview_dims,
        processed.applied.target_type.clone(),
    );
    let (version, image) = tokio::task::spawn_blocking(move || {
        use crate::versions::{Kind, NewVersion, Pictures};
        if !crate::versions::kept(&versions_state, &after) {
            return (None, after);
        }
        let full = match crate::versions::full_jpeg(&processed.full) {
            Ok(full) => full,
            Err(e) => {
                log::warn!("versions: {e}");
                return (None, after);
            }
        };
        let mut new = NewVersion::new(
            Kind::Processed,
            Pictures {
                full: Some(full),
                preview: processed.preview_jpeg,
                thumbnail: processed.thumbnail_jpeg,
                size: (processed.full.width(), processed.full.height()),
            },
        );
        new.parent = parent;
        let version = crate::versions::after_run(&versions_state, &versions_rt, &after, new);
        let image = match &version {
            Some(_) => crate::versions::current(&versions_state, &after),
            None => after,
        };
        (version, image)
    })
    .await
    .unwrap_or((None, image));

    log::info!(
        "processed image {id} for {} ({}x{} preview) in {:?}",
        user.user_id,
        preview_dims.0,
        preview_dims.1,
        started.elapsed()
    );

    Json(serde_json::json!({
        "success": true,
        "targetType": target_type,
        "processingTime": started.elapsed().as_secs_f64(),
        "processingParams": applied,
        "recipe": recipe_json,
        "version": version.map(|v| crate::versions::brief(&v)),
        "image": super::api::image_out_linked(&state, image).await,
    }))
    .into_response()
}

/// Query for `GET /api/images/{id}/stretch-data`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StretchDataQuery {
    max_dim: Option<u32>,
    /// `gradient=0` (or `false`): build the payload without the gradient
    /// step, for the editor's gradient switch. Anything else, or absent,
    /// keeps it. A string, so `0`/`1` work as well as `false`/`true`.
    gradient: Option<String>,
    /// `calibrate=1` (or `true`): colour calibration after the gradient
    /// step, for the editor's colour-calibration switch. Anything else, or
    /// absent, leaves it out, which is what an upload's own look does.
    calibrate: Option<String>,
    /// A composite only: what to prepare each channel with for this
    /// payload, in place of what is stored (`metadata.composite.prep`,
    /// the same JSON). The composite editor tries settings with it;
    /// nothing is stored. Ignored for any other image.
    prep: Option<String>,
    /// A refined version of this image: the payload is built from the
    /// linear data its pass kept, not from the original. The pass already
    /// removed the gradient and calibrated the colour, so here the
    /// gradient step is off unless `gradient=1`, and all channels are
    /// normalised with one range.
    base: Option<String>,
}

/// Web default texture cap — half the desktop command's 4096: this payload
/// crosses the network, and 2048² RGB is already ~50 MB of raw floats.
const STRETCH_MAX_DIM_DEFAULT: u32 = 2048;
const STRETCH_MAX_DIM_MIN: u32 = 512;
const STRETCH_MAX_DIM_MAX: u32 = 4096;

/// `GET /api/images/{id}/stretch-data` — the live-stretch preview payload
/// (JSON header + histogram + planar f32 pixels) for the caller's image,
/// built by the same `stretch::display::build_stretch_payload` the desktop
/// command uses, so web preview ≡ desktop preview ≡ Apply output.
pub async fn stretch_data(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    Query(q): Query<StretchDataQuery>,
    headers: HeaderMap,
) -> Response {
    let started = std::time::Instant::now();
    let max_dim = q
        .max_dim
        .unwrap_or(STRETCH_MAX_DIM_DEFAULT)
        .clamp(STRETCH_MAX_DIM_MIN, STRETCH_MAX_DIM_MAX);
    let gradient = match q.base {
        Some(_) => matches!(q.gradient.as_deref(), Some("1") | Some("true")),
        None => !matches!(q.gradient.as_deref(), Some("0") | Some("false")),
    };
    let calibrate = matches!(q.calibrate.as_deref(), Some("1") | Some("true"));

    // Owner-scoped lookup, same as /process: someone else's image id is
    // indistinguishable from a missing one
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let lookup_id = id.clone();
    let image = match tokio::task::spawn_blocking(move || get_image_core(&db, &user_id, &lookup_id))
        .await
    {
        Ok(Ok(Some(image))) => image,
        Ok(Ok(None)) => return not_found(),
        Ok(Err(e)) => return internal("stretch-data lookup", e),
        Err(e) => return internal("stretch-data lookup task", e.to_string()),
    };

    // A composite has no FITS file of its own: its planes are those of its
    // components, named by channel in the payload.
    let composite = crate::composite::is_composite(&image);
    if !composite && !processable(&image) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({ "error": "image has no processable FITS asset" })),
        )
            .into_response();
    }
    let hfs_path = resolve_hfs_path(&image).unwrap_or_default();
    let crop = crate::crop::CropRect::of(&image);

    // The refined version whose linear data the payload is built from
    let base = match q.base.as_deref().filter(|_| !composite) {
        Some(version_id) => match super::refine::linear_version(&state, &image, version_id).await {
            Ok(version) => Some(version),
            Err(response) => return response,
        },
        None => None,
    };
    let base_key = base
        .as_ref()
        .and_then(|v| v.linear_key.as_deref())
        .map(|key| format!("-b{}", &blake3::hash(key.as_bytes()).to_hex()[..12]))
        .unwrap_or_default();

    // A trial preparation is read and checked here, before the cache is
    // consulted or anything is loaded: one that cannot be run is a 422.
    // (`composite::store::load_planes` checks again, against the channels
    // of the components themselves.)
    let trial_prep = match q.prep.as_deref().filter(|_| composite) {
        Some(text) => {
            let prep = match serde_json::from_str::<crate::composite::prep::Prep>(text) {
                Ok(prep) => prep,
                Err(e) => return invalid_prep(format!("prep: {e}")),
            };
            if let Some(settings) = crate::composite::store::settings_of(&image) {
                if let Err(problem) = crate::composite::prep::check(&prep, &settings.channels) {
                    return invalid_prep(problem);
                }
            }
            Some(prep)
        }
        None => None,
    };

    // The payload is a pure function of the FITS blob, the fixed prepare
    // config, the payload version (a browser must never parse a cached
    // body of one version as another), max_dim and the gradient and
    // colour-calibration switches —
    // deliberately NOT keyed on the row's updated_at,
    // so an Apply (which bumps the row) can't invalidate a cached payload.
    // A conditional hit exits before any HoardFS or pipeline work; paired
    // with `no-cache` the browser revalidates each open and reuses its
    // cached copy on the 304.
    //
    // A composite's blob is its manifest, which names the blob of every
    // component and where each sits; its planes also depend on what each
    // channel is prepared with (`metadata.composite.prep`, or the trial
    // preparation of the request), which is not in the manifest, so that
    // is part of the key: a trial equal to what is stored is the same
    // payload. The gradient and calibration switches of the request are
    // not: they have no effect on a composite.
    let crop_key = crop
        .map(|c| format!("-c{}.{}.{}.{}", c.x, c.y, c.w, c.h))
        .unwrap_or_default();
    let etag = image.blob_id.as_deref().map(|blob| {
        if composite {
            let prep = trial_prep.clone().unwrap_or_else(|| {
                crate::composite::store::settings_of(&image)
                    .map(|s| s.prep)
                    .unwrap_or_default()
            });
            let prep = serde_json::to_vec(&prep).unwrap_or_default();
            // ... and so does the owner's crop, which is on the row
            format!(
                "\"sd{}-c-{blob}-{max_dim}-p{}{}\"",
                crate::stretch::display::PAYLOAD_VERSION,
                &blake3::hash(&prep).to_hex()[..12],
                crop_key
            )
        } else {
            // The owner's crop changes the planes and is not in the blob
            format!(
                "\"sd{}-{blob}-{max_dim}{}{}{}{}\"",
                crate::stretch::display::PAYLOAD_VERSION,
                if gradient { "" } else { "-g0" },
                if calibrate { "-k1" } else { "" },
                crop_key,
                base_key
            )
        }
    });
    if let Some(etag) = &etag {
        if if_none_match_hits(&headers, etag) {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            let h = response.headers_mut();
            if let Ok(etag) = etag.parse() {
                h.insert(header::ETAG, etag);
            }
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-cache"),
            );
            return response;
        }
    }

    // Payload generation is seconds-scale CPU — share the per-user slot
    // with /process so one user can't stack pipeline runs on the VM
    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return busy_response(busy),
    };

    let accepts_gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("gzip"));

    let hfs_arc = state.hoardfs.clone();
    let rt = tokio::runtime::Handle::current();
    let volume = tenancy::volume_name(&user.user_id);
    let path_for_task = hfs_path.clone();
    let (task_state, task_user, task_image) = (state.clone(), user.user_id.clone(), image.clone());
    let result = tokio::task::spawn_blocking(move || {
        // The slot is held until the payload is built.
        let permit = permit;
        let payload = if composite {
            composite_payload(
                &task_state,
                &rt,
                &permit,
                &task_user,
                &task_image,
                max_dim,
                trial_prep,
            )?
        } else {
            let bytes = match &base {
                Some(version) => {
                    crate::versions::linear_fits(&task_state, &rt, &task_image, version)
                        .map_err(|e| format!("linear data of version {}: {e}", version.seq))?
                }
                None => {
                    let hfs = hfs_arc
                        .lock()
                        .map_err(|_| "HoardFS lock poisoned".to_string())?;
                    rt.block_on(hfs.get_file(&volume, &path_for_task))
                        .map_err(|e| format!("FITS fetch {path_for_task}: {e}"))?
                }
            };
            if !bytes.starts_with(b"SIMPLE") {
                return Err(PipelineError::SourceUnavailable);
            }

            // Same pipeline stages as Apply: StretchParams::default() has
            // gradient removal + autocrop on, and the gradient switch is the
            // one Apply gets as `backgroundRemoval`; colour calibration is
            // the recipe's `colorCalibrate` step; bg/sigma are irrelevant
            // here since the stretch itself happens in the shader
            processing::with_temp_fits(bytes, |tmp| {
                crate::stretch::display::build_stretch_payload(
                    tmp,
                    &crate::stretch::StretchParams {
                        gradient_removal: gradient,
                        color_calibration: calibrate,
                        linked_normalization: base.is_some(),
                        ..Default::default()
                    },
                    max_dim,
                    crop,
                )
            })?
        };

        // Float planes gzip ~30-50%; the fast level keeps this to a
        // fraction of the pipeline cost
        if accepts_gzip {
            let mut enc = flate2::write::GzEncoder::new(
                Vec::with_capacity(payload.len() / 2),
                flate2::Compression::fast(),
            );
            enc.write_all(&payload)
                .and_then(|_| enc.finish())
                .map(|gz| (gz, true))
                .map_err(|e| PipelineError::Other(format!("gzip: {e}")))
        } else {
            Ok((payload, false))
        }
    })
    .await;

    let (body, gzipped) = match result {
        Ok(Ok(out)) => out,
        Ok(Err(PipelineError::SourceUnavailable)) => {
            log::warn!(
                "stretch-data {id} for {}: original FITS at {hfs_path} unreachable from this host",
                user.user_id
            );
            return source_unavailable();
        }
        Ok(Err(PipelineError::Other(e))) => return internal("stretch-data payload", e),
        Err(e) => return internal("stretch-data payload task", e.to_string()),
    };

    log::info!(
        "stretch-data {id} for {} ({} bytes{}, max_dim {max_dim}) in {:?}",
        user.user_id,
        body.len(),
        if gzipped { " gzipped" } else { "" },
        started.elapsed()
    );

    let mut response = (StatusCode::OK, body).into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if gzipped {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    if let Some(etag) = etag.and_then(|e| e.parse().ok()) {
        h.insert(header::ETAG, etag);
    }
    response
}

/// The live-stretch payload of a composite: its components' planes, named
/// by channel. The header's starting green removal and saturation are the
/// ones of the look the composite was last rendered with. `trial_prep`
/// prepares the channels in place of the stored steps.
fn composite_payload(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    permit: &ProcessingPermit,
    user_id: &str,
    image: &Image,
    max_dim: u32,
    trial_prep: Option<crate::composite::prep::Prep>,
) -> Result<Vec<u8>, PipelineError> {
    use crate::composite::store::{self, CompositeError};
    let planes = store::load_planes(state, rt, permit, user_id, &image.id, trial_prep).map_err(
        |e| match e {
            CompositeError::SourceUnavailable(_) => PipelineError::SourceUnavailable,
            other => PipelineError::Other(other.to_string()),
        },
    )?;
    let (green_removal, saturation) = store::settings_of(image)
        .map(|s| (s.view.green_removal, s.view.saturation))
        .unwrap_or((0.0, 1.0));
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::stretch::display::build_composite_payload(
            &planes,
            green_removal,
            saturation,
            max_dim,
        )
    }))
    .map_err(|_| PipelineError::Other("composite payload panicked".to_string()))?
    .map_err(PipelineError::Other)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultsQuery {
    target_type: String,
}

/// `GET /api/processing/defaults?targetType=…` — the per-target parameter
/// table (native port of the desktop command).
pub async fn processing_defaults(Query(q): Query<DefaultsQuery>) -> Response {
    Json(processing::processing_defaults(&q.target_type)).into_response()
}

#[derive(Debug, Deserialize)]
pub struct ClassifyQuery {
    name: String,
}

/// `GET /api/processing/classify?name=…` — table/pattern classification
/// (no SIMBAD fallback; unmatched names come back "unknown").
pub async fn classify_target(Query(q): Query<ClassifyQuery>) -> Response {
    Json(processing::classify_target_native(&q.name)).into_response()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::commands::images::{create_image_core, CreateImageInput};
    use crate::daemon::auth::mint_token;
    use crate::db::test_support::{insert_user, test_pool};
    use axum::body::to_bytes;
    use axum::http::header;
    use tower::ServiceExt;

    fn synthetic_fits() -> Vec<u8> {
        let field = processinator::make_test_image(&processinator::SyntheticParams {
            rgb: true,
            seed: 7,
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seed.fits");
        processinator::write_fits(&field.data, &path).unwrap();
        std::fs::read(&path).unwrap()
    }

    /// alice + bob, one FITS-backed image for alice with variants from the
    /// FITS generator (the daemon's real pipeline configuration).
    pub(crate) async fn seeded() -> (Arc<DaemonState>, tempfile::TempDir, String, String, Image) {
        let tmp = tempfile::tempdir().unwrap();
        let db = test_pool();
        insert_user(&db, "alice");
        insert_user(&db, "bob");

        let mut hfs = hoardfs_volume::HoardFs::init(&tmp.path().join("hoardfs"))
            .await
            .unwrap();
        hfs.set_variant_pipeline(
            hoardfs_variant::VariantPipeline::new()
                .with_image_generator()
                .register(Box::new(crate::fits_variant::FitsVariantGenerator::new())),
        );

        tenancy::ensure_user_volume(&hfs, "alice").unwrap();
        hfs.put_file("user-alice", "/2026/m42.fits", &synthetic_fits())
            .await
            .unwrap();
        let blob_id = hfs
            .get_file_info("user-alice", "/2026/m42.fits")
            .unwrap()
            .current_version
            .blob_id;

        let image = create_image_core(
            &db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "m42.fits".to_string(),
                url: None,
                summary: Some("M42".to_string()),
                description: None,
                content_type: Some("image/fits".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: None,
                thumbnail: None,
            },
        )
        .unwrap();
        {
            use crate::db::schema::images;
            use diesel::prelude::*;
            let metadata = serde_json::json!({ "hoardfs": { "hfs_path": "/2026/m42.fits" } });
            diesel::update(images::table.find(&image.id))
                .set((
                    images::blob_id.eq(Some(blob_id)),
                    images::metadata.eq(Some(metadata.to_string())),
                ))
                .execute(&mut db.get().unwrap())
                .unwrap();
        }

        let alice = mint_token(&db, "alice", "t").unwrap().token;
        let bob = mint_token(&db, "bob", "t").unwrap().token;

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
        (state, tmp, alice, bob, image)
    }

    pub(crate) async fn request(
        router: &axum::Router,
        method: &str,
        token: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut req = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"));
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                axum::body::Body::from(v.to_string())
            }
            None => axum::body::Body::empty(),
        };
        let resp = router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), 64 << 20).await.unwrap().to_vec();
        (status, headers, bytes)
    }

    pub(crate) fn json(body: &[u8]) -> serde_json::Value {
        serde_json::from_slice(body).unwrap()
    }

    /// GET with extra request headers (conditional / encoding negotiation).
    pub(crate) async fn get_with_headers(
        router: &axum::Router,
        token: &str,
        uri: &str,
        extra: &[(header::HeaderName, &str)],
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut req = axum::http::Request::builder()
            .method("GET")
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"));
        for (name, value) in extra {
            req = req.header(name, *value);
        }
        let resp = router
            .clone()
            .oneshot(req.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), 64 << 20).await.unwrap().to_vec();
        (status, headers, bytes)
    }

    /// JSON header block of a stretch-data payload.
    fn payload_header(payload: &[u8]) -> serde_json::Value {
        let header_len = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
        serde_json::from_slice(&payload[4..4 + header_len]).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn processing_replaces_preview_and_busts_etag() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let preview_uri = format!("/api/images/{}/preview", img.id);

        let (status, headers, before) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_eq!(status, StatusCode::OK);
        let etag_before = headers
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();

        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", img.id),
            Some(serde_json::json!({ "stretchMethod": "arcsinh", "contrast": 1.5 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let result = json(&body);
        assert_eq!(result["success"], true);
        assert_eq!(result["targetType"], "emission_nebula"); // classified from "M42"
        assert_eq!(result["processingParams"]["stretchMethod"], "arcsinh");
        assert_eq!(result["image"]["processable"], true);
        assert!(result["processingTime"].as_f64().unwrap() > 0.0);

        // The served preview is now the processed JPEG with a fresh ETag
        let (status, headers, after) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_eq!(status, StatusCode::OK);
        let etag_after = headers.get(header::ETAG).unwrap().to_str().unwrap();
        assert_ne!(etag_before, etag_after);
        assert_ne!(before, after);
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/jpeg");

        // Metadata records the run
        let (_, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{}", img.id),
            None,
        )
        .await;
        let record = json(&body);
        let metadata: serde_json::Value =
            serde_json::from_str(record["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(metadata["processing"]["engine"], "processinator-native");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_user_processing_is_404() {
        let (state, _tmp, _alice, bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (status, _, _) = request(
            &router,
            "POST",
            &bob,
            &format!("/api/images/{}/process", img.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn non_fits_image_is_unprocessable() {
        let (state, _tmp, alice, _bob, _img) = seeded().await;
        // A PNG-backed image: present in HoardFS but not FITS
        {
            let png = {
                let img = image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
                let mut bytes = std::io::Cursor::new(Vec::new());
                image::DynamicImage::ImageRgb8(img)
                    .write_to(&mut bytes, image::ImageFormat::Png)
                    .unwrap();
                bytes.into_inner()
            };
            let hfs_arc = state.hoardfs.clone();
            tokio::task::block_in_place(|| {
                let hfs = hfs_arc.lock().unwrap();
                tokio::runtime::Handle::current()
                    .block_on(hfs.put_file("user-alice", "/2026/flat.png", &png))
                    .unwrap();
            });
        }
        let png_image = create_image_core(
            &state.db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "flat.png".to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: Some("image/png".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: Some(
                    serde_json::json!({ "hoardfs": { "hfs_path": "/2026/flat.png" } }).to_string(),
                ),
                thumbnail: None,
            },
        )
        .unwrap();

        let router = crate::daemon::router(state.clone());
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", png_image.id),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            String::from_utf8_lossy(&body)
        );
    }

    /// FITS-named file whose bytes aren't FITS — what HoardFS's
    /// variant fallback serves when an external source path is offline.
    /// Must come back 422 with a pointed message, not a parse-error 500.
    #[tokio::test(flavor = "multi_thread")]
    async fn variant_fallback_bytes_are_422() {
        let (state, _tmp, alice, _bob, _img) = seeded().await;
        {
            let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0];
            let hfs_arc = state.hoardfs.clone();
            tokio::task::block_in_place(|| {
                let hfs = hfs_arc.lock().unwrap();
                tokio::runtime::Handle::current()
                    .block_on(hfs.put_file("user-alice", "/2026/offline.fits", &jpeg))
                    .unwrap();
            });
        }
        let fake = create_image_core(
            &state.db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "offline.fits".to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: Some("image/fits".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: Some(
                    serde_json::json!({ "hoardfs": { "hfs_path": "/2026/offline.fits" } })
                        .to_string(),
                ),
                thumbnail: None,
            },
        )
        .unwrap();

        let router = crate::daemon::router(state.clone());
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", fake.id),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            String::from_utf8_lossy(&body)
        );
        let err = json(&body);
        assert!(err["error"].as_str().unwrap().contains("original"), "{err}");
    }

    #[tokio::test]
    async fn the_server_takes_only_so_many_runs_at_once() {
        let short = Duration::from_millis(40);
        let locks = ProcessingLocks::with_limits(2, short);
        assert_eq!(locks.slots(), 2);
        let alice = locks.acquire("alice").await.unwrap();
        let bob = locks.acquire("bob").await.unwrap();

        // A third user: nothing here and now, and nothing after the wait
        assert!(locks.try_acquire("carol").is_none());
        let asked = std::time::Instant::now();
        assert_eq!(locks.acquire("carol").await.err(), Some(Busy::Server));
        assert!(asked.elapsed() >= short, "waited for a slot first");
        // A user's own second run is refused at once, full server or not
        let asked = std::time::Instant::now();
        assert_eq!(locks.acquire("alice").await.err(), Some(Busy::User));
        assert!(asked.elapsed() < short);

        // Being refused left nothing held: a slot that frees is carol's
        drop(bob);
        let carol = locks.acquire("carol").await.unwrap();
        assert!(locks.try_acquire("bob").is_none(), "full again");
        // Every permit gives both of its slots back, however it ends
        drop(alice);
        let panicked = {
            let locks = locks.clone();
            tokio::spawn(async move {
                let _permit = locks.acquire("dave").await.unwrap();
                panic!("a run that dies");
            })
            .await
        };
        assert!(panicked.is_err());
        drop(carol);
        let all: Vec<_> = ["alice", "dave"]
            .iter()
            .map(|user| locks.try_acquire(user).expect("free again"))
            .collect();
        assert_eq!(all.len(), 2);
        assert!(locks.try_acquire("carol").is_none());

        // Never fewer than one slot
        assert_eq!(ProcessingLocks::with_limits(0, short).slots(), 1);
    }

    #[tokio::test]
    async fn a_request_waits_for_a_slot_that_frees_up() {
        let locks = ProcessingLocks::with_limits(1, Duration::from_secs(30));
        let alice = locks.acquire("alice").await.unwrap();
        let waiting = {
            let locks = locks.clone();
            tokio::spawn(async move { locks.acquire("bob").await.map(|_permit| ()) })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiting.is_finished(), "bob waits while alice runs");
        // While bob waits, a second request of bob's is his own run
        assert_eq!(locks.acquire("bob").await.err(), Some(Busy::User));
        drop(alice);
        assert_eq!(waiting.await.unwrap(), Ok(()));
        // And bob's permit, dropped with his task, left the server free
        assert!(locks.try_acquire("alice").is_some());
    }

    #[tokio::test]
    async fn a_waiting_request_that_goes_away_holds_nothing() {
        let locks = ProcessingLocks::with_limits(1, Duration::from_secs(30));
        let alice = locks.acquire("alice").await.unwrap();
        // Bob's request is dropped mid-wait (the client went away)
        let gone = tokio::time::timeout(Duration::from_millis(30), locks.acquire("bob")).await;
        assert!(gone.is_err());
        drop(alice);
        assert!(locks.try_acquire("bob").is_some());
    }

    #[test]
    fn the_limits_come_from_the_environment_when_it_names_them() {
        let limits = |slots, wait| {
            let locks = ProcessingLocks::from_settings(slots, wait);
            (locks.slots(), locks.wait)
        };
        assert_eq!(limits(None, None), (DEFAULT_SLOTS, DEFAULT_SLOT_WAIT));
        assert_eq!(limits(Some("4"), Some(" 3 ")), (4, Duration::from_secs(3)));
        // No waiting at all is a choice; no slots at all is not
        assert_eq!(
            limits(Some("0"), Some("0")),
            (DEFAULT_SLOTS, Duration::ZERO)
        );
        assert_eq!(
            limits(Some("many"), Some("-1")),
            (DEFAULT_SLOTS, DEFAULT_SLOT_WAIT)
        );
        assert_eq!(ProcessingLocks::default().slots(), DEFAULT_SLOTS);
    }

    /// A third user's request, with the server's slots all taken by two
    /// others: refused after the wait, told why and when to come back,
    /// and served once a slot is free.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_beyond_the_servers_slots_is_429_until_one_frees() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let full = Arc::new(DaemonState {
            db: state.db.clone(),
            hoardfs: state.hoardfs.clone(),
            oidc: None,
            limits: Default::default(),
            session_key: [7u8; 32],
            processing: ProcessingLocks::with_limits(2, Duration::from_millis(40)),
            tetra3_db: None,
            tetra3_cache: Default::default(),
            uploads_dir: state.uploads_dir.clone(),
            handles: Default::default(),
            signer: None,
            mailer: Arc::new(crate::mail::LogMailer::default()),
            magic: Default::default(),
            refine: Default::default(),
            versions: Default::default(),
        });
        let router = crate::daemon::router(full.clone());
        let others = [
            full.processing.try_acquire("bob").unwrap(),
            full.processing.try_acquire("carol").unwrap(),
        ];

        for (method, uri) in [
            ("POST", format!("/api/images/{}/process", img.id)),
            ("GET", format!("/api/images/{}/stretch-data", img.id)),
            ("POST", format!("/api/images/{}/plate-solve", img.id)),
        ] {
            let (status, headers, body) = request(&router, method, &alice, &uri, None).await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{uri}");
            assert_eq!(json(&body)["reason"], "server_busy", "{uri}");
            assert_eq!(headers.get(header::RETRY_AFTER).unwrap(), "10", "{uri}");
            // Nothing of alice's is left held by the refusal
            assert!(!full.processing.held.lock().unwrap().contains("alice"));
        }

        drop(others);
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", img.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        // The run gave its slots back
        assert_eq!(full.processing.slots.available_permits(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_run_from_same_user_is_429() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());

        let _held = state.processing.try_acquire("alice").unwrap();
        let (status, headers, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", img.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(json(&body)["error"], "processing already in progress");
        assert_eq!(json(&body)["reason"], "user_busy");
        assert!(headers.get(header::RETRY_AFTER).is_none());

        // Slot frees on drop
        drop(_held);
        assert!(state.processing.try_acquire("alice").is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn defaults_and_classify_routes() {
        let (state, _tmp, alice, _bob, _img) = seeded().await;
        let router = crate::daemon::router(state.clone());

        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            "/api/processing/defaults?targetType=galaxy",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let defaults = json(&body);
        assert_eq!(defaults["stretchFactor"], 0.12);
        assert_eq!(defaults["targetType"], "galaxy");

        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            "/api/processing/classify?name=Sh2-155",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let info = json(&body);
        assert_eq!(info["targetType"], "emission_nebula");
        assert_eq!(info["confidence"], 0.9);

        // Auth required
        let (status, _, _) = request(
            &router,
            "GET",
            "nope",
            "/api/processing/classify?name=M42",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_roundtrip_and_304() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let uri = format!("/api/images/{}/stretch-data", img.id);

        let (status, headers, body) = request(&router, "GET", &alice, &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/octet-stream"
        );
        assert_eq!(
            headers.get(header::CACHE_CONTROL).unwrap(),
            "private, no-cache"
        );
        let etag = headers
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(etag.starts_with("\"sd2-"), "{etag}");

        // RGB synthetic → 3 channels, 65536-bin green histogram, and no
        // downsample (256² is under the web default cap)
        let h = payload_header(&body);
        assert_eq!(h["version"], 2);
        assert_eq!(h["channels"], 3);
        assert_eq!(h["histBins"], 65536);
        assert_eq!(h["stats"].as_array().unwrap().len(), 3);
        assert_eq!(h["linkedStats"].as_array().unwrap().len(), 3);
        assert_eq!(h["width"], h["fullWidth"]);

        // Conditional revalidation exits before any pipeline work
        let (status, headers, body) =
            get_with_headers(&router, &alice, &uri, &[(header::IF_NONE_MATCH, &etag)]).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert!(body.is_empty());
        assert_eq!(headers.get(header::ETAG).unwrap().to_str().unwrap(), etag);
    }

    /// The editor's gradient switch: `gradient=0` is another payload under
    /// another ETag, and Apply with `backgroundRemoval: false` runs, stores
    /// and returns a recipe whose gradient step is switched off.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_gradient_switch_reaches_payload_and_apply() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let uri = format!("/api/images/{}/stretch-data", img.id);
        let etag_of = |headers: &HeaderMap| {
            headers
                .get(header::ETAG)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        };

        let (_, with_headers, with) = request(&router, "GET", &alice, &uri, None).await;
        let (status, without_headers, without) =
            request(&router, "GET", &alice, &format!("{uri}?gradient=0"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(etag_of(&with_headers), etag_of(&without_headers));
        assert!(etag_of(&without_headers).ends_with("-g0\""));
        assert_ne!(with, without, "the gradient step changes the pixels");
        // `false` is the same switch; anything else leaves the step on
        let (_, h, _) = request(
            &router,
            "GET",
            &alice,
            &format!("{uri}?gradient=false"),
            None,
        )
        .await;
        assert_eq!(etag_of(&h), etag_of(&without_headers));
        let (_, h, _) = request(&router, "GET", &alice, &format!("{uri}?gradient=1"), None).await;
        assert_eq!(etag_of(&h), etag_of(&with_headers));

        let process_uri = format!("/api/images/{}/process", img.id);
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({ "stretchMethod": "mtf", "bgPercent": 0.25, "sigma": 2.0 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert!(json(&body)["recipe"]["steps"][0].get("enabled").is_none());
        let (_, _, on) = request(&router, "GET", &alice, &preview_uri, None).await;

        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({
                "stretchMethod": "mtf", "bgPercent": 0.25, "sigma": 2.0,
                "backgroundRemoval": false,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let recipe = json(&body)["recipe"].clone();
        assert_eq!(recipe["steps"][0]["op"], "gradient");
        assert_eq!(recipe["steps"][0]["enabled"], false);
        let (_, _, off) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(on, off);
    }

    /// The editor's colour-calibration switch: `calibrate=1` is another
    /// payload under another ETag, it is what a recipe's linear phase makes
    /// for `gradient` then `colorCalibrate`, and it combines with the
    /// gradient switch.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_calibration_switch_reaches_the_payload() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let uri = format!("/api/images/{}/stretch-data", img.id);
        let etag_of = |headers: &HeaderMap| {
            headers
                .get(header::ETAG)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        };

        let (_, plain_headers, plain) = request(&router, "GET", &alice, &uri, None).await;
        let (status, on_headers, on) =
            request(&router, "GET", &alice, &format!("{uri}?calibrate=1"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(etag_of(&on_headers).ends_with("-k1\""));
        assert_ne!(etag_of(&plain_headers), etag_of(&on_headers));
        assert_ne!(
            plain, on,
            "calibration changes the pixels of a colour frame"
        );
        // `true` is the same switch; anything else, and absent, leave it out
        let (_, h, _) = request(
            &router,
            "GET",
            &alice,
            &format!("{uri}?calibrate=true"),
            None,
        )
        .await;
        assert_eq!(etag_of(&h), etag_of(&on_headers));
        let (_, h, body) =
            request(&router, "GET", &alice, &format!("{uri}?calibrate=0"), None).await;
        assert_eq!(etag_of(&h), etag_of(&plain_headers));
        assert_eq!(body, plain);
        // Both switches: gradient off, calibration on
        let (_, h, both) = request(
            &router,
            "GET",
            &alice,
            &format!("{uri}?gradient=0&calibrate=1"),
            None,
        )
        .await;
        assert!(etag_of(&h).ends_with("-g0-k1\""));
        assert_ne!(both, on);

        // The payload's pixels are what the recipe's steps before the
        // stretch make: Apply and the preview start from the same data
        let recipe: processinator::Recipe = serde_json::from_value(serde_json::json!({
            "version": 1,
            "steps": [
                { "op": "gradient" },
                { "op": "colorCalibrate" },
                { "op": "stretch", "algorithm": { "method": "mtf", "bgPercent": 0.15, "sigma": 3.0, "linked": true } },
            ],
        }))
        .unwrap();
        let wanted = processing::with_temp_fits(synthetic_fits(), |tmp| {
            let image = processinator::read_fits(tmp).map_err(|e| e.to_string())?;
            let prepared =
                processinator::prepare_recipe(image, &recipe).map_err(|e| e.to_string())?;
            Ok(processinator::build_display_payload(
                &prepared,
                &processinator::DisplayPayloadOptions {
                    max_dim: STRETCH_MAX_DIM_DEFAULT as usize,
                    hist_bins: 1 << 16,
                    pixel_format: processinator::PixelFormat::F32,
                    green_removal: processinator::PipelineConfig::default().green_removal,
                    saturation: processinator::PipelineConfig::default().saturation,
                },
            ))
        })
        .unwrap();
        assert_eq!(on, wanted, "the payload is the recipe's linear phase");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_contrast_slider_becomes_the_last_step() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let process_uri = format!("/api/images/{}/process", img.id);
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let ops = |recipe: &serde_json::Value| -> Vec<String> {
            recipe["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["op"].as_str().unwrap().to_string())
                .collect()
        };
        let base = serde_json::json!({
            "stretchMethod": "mtf", "bgPercent": 0.25, "sigma": 2.0,
            "greenRemoval": 0.5, "saturation": 1.25,
        });
        let with = |extra: serde_json::Value| {
            let mut body = base.clone();
            for (k, v) in extra.as_object().unwrap() {
                body[k] = v.clone();
            }
            Some(body)
        };

        // No contrast, and a contrast of 1: no step, and the same picture
        let (status, _, body) =
            request(&router, "POST", &alice, &process_uri, Some(base.clone())).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let plain_ops = ops(&json(&body)["recipe"]);
        assert!(!plain_ops.contains(&"contrast".to_string()));
        let (_, _, plain) = request(&router, "GET", &alice, &preview_uri, None).await;
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            with(serde_json::json!({ "contrast": 1.0 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ops(&json(&body)["recipe"]), plain_ops);

        // Above 1: the last step, after green removal and saturation
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            with(serde_json::json!({ "contrast": 1.6 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let recipe = json(&body)["recipe"].clone();
        let got = ops(&recipe);
        assert_eq!(got.last().map(String::as_str), Some("contrast"));
        assert_eq!(got[..got.len() - 1], plain_ops[..]);
        assert_eq!(recipe["steps"][got.len() - 1]["amount"], 1.6);
        assert_eq!(json(&body)["processingParams"]["contrast"], 1.6);
        let (_, _, boosted) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(plain, boosted);

        // With a view (curves or per-channel): after the view step
        let view = serde_json::json!({
            "channels": [
                { "id": "R", "enabled": true, "color": [1, 0, 0], "auto": true, "black": 0, "white": 1, "mid": 0.5, "curve": [[0, 0], [1, 1]] },
                { "id": "G", "enabled": true, "color": [0, 1, 0], "auto": true, "black": 0, "white": 1, "mid": 0.5, "curve": [[0, 0], [1, 1]] },
                { "id": "B", "enabled": true, "color": [0, 0, 1], "auto": true, "black": 0, "white": 1, "mid": 0.5, "curve": [[0, 0], [1, 1]] },
            ],
            "linked": true,
            "master": [[0, 0], [0.5, 0.6], [1, 1]],
            "saturation": 1.25, "greenRemoval": 0.5, "background": 0.25,
        });
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            with(serde_json::json!({ "contrast": 1.4, "view": view })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let got = ops(&json(&body)["recipe"]);
        assert_eq!(
            got[got.len() - 2..],
            ["view".to_string(), "contrast".to_string()]
        );

        // Out of the step's range is refused, not clamped
        let (status, _, _) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            with(serde_json::json!({ "contrast": 9.0, "view": view })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // And without a view: the same refusal, not a failed run
        for extra in [
            serde_json::json!({ "contrast": 9.0 }),
            serde_json::json!({ "saturation": 40.0 }),
        ] {
            let (status, _, body) =
                request(&router, "POST", &alice, &process_uri, with(extra)).await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{}",
                String::from_utf8_lossy(&body)
            );
            assert_eq!(json(&body)["error"], "invalid_params");
        }
        // Nothing ran: the image still has the last good recipe
        let (_, _, after) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert!(!after.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_gzip_when_accepted() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let uri = format!("/api/images/{}/stretch-data", img.id);

        let (_, _, plain) = request(&router, "GET", &alice, &uri, None).await;
        let (status, headers, gz) = get_with_headers(
            &router,
            &alice,
            &uri,
            &[(header::ACCEPT_ENCODING, "gzip, deflate, br")],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(header::CONTENT_ENCODING).unwrap(), "gzip");
        assert_eq!(headers.get(header::VARY).unwrap(), "Accept-Encoding");
        assert!(gz.len() < plain.len(), "{} !< {}", gz.len(), plain.len());

        let mut decoded = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&gz[..]), &mut decoded)
            .unwrap();
        assert_eq!(decoded, plain);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_user_stretch_data_is_404() {
        let (state, _tmp, _alice, bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (status, _, _) = request(
            &router,
            "GET",
            &bob,
            &format!("/api/images/{}/stretch-data", img.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_shares_processing_slot() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let _held = state.processing.try_acquire("alice").unwrap();
        let (status, _, _) = request(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{}/stretch-data", img.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_non_fits_is_422() {
        let (state, _tmp, alice, _bob, _img) = seeded().await;
        {
            let png = {
                let img = image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
                let mut bytes = std::io::Cursor::new(Vec::new());
                image::DynamicImage::ImageRgb8(img)
                    .write_to(&mut bytes, image::ImageFormat::Png)
                    .unwrap();
                bytes.into_inner()
            };
            let hfs_arc = state.hoardfs.clone();
            tokio::task::block_in_place(|| {
                let hfs = hfs_arc.lock().unwrap();
                tokio::runtime::Handle::current()
                    .block_on(hfs.put_file("user-alice", "/2026/flat.png", &png))
                    .unwrap();
            });
        }
        let png_image = create_image_core(
            &state.db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "flat.png".to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: Some("image/png".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: Some(
                    serde_json::json!({ "hoardfs": { "hfs_path": "/2026/flat.png" } }).to_string(),
                ),
                thumbnail: None,
            },
        )
        .unwrap();

        let router = crate::daemon::router(state.clone());
        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{}/stretch-data", png_image.id),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            String::from_utf8_lossy(&body)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_max_dim_caps_texture() {
        let (state, _tmp, alice, _bob, _img) = seeded().await;
        // A frame large enough that the clamp floor (512) forces a downsample
        let big = {
            let field = processinator::make_test_image(&processinator::SyntheticParams {
                rgb: true,
                seed: 11,
                width: 700,
                height: 700,
                ..Default::default()
            });
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("big.fits");
            processinator::write_fits(&field.data, &path).unwrap();
            std::fs::read(&path).unwrap()
        };
        {
            let hfs_arc = state.hoardfs.clone();
            tokio::task::block_in_place(|| {
                let hfs = hfs_arc.lock().unwrap();
                tokio::runtime::Handle::current()
                    .block_on(hfs.put_file("user-alice", "/2026/big.fits", &big))
                    .unwrap();
            });
        }
        let image = create_image_core(
            &state.db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "big.fits".to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: Some("image/fits".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: Some(
                    serde_json::json!({ "hoardfs": { "hfs_path": "/2026/big.fits" } }).to_string(),
                ),
                thumbnail: None,
            },
        )
        .unwrap();

        let router = crate::daemon::router(state.clone());
        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{}/stretch-data?maxDim=512", image.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let h = payload_header(&body);
        let width = h["width"].as_u64().unwrap();
        let full_width = h["fullWidth"].as_u64().unwrap();
        assert!(full_width > 512, "{full_width}");
        assert!(
            width <= 512 && width < full_width,
            "{width} vs {full_width}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mtf_process_applies_live_stretch_params() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let (_, _, before) = request(&router, "GET", &alice, &preview_uri, None).await;

        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", img.id),
            Some(serde_json::json!({
                "stretchMethod": "mtf",
                "bgPercent": 0.25,
                "sigma": 2.0
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let result = json(&body);
        assert_eq!(result["success"], true);
        assert_eq!(result["processingParams"]["stretchMethod"], "mtf");
        assert_eq!(result["processingParams"]["bgPercent"], 0.25);
        assert_eq!(result["processingParams"]["sigma"], 2.0);
        // Cosmetic params omitted → pipeline defaults recorded
        assert_eq!(result["processingParams"]["greenRemoval"], 0.5);
        assert_eq!(result["processingParams"]["saturation"], 1.25);

        // The served preview is now the MTF render
        let (_, _, after) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(before, after);

        // Explicit cosmetic params are honored: recorded in the echo AND
        // reaching the pipeline (a heavy saturation boost changes pixels)
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", img.id),
            Some(serde_json::json!({
                "stretchMethod": "mtf",
                "bgPercent": 0.25,
                "sigma": 2.0,
                "greenRemoval": 0.0,
                "saturation": 2.0
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let result = json(&body);
        assert_eq!(result["processingParams"]["greenRemoval"], 0.0);
        assert_eq!(result["processingParams"]["saturation"], 2.0);
        let (_, _, saturated) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(after, saturated);
    }

    /// Whatever form the request takes, the recipe that ran is stored with
    /// the image and returned; sending it back gives the same preview, and
    /// sending it back edited gives another.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_stored_recipe_can_be_sent_back() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let process_uri = format!("/api/images/{}/process", img.id);
        let image_uri = format!("/api/images/{}", img.id);

        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({ "stretchMethod": "mtf", "bgPercent": 0.25, "sigma": 2.0 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let returned = json(&body)["recipe"].clone();
        assert_eq!(returned["version"], 1);
        let ops: Vec<&str> = returned["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["op"].as_str().unwrap())
            .collect();
        assert_eq!(ops, ["gradient", "stretch", "greenRemoval", "saturation"]);
        assert_eq!(returned["steps"][1]["algorithm"]["bgPercent"], 0.25);
        let (_, _, first) = request(&router, "GET", &alice, &preview_uri, None).await;

        // It is on the image row, beside the flat summary
        let (_, _, body) = request(&router, "GET", &alice, &image_uri, None).await;
        let metadata: serde_json::Value =
            serde_json::from_str(json(&body)["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(metadata["processing"]["recipe"], returned);
        assert_eq!(metadata["processing"]["params"]["stretchMethod"], "mtf");
        assert_eq!(metadata["processing"]["engine"], "processinator-native");

        // Process with something else in between, so the next result is not
        // simply the bytes that were already there
        let (status, _, _) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, other) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(first, other);
        let (_, _, body) = request(&router, "GET", &alice, &image_uri, None).await;
        let metadata: serde_json::Value =
            serde_json::from_str(json(&body)["metadata"].as_str().unwrap()).unwrap();
        let dialog_ops: Vec<&str> = metadata["processing"]["recipe"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["op"].as_str().unwrap())
            .collect();
        assert!(dialog_ops.contains(&"colorCalibrate"), "{dialog_ops:?}");

        // Sending the first recipe back reproduces the first preview
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({ "recipe": returned })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(json(&body)["recipe"], returned);
        assert_eq!(json(&body)["processingParams"]["bgPercent"], 0.25);
        let (_, _, again) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_eq!(first, again);

        // An edited recipe: a step the two parameter forms cannot express
        let mut edited = returned.clone();
        edited["steps"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "op": "curve", "points": [[0, 0], [0.5, 0.75], [1, 1]] }));
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({ "recipe": edited })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(json(&body)["recipe"]["steps"][4]["op"], "curve");
        let (_, _, curved) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(first, curved);
    }

    fn rgb_view(linked: bool) -> serde_json::Value {
        let channel = |id: &str, color: [f64; 3]| {
            serde_json::json!({
                "id": id, "enabled": true, "color": color, "auto": false,
                "black": 0.02, "white": 0.9, "mid": 0.1, "curve": [[0.0, 0.0], [1.0, 1.0]],
            })
        };
        serde_json::json!({
            "channels": [
                channel("R", [1.0, 0.0, 0.0]),
                channel("G", [0.0, 1.0, 0.0]),
                channel("B", [0.0, 0.0, 1.0]),
            ],
            "linked": linked,
            "master": [[0.0, 0.0], [1.0, 1.0]],
            "saturation": 1.25,
            "greenRemoval": 0.5,
            "background": 0.25,
        })
    }

    /// The live stretch sends its view when it holds curves or a stretch per
    /// channel. The run is the usual linear steps and then the view; a curve
    /// changes the picture; and the stored recipe reproduces it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_live_stretch_can_send_a_view() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let process_uri = format!("/api/images/{}/process", img.id);
        let mtf = |view: serde_json::Value| serde_json::json!({ "stretchMethod": "mtf", "bgPercent": 0.25, "sigma": 2.0, "view": view });

        // Linked, no curves
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(mtf(rgb_view(true))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let result = json(&body);
        let ops: Vec<&str> = result["recipe"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["op"].as_str().unwrap())
            .collect();
        assert_eq!(ops, ["gradient", "view"]);
        assert_eq!(result["recipe"]["steps"][1]["sigma"], 2.0);
        assert_eq!(result["recipe"]["steps"][1]["view"]["background"], 0.25);
        assert_eq!(result["processingParams"]["stretchMethod"], "view");
        assert_eq!(result["processingParams"]["bgPercent"], 0.25);
        let (_, _, linked) = request(&router, "GET", &alice, &preview_uri, None).await;

        // The same with the red channel's curve pulled flat to zero: another picture
        let mut curved = rgb_view(true);
        curved["channels"][0]["curve"] = serde_json::json!([[0.0, 0.0], [1.0, 0.0]]);
        let (status, _, body) =
            request(&router, "POST", &alice, &process_uri, Some(mtf(curved))).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let stored = json(&body)["recipe"].clone();
        let (_, _, with_curve) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(linked, with_curve);

        // Per channel: the view's own numbers, so another picture again
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(mtf(rgb_view(false))),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert!(json(&body)["processingParams"].get("bgPercent").is_none());
        let (_, _, per_channel) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_ne!(per_channel, with_curve);
        assert_ne!(per_channel, linked);

        // The stored recipe of the curved run gives the curved picture back
        let (status, _, _) = request(
            &router,
            "POST",
            &alice,
            &process_uri,
            Some(serde_json::json!({ "recipe": stored })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, again) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_eq!(again, with_curve);
    }

    /// A view that is not one is a 422 and nothing is touched.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_invalid_view_is_422_and_changes_nothing() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let process_uri = format!("/api/images/{}/process", img.id);
        let (_, _, before) = request(&router, "GET", &alice, &preview_uri, None).await;

        let mut bad_curve = rgb_view(true);
        bad_curve["master"] = serde_json::json!([[0.0, 0.0], [1.0, 2.0]]);
        for view in [serde_json::json!({ "channels": "all of them" }), bad_curve] {
            let (status, _, body) = request(
                &router,
                "POST",
                &alice,
                &process_uri,
                Some(serde_json::json!({ "stretchMethod": "mtf", "view": view })),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            let err = json(&body);
            assert_eq!(err["error"], "invalid_view");
            assert!(err["message"].as_str().unwrap().contains("view"), "{err}");
        }
        let (_, _, after) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_eq!(before, after);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_invalid_recipe_is_422_and_changes_nothing() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let preview_uri = format!("/api/images/{}/preview", img.id);
        let (_, _, before) = request(&router, "GET", &alice, &preview_uri, None).await;

        for (recipe, step, needle) in [
            (
                serde_json::json!({ "version": 1, "steps": [
                    { "op": "stretch", "algorithm": { "method": "arcsinh", "factor": 0.1 } },
                    { "op": "saturation", "amount": 9 }
                ]}),
                serde_json::json!(1),
                "step 1 (saturation)",
            ),
            (
                serde_json::json!({ "version": 1, "steps": [{ "op": "sharpen" }] }),
                serde_json::Value::Null,
                "unknown variant `sharpen`",
            ),
            (
                serde_json::json!({ "version": 1, "steps": [{ "op": "gradient" }] }),
                serde_json::Value::Null,
                "no enabled stretch or view step",
            ),
        ] {
            let (status, _, body) = request(
                &router,
                "POST",
                &alice,
                &format!("/api/images/{}/process", img.id),
                Some(serde_json::json!({ "recipe": recipe })),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            let result = json(&body);
            assert_eq!(result["error"], "invalid_recipe");
            assert_eq!(result["step"], step);
            let message = result["message"].as_str().unwrap();
            assert!(message.contains(needle), "{message}");
        }

        let (_, _, after) = request(&router, "GET", &alice, &preview_uri, None).await;
        assert_eq!(before, after);
        // and the slot was not left held
        let (status, _, _) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", img.id),
            Some(serde_json::json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    /// Server-side processing rewrites the preview/thumbnail variants of a
    /// published, signed image: the old blob CIDs retire, the records are
    /// re-signed with the new CIDs, and those serve bytes that hash to them.
    #[tokio::test(flavor = "multi_thread")]
    async fn processing_resigns_records_and_retires_old_blob_cids() {
        use crate::commands::collections::{create_collection_core, CreateCollectionInput};
        use crate::commands::images::add_image_to_collection_core;
        use crate::commands::publish::{publish_collection_core, PublishVisibility};
        use crate::db::schema::{blob_digests, images as images_table, users};
        use crate::share::records;
        use diesel::prelude::*;
        use sha2::Digest;

        let (seeded_state, _tmp, alice, _bob, image) = seeded().await;
        let state = Arc::new(DaemonState {
            db: seeded_state.db.clone(),
            hoardfs: seeded_state.hoardfs.clone(),
            oidc: None,
            limits: Default::default(),
            session_key: [7u8; 32],
            processing: Default::default(),
            tetra3_db: None,
            tetra3_cache: Default::default(),
            uploads_dir: std::env::temp_dir().join("astra-test-uploads"),
            handles: Default::default(),
            mailer: Arc::new(crate::mail::LogMailer::default()),
            magic: Default::default(),
            refine: Default::default(),
            versions: Default::default(),
            signer: Some(Arc::new(crate::daemon::gallery::tests::test_signer())),
        });

        // Publish the FITS image in a signed public collection.
        let collection = create_collection_core(
            &state.db,
            "alice",
            CreateCollectionInput {
                name: "Orion".to_string(),
                description: None,
                visibility: None,
                template: None,
                tags: None,
            },
        )
        .unwrap();
        add_image_to_collection_core(&state.db, "alice", &image.id, &collection.id).unwrap();
        publish_collection_core(
            &state.db,
            "alice",
            &collection.id,
            PublishVisibility::Public,
            None,
        )
        .unwrap();
        diesel::update(users::table.find("alice"))
            .set(users::did.eq(Some(crate::daemon::records::tests::DID)))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
        let signed = {
            let state = state.clone();
            let cid = collection.id.clone();
            tokio::task::spawn_blocking(move || {
                records::publish_signed(
                    &state.db,
                    &state.hoardfs,
                    state.signer.as_ref().unwrap(),
                    "alice",
                    &cid,
                )
            })
            .await
            .unwrap()
            .unwrap()
            .expect("alice has a DID")
        };
        assert_eq!(signed.image_count, 1);

        let blob_id: String = images_table::table
            .find(&image.id)
            .select(images_table::blob_id)
            .first::<Option<String>>(&mut state.db.get().unwrap())
            .unwrap()
            .unwrap();
        let published_cids = || -> (String, String) {
            let rkey: String = images_table::table
                .find(&image.id)
                .select(images_table::rkey)
                .first::<Option<String>>(&mut state.db.get().unwrap())
                .unwrap()
                .unwrap();
            let row = records::stored_record(
                &mut state.db.get().unwrap(),
                "alice",
                records::IMAGE_NSID,
                &rkey,
            )
            .unwrap()
            .unwrap();
            let v: serde_json::Value = serde_json::from_str(&row.signed_json).unwrap();
            let link = |q: &str| {
                v.pointer(&format!("/record/{q}/ref/$link"))
                    .and_then(|l| l.as_str())
                    .unwrap()
                    .to_string()
            };
            (link("preview"), link("thumbnail"))
        };
        let digest_rows = || -> Vec<crate::db::models::BlobDigest> {
            blob_digests::table
                .filter(blob_digests::blob_id.eq(&blob_id))
                .order(blob_digests::quality.asc())
                .load(&mut state.db.get().unwrap())
                .unwrap()
        };
        let hashes_to = |cid: &str, body: &[u8]| {
            let cid: ipld_core::cid::Cid = cid.parse().unwrap();
            let digest: [u8; 32] = sha2::Sha256::digest(body).into();
            cid.hash().digest() == &digest[..]
        };

        let router = crate::daemon::router(state.clone());
        // (The small synthetic FITS yields byte-identical renditions, so
        // the two CIDs may coincide; everything below holds either way.)
        let (old_preview, old_thumb) = published_cids();
        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/blob/{old_preview}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(hashes_to(&old_preview, &body));

        // The real write path: Apply (MTF) rewrites both renditions.
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/process", image.id),
            Some(serde_json::json!({
                "stretchMethod": "mtf",
                "bgPercent": 0.25,
                "sigma": 2.0
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

        // Old CIDs are gone from the index and the records.
        let (status, _, _) = request(
            &router,
            "GET",
            &alice,
            &format!("/blob/{old_preview}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = request(
            &router,
            "GET",
            &alice,
            &format!("/blob/{old_thumb}/thumbnail"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (new_preview, new_thumb) = published_cids();
        assert_ne!(new_preview, old_preview);
        assert_ne!(new_thumb, old_thumb);

        // The new CIDs serve bytes that hash to them.
        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/blob/{new_preview}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(hashes_to(&new_preview, &body));
        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/blob/{new_thumb}/thumbnail"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(hashes_to(&new_thumb, &body));

        // Exactly one digest row per quality, each naming the current bytes.
        let rows = digest_rows();
        assert_eq!(
            rows.iter().map(|r| r.quality.as_str()).collect::<Vec<_>>(),
            vec!["preview", "thumbnail"]
        );
        assert_eq!(rows[0].cid, new_preview);
        assert_eq!(rows[1].cid, new_thumb);
        assert!(rows.iter().all(|r| r.variant_blob_id.is_some()));
    }

    // --- /plate-solve endpoint guards (handler in daemon::solve, sharing
    // this module's seeded() fixture and the processing slot) ---

    #[tokio::test]
    async fn cross_user_plate_solve_is_404() {
        let (state, _tmp, _alice, bob, image) = seeded().await;
        let router = crate::daemon::router(state);
        let (status, _, _) = request(
            &router,
            "POST",
            &bob,
            &format!("/api/images/{}/plate-solve", image.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn plate_solve_without_solver_db_is_503_with_clear_error() {
        let (state, _tmp, alice, _bob, image) = seeded().await;
        let router = crate::daemon::router(state);
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/plate-solve", image.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(json(&body)["error"]
            .as_str()
            .unwrap()
            .contains("solver database"));
    }

    #[tokio::test]
    async fn non_fits_plate_solve_is_422() {
        let (state, _tmp, alice, _bob, _image) = seeded().await;
        let plain = create_image_core(
            &state.db,
            "alice",
            CreateImageInput {
                collection_id: None,
                filename: "note.jpg".to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: Some("image/jpeg".to_string()),
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: None,
                thumbnail: None,
            },
        )
        .unwrap();
        let router = crate::daemon::router(state);
        let (status, _, _) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/plate-solve", plain.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn concurrent_plate_solve_from_same_user_is_429() {
        let (state, _tmp, alice, _bob, image) = seeded().await;
        let permit = state.processing.try_acquire("alice").unwrap();
        let router = crate::daemon::router(state.clone());
        let (status, _, _) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{}/plate-solve", image.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        drop(permit);
    }

    #[tokio::test]
    async fn solvable_flag_and_capabilities_follow_server_db_config() {
        let (state, tmp, alice, _bob, image) = seeded().await;

        // No solver database → processable but not solvable; tetra3 unavailable
        let router = crate::daemon::router(state.clone());
        let (status, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{}", image.id),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let v = json(&body);
        assert_eq!(v["processable"], true);
        assert_eq!(v["solvable"], false);
        let (_, _, caps) = request(&router, "GET", &alice, "/api/solvers", None).await;
        assert_eq!(json(&caps)["tetra3"]["available"], false);

        // Same backend with a database file present → solvable flips on
        let db_file = tmp.path().join("tetra3.bin");
        std::fs::write(&db_file, b"stub").unwrap();
        let with_db = Arc::new(DaemonState {
            db: state.db.clone(),
            hoardfs: state.hoardfs.clone(),
            oidc: None,
            limits: Default::default(),
            session_key: [7u8; 32],
            processing: Default::default(),
            tetra3_db: Some(db_file),
            tetra3_cache: Default::default(),
            uploads_dir: state.uploads_dir.clone(),
            handles: Default::default(),
            signer: None,
            mailer: Arc::new(crate::mail::LogMailer::default()),
            magic: Default::default(),
            refine: Default::default(),
            versions: Default::default(),
        });
        let router = crate::daemon::router(with_db);
        let (_, _, body) = request(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{}", image.id),
            None,
        )
        .await;
        assert_eq!(json(&body)["solvable"], true);
        let (_, _, caps) = request(&router, "GET", &alice, "/api/solvers", None).await;
        assert_eq!(json(&caps)["tetra3"]["available"], true);
    }
}

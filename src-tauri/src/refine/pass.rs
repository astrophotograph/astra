//! One image through the refined pass, and the two things done with its
//! result afterwards: showing it and going back to the fast picture.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::time::{Duration, Instant};

use diesel::prelude::*;
use hoardfs_core::Quality;
use processinator::{StretchAlgorithm, StretchOptions};
use serde_json::{json, Map, Value};

use super::client::{Client, Error, Seen};
use super::plan::{self, Header, Plan, Recipe};
use super::{
    Config, Denoise, Gradient, Job, Progress, Refine, Tweak, ENGINE, LOOK_KEY, METADATA_KEY, STEPS,
};
use crate::commands::hoardfs::resolve_hfs_path;
use crate::commands::images::get_image_core;
use crate::crop::CropRect;
use crate::daemon::process::ProcessingPermit;
use crate::daemon::DaemonState;
use crate::db::models::Image;
use crate::db::tenancy;

/// The upload rendition's stretch (`fits_variant`), so the refined picture
/// is as bright as the one it replaces.
const STRETCH: StretchAlgorithm = StretchAlgorithm::Mtf {
    bg_percent: 0.15,
    sigma: 3.0,
    linked: true,
};
/// JPEG quality of the master: it is drawn from again, so it is kept good.
const MASTER_QUALITY: u8 = 95;

/// How long the pass waits for the owner's processing slot (their own
/// Process run, or a composite being drawn) before giving up.
const SLOT_WAIT: Duration = Duration::from_secs(15 * 60);
const SLOT_POLL: Duration = Duration::from_millis(250);

/// What the steps of the chain are called in the record.
const CHAIN: [&str; 4] = [
    "suite:calibrate",
    "suite:sharpen",
    "astra:stretch",
    "suite:denoise",
];

/// Says where one image's pass is ([`Refine::progress`]) and, when
/// dropped, that it is over.
struct Tracker {
    refine: Refine,
    image_id: String,
}

impl Tracker {
    fn new(state: &DaemonState, image_id: &str) -> Self {
        Self {
            refine: state.refine.clone(),
            image_id: image_id.to_string(),
        }
    }

    fn set(&self, step: &'static str, percent: Option<u8>, waiting: bool) {
        self.refine.set_progress(
            &self.image_id,
            Some(Progress {
                step,
                percent,
                waiting,
                steps: STEPS,
            }),
        );
    }

    /// The step in hand, from its start.
    fn at(&self, step: &'static str) {
        self.set(step, None, false);
    }

    /// What a job of the service's says of itself. `step` is the step the
    /// job begins with; a job of several names the one it has reached.
    fn job(&self, step: &'static str, seen: Seen<'_>) {
        match seen {
            Seen::Busy => self.set(step, None, true),
            Seen::Running { stage, percent } => {
                let named = stage
                    .and_then(|s| s.split_whitespace().last())
                    .and_then(|name| STEPS.iter().find(|s| **s == name));
                self.set(named.copied().unwrap_or(step), percent, false);
            }
        }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.refine.set_progress(&self.image_id, None);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The refined picture is the image's Preview and Thumbnail now.
    Shown,
    /// The master is stored; the picture someone chose stays shown.
    Stored,
    /// Not an image this pass is for; nothing was sent anywhere.
    Skipped(String),
    Failed(String),
}

/// What the record of a new stretch carries over from the pass whose
/// linear data it stretched: how that data was made.
const CARRIED: [&str; 6] = [
    "recipe",
    "osc_camera",
    "lp_filter",
    "gradient",
    "gradient_asked",
    "gradient_removal",
];

/// The record of a pass that reached the end of the chain.
struct Report {
    /// How the picture was made, as the record says it: everything but
    /// the state, the time it took and the picture's size.
    made: Map<String, Value>,
    /// The original's blob the chain read.
    source_blob: Option<String>,
    /// The linear data the picture was stretched from, to be kept with
    /// its version.
    linear: Option<crate::versions::Linear>,
    /// The version the picture was tweaked from.
    parent: Option<String>,
}

fn made(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Change an image's metadata in one step: the row is read and written on
/// one connection, since other routes write metadata too. `bump` moves
/// `updated_at`, which versions the picture's URLs; leave it alone for a
/// change the picture does not show.
fn update_metadata(
    state: &DaemonState,
    image_id: &str,
    bump: bool,
    change: impl FnOnce(&mut Map<String, Value>),
) -> Result<Image, String> {
    use crate::db::schema::images;
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    let image = images::table
        .find(image_id)
        .first::<Image>(&mut conn)
        .map_err(|e| e.to_string())?;
    let mut root = image
        .metadata
        .as_deref()
        .and_then(|m| serde_json::from_str::<Value>(m).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    change(root.as_object_mut().expect("an object"));
    let metadata = Some(root.to_string());
    if bump {
        diesel::update(images::table.find(image_id))
            .set((
                images::metadata.eq(&metadata),
                images::updated_at.eq(chrono::Utc::now().naive_utc()),
            ))
            .execute(&mut conn)
    } else {
        diesel::update(images::table.find(image_id))
            .set(images::metadata.eq(&metadata))
            .execute(&mut conn)
    }
    .map_err(|e| e.to_string())?;
    images::table
        .find(image_id)
        .first::<Image>(&mut conn)
        .map_err(|e| e.to_string())
}

fn metadata_of(image: &Image) -> Value {
    image
        .metadata
        .as_deref()
        .and_then(|m| serde_json::from_str::<Value>(m).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Write the pass's state on the image, keeping what the record already
/// says about an earlier finished pass out of the way: a new state is a
/// new record.
async fn mark(state: &Arc<DaemonState>, image_id: &str, record: Value) {
    let (state, image_id) = (state.clone(), image_id.to_string());
    let done = tokio::task::spawn_blocking(move || {
        update_metadata(&state, &image_id, false, |root| {
            root.insert(METADATA_KEY.to_string(), record);
        })
        .map(|_| ())
    })
    .await;
    if let Ok(Err(e)) = done {
        log::warn!("refine: could not record the state of a pass: {e}");
    }
}

/// The image is waiting for its turn.
pub async fn mark_queued(state: &Arc<DaemonState>, image_id: &str, job: &Job) {
    mark(state, image_id, asked_record("queued", "queued_at", job)).await;
}

/// The record of a pass that has not ended: what it was asked to do, so
/// one cut short by a restart is queued again as it was ([`Job::asked`]).
fn asked_record(state: &str, since: &str, job: &Job) -> Value {
    let mut record = made(json!({
        "state": state,
        "gradient_asked": job.gradient.as_str(),
        "by_hand": job.by_hand,
    }));
    if let Some(shoulder) = job.shoulder {
        record.insert("shoulder_asked".to_string(), json!(shoulder));
    }
    record.insert(since.to_string(), json!(now()));
    if let Some(tweak) = &job.tweak {
        record.insert("tweak".to_string(), json!(tweak));
    }
    Value::Object(record)
}

async fn wait_for_slot(state: &DaemonState, user_id: &str) -> Option<ProcessingPermit> {
    let deadline = tokio::time::Instant::now() + SLOT_WAIT;
    loop {
        if let Some(permit) = state.processing.try_acquire(user_id) {
            return Some(permit);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(SLOT_POLL).await;
    }
}

/// Run a blocking piece of the pass, turning a panic (the FITS reader
/// panics on a header it cannot make sense of) into an error.
async fn blocking<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, Error> {
    match tokio::task::spawn_blocking(move || catch_unwind(AssertUnwindSafe(work))).await {
        Ok(Ok(Ok(value))) => Ok(value),
        Ok(Ok(Err(e))) => Err(Error::Failed(format!("{what}: {e}"))),
        Ok(Err(_)) | Err(_) => Err(Error::Failed(format!("{what} panicked"))),
    }
}

/// A FITS file's bytes as a processinator image. The reader works from a
/// path, so the bytes pass through a temporary file.
pub(super) fn read_fits_bytes(bytes: &[u8]) -> Result<processinator::Image, String> {
    let tmp = std::env::temp_dir().join(format!("astra_refine_{}.fits", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("temp write: {e}"))?;
    let result = processinator::read_fits(&tmp);
    let _ = std::fs::remove_file(&tmp);
    result.map_err(|e| format!("FITS decode: {e}"))
}

pub(super) fn write_fits_bytes(image: &processinator::Image) -> Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("astra_refine_{}.fits", uuid::Uuid::new_v4()));
    let written = processinator::write_fits(image, &tmp).map_err(|e| format!("FITS encode: {e}"));
    let bytes = written.and_then(|_| std::fs::read(&tmp).map_err(|e| format!("temp read: {e}")));
    let _ = std::fs::remove_file(&tmp);
    bytes
}

/// Astra's stretch of the calibrated linear file, as float FITS for the
/// denoise that follows.
///
/// All channels are normalised with **one** range. The upload path gives
/// each channel its own, which is part of how it takes a sky cast off an
/// uncalibrated stack; here it would rescale the channels against each
/// other and undo the calibration (measured: a neutral sky came back
/// 46/36/50).
///
/// `shoulder` is highlight protection: the output level above which the
/// stretch rolls off in place of running to white (`None`: it does not).
/// There is no contrast step after this stretch to undo it.
pub(super) fn stretch_calibrated(linear: &[u8], shoulder: Option<f64>) -> Result<Vec<u8>, String> {
    let mut image = read_fits_bytes(linear)?;
    // Dark stacking edges stay out of the statistics, as in `stretch`
    let bounds = processinator::detect_edges(&image, &processinator::AutocropParams::default());
    processinator::stretch::normalize(&mut image, bounds, true);
    let stretched = processinator::stretch(
        image,
        &StretchOptions {
            algorithm: STRETCH,
            autocrop: false,
            pre_normalized: true,
            shoulder,
        },
    );
    write_fits_bytes(&stretched)
}

/// `picture` cut to `crop`.
fn cut(picture: &image::RgbImage, crop: Option<CropRect>) -> Result<image::RgbImage, String> {
    let Some(crop) = crop else {
        return Ok(picture.clone());
    };
    let frame = (picture.width(), picture.height());
    crop.check(frame).map_err(|problem| {
        format!("the stored crop does not fit the refined picture: {problem}")
    })?;
    if crop.is_whole(frame) {
        return Ok(picture.clone());
    }
    Ok(image::imageops::crop_imm(picture, crop.x, crop.y, crop.w, crop.h).to_image())
}

/// The preview and thumbnail of `picture` cut to `crop`, as JPEG bytes.
fn renditions(
    picture: &image::RgbImage,
    crop: Option<CropRect>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let picture = cut(picture, crop)?;
    let draw = |quality: Quality| {
        let (edge, jpeg) = crate::fits_variant::sizes(&quality).expect("a size for it");
        crate::fits_variant::encode(&picture, edge, jpeg)
            .map(|out| out.data)
            .map_err(|e| e.to_string())
    };
    Ok((draw(Quality::Preview)?, draw(Quality::Thumbnail)?))
}

fn lock(state: &DaemonState) -> Result<std::sync::MutexGuard<'_, hoardfs_volume::HoardFs>, String> {
    state
        .hoardfs
        .lock()
        .map_err(|_| "HoardFS lock poisoned".to_string())
}

/// An image's refined master cut to a crop, at every size a version of
/// it keeps (`crate::versions`).
pub struct Drawn {
    pub preview: Vec<u8>,
    pub thumbnail: Vec<u8>,
    /// The cut picture at full size, as JPEG.
    pub full: Vec<u8>,
    pub size: (u32, u32),
    /// The whole-frame master it was cut from, as stored.
    pub master: Vec<u8>,
}

/// The preview and thumbnail of an image's refined master, cut to `crop`.
/// Blocking. For the crop route, which stores them with the crop.
pub fn draw_master(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image: &Image,
    crop: Option<CropRect>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    draw_master_whole(state, rt, user_id, image, crop, false).map(|d| (d.preview, d.thumbnail))
}

/// [`draw_master`] with the full-size picture too when `full` (it is one
/// more JPEG of the whole picture, so only when a version will keep it).
pub fn draw_master_whole(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image: &Image,
    crop: Option<CropRect>,
    full: bool,
) -> Result<Drawn, String> {
    let path = resolve_hfs_path(image).ok_or("the image has no file")?;
    let volume = tenancy::volume_name(user_id);
    let (bytes, found, _) = rt
        .block_on(lock(state)?.get_file_quality(&volume, &path, super::quality()))
        .map_err(|e| format!("refined master of {path}: {e}"))?;
    if found != super::quality() {
        return Err(format!("{path} has no refined master"));
    }
    let picture = image::load_from_memory(&bytes)
        .map_err(|e| format!("refined master of {path}: {e}"))?
        .to_rgb8();
    let (preview, thumbnail) = renditions(&picture, crop)?;
    let shown = cut(&picture, crop)?;
    Ok(Drawn {
        preview,
        thumbnail,
        size: (shown.width(), shown.height()),
        full: match (full, crop) {
            (false, _) => Vec::new(),
            // The whole frame is the master itself
            (true, None) => bytes.clone(),
            (true, Some(_)) => crate::versions::full_jpeg(&shown)?.0,
        },
        master: bytes,
    })
}

fn store_shown(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image: &Image,
    preview: &[u8],
    thumbnail: &[u8],
) -> Result<(), String> {
    let path = resolve_hfs_path(image).ok_or("the image has no file")?;
    let volume = tenancy::volume_name(user_id);
    let hfs = lock(state)?;
    for (quality, bytes) in [(Quality::Preview, preview), (Quality::Thumbnail, thumbnail)] {
        rt.block_on(hfs.add_variant(&volume, &path, quality.clone(), bytes, "image/jpeg"))
            .map_err(|e| format!("store {quality:?} variant: {e}"))?;
    }
    Ok(())
}

/// The shown picture's bytes changed: the signed records and the cached
/// digests follow. Best effort, as everywhere this is called.
pub(crate) fn pictures_changed(state: &DaemonState, image: &Image) {
    if let Some(blob_id) = image.blob_id.as_deref() {
        if let Err(e) = crate::share::records::on_variant_written(
            &state.db,
            &state.hoardfs,
            state.signer.as_deref(),
            blob_id,
            &crate::share::records::PUBLIC_RENDITIONS,
        ) {
            log::warn!(
                "refine {}: digest invalidation after variant rewrite failed: {e}",
                image.id
            );
        }
    }
}

fn shown_record(crop: Option<CropRect>) -> Value {
    json!({ "processed_at": now(), "engine": ENGINE, "crop": crop })
}

/// Make the refined master the image's picture. Blocking; the caller
/// holds the owner's processing slot.
pub fn show(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image: &Image,
) -> Result<Image, String> {
    let crop = CropRect::of(image);
    let (preview, thumbnail) = draw_master(state, rt, user_id, image, crop)?;
    store_shown(state, rt, user_id, image, &preview, &thumbnail)?;
    let updated = update_metadata(state, &image.id, true, |root| {
        root.insert("processing".to_string(), shown_record(crop));
        root.remove(LOOK_KEY);
    })?;
    pictures_changed(state, &updated);
    Ok(updated)
}

/// The owner asked for a pass by hand: they want to see what it makes, so
/// an earlier choice of the fast picture no longer holds.
pub async fn forget_chosen_look(state: &Arc<DaemonState>, image_id: &str) {
    let (state, image_id) = (state.clone(), image_id.to_string());
    let done = tokio::task::spawn_blocking(move || {
        update_metadata(&state, &image_id, false, |root| {
            root.remove(LOOK_KEY);
        })
        .map(|_| ())
    })
    .await;
    if let Ok(Err(e)) = done {
        log::warn!("refine: could not clear the chosen look: {e}");
    }
}

/// Go back to the picture an upload gets. The master stays. Blocking; the
/// caller holds the owner's processing slot.
pub fn show_fast(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image: &Image,
) -> Result<Image, String> {
    let path = resolve_hfs_path(image).ok_or("the image has no file")?;
    let volume = tenancy::volume_name(user_id);
    let source = rt
        .block_on(lock(state)?.get_file(&volume, &path))
        .map_err(|e| format!("FITS fetch {path}: {e}"))?;
    if !source.starts_with(b"SIMPLE") {
        return Err("the original FITS is not reachable from this server".to_string());
    }
    let (preview, thumbnail) = crate::fits_variant::render_default(&source, CropRect::of(image))?;
    store_shown(state, rt, user_id, image, &preview.data, &thumbnail.data)?;
    // Remembered: a later pass nobody asked for by hand leaves it showing
    let updated = update_metadata(state, &image.id, true, |root| {
        root.remove("processing");
        root.insert(LOOK_KEY.to_string(), json!("fast"));
    })?;
    pictures_changed(state, &updated);
    Ok(updated)
}

/// The chain on the service: the stack in, the denoised picture out.
/// Files are named by the caller under `dir`; the caller removes them.
#[allow(clippy::too_many_arguments)] // one caller; a struct would only rename them
async fn chain(
    state: &Arc<DaemonState>,
    client: &Client,
    user_id: &str,
    dir: &str,
    plan: &Plan,
    source: Vec<u8>,
    asked: Gradient,
    shoulder: Option<f64>,
    tracker: &Tracker,
) -> Result<(image::RgbImage, Gradient, Vec<String>, Option<Vec<u8>>), Error> {
    let name = |file: &str| format!("{dir}/{file}");
    tracker.at("send");
    client.put_file(&name("in.fit"), source).await?;

    // Gradient removal fails on a nebula that fills the frame: when the
    // linear half fails or its result looks wrong, once more without it
    let mut gradient = asked;
    loop {
        let mut arguments = json!({
            "recipe": plan.recipe.as_str(),
            "input": name("in.fit"),
            "output": name("lin.fit"),
            "gradient": gradient.as_str(),
            "stretch": false,
            "denoise": false,
            "overwrite": true,
        });
        if let Some(camera) = &plan.osc_camera {
            arguments["osc_camera"] = json!(camera);
        }
        if let Some(filter) = &plan.lp_filter {
            arguments["lp_filter"] = json!(filter);
        }
        tracker.at("calibrate");
        let seen = |seen: Seen<'_>| tracker.job("calibrate", seen);
        match client.run_job("start_process", arguments, &seen).await {
            Ok(done) if done.warnings.is_empty() => break,
            Ok(done) if gradient == Gradient::Off => {
                return Err(Error::Failed(format!(
                    "the calibrated image looked wrong: {}",
                    done.warnings.join("; ")
                )))
            }
            Err(Error::Failed(e)) if gradient == Gradient::Off => return Err(Error::Failed(e)),
            Ok(_) | Err(Error::Failed(_)) => gradient = Gradient::Off,
            Err(e) => return Err(e),
        }
    }
    let linear = client.get_file(&name("lin.fit")).await?;

    // Astra's own step is seconds of every core: it takes the owner's
    // processing slot like any other run of theirs
    tracker.at("stretch");
    let Some(permit) = wait_for_slot(state, user_id).await else {
        return Err(Error::Failed(
            "the owner's processing slot stayed busy".to_string(),
        ));
    };
    // The linear file is kept with the version the pass makes, so the
    // owner can stretch it again without this half of the chain. Losing
    // that is no reason to lose the pass
    let keep_linear = state.versions.for_user(user_id);
    let (stretched, packed) = blocking("stretch", move || {
        let stretched = stretch_calibrated(&linear, shoulder)?;
        let packed = match keep_linear {
            true => crate::versions::linear::pack(&linear)
                .map_err(|e| log::warn!("refine: the linear file is not kept: {e}"))
                .ok(),
            false => None,
        };
        Ok((stretched, packed))
    })
    .await?;
    drop(permit);
    let (picture, warnings) = denoise(client, dir, stretched, tracker).await?;
    Ok((picture, gradient, warnings, packed))
}

/// The second half of the Suite's part: a stretched float FITS through
/// its denoise, back as a picture. Leaves `st.fit` and `out.fit` in `dir`
/// on the service for the caller to remove.
async fn denoise(
    client: &Client,
    dir: &str,
    stretched: Vec<u8>,
    tracker: &Tracker,
) -> Result<(image::RgbImage, Vec<String>), Error> {
    let name = |file: &str| format!("{dir}/{file}");
    tracker.at("denoise");
    client.put_file(&name("st.fit"), stretched).await?;

    let seen = |seen: Seen<'_>| tracker.job("denoise", seen);
    let denoised = client
        .run_job(
            "start_cosmic_clarity",
            json!({
                "operation": "denoise",
                "input": name("st.fit"),
                "output": name("out.fit"),
                "overwrite": true,
            }),
            &seen,
        )
        .await?;
    let out = client.get_file(&name("out.fit")).await?;
    let picture = blocking("decode of the denoised picture", move || {
        Ok(processinator::to_dynamic_image(&read_fits_bytes(&out)?).to_rgb8())
    })
    .await?;
    Ok((picture, denoised.warnings))
}

async fn forget(client: &Client, dir: &str, files: &[&str]) {
    for file in files {
        if let Err(e) = client.delete_file(&format!("{dir}/{file}")).await {
            log::debug!("refine: {dir}/{file} left on the service: {e}");
        }
    }
}

/// A new stretch of a refined version ([`Tweak`]): its recipe over the
/// linear data the version's pass kept, then the noise reduction asked
/// for. Nothing of the linear half runs, and with Astra's denoise or
/// none the service is not asked at all.
async fn tweaked(
    state: &Arc<DaemonState>,
    config: &Config,
    user_id: &str,
    image: &Image,
    tweak: &Tweak,
    tracker: &Tracker,
) -> Result<(image::RgbImage, Report), Error> {
    tracker.at("stretch");
    let Some(permit) = wait_for_slot(state, user_id).await else {
        return Err(Error::Failed(
            "the owner's processing slot stayed busy".to_string(),
        ));
    };
    let (stretched, parent) = {
        let (state, rt) = (state.clone(), tokio::runtime::Handle::current());
        let (image, tweak) = (image.clone(), tweak.clone());
        blocking("the new stretch", move || {
            let _permit = permit;
            use crate::versions::{self, Problem};
            let parent = versions::get(&state, &image.id, &tweak.parent)
                .map_err(|_| "the version to stretch again is gone".to_string())?;
            let linear =
                versions::linear_fits(&state, &rt, &image, &parent).map_err(|e| match e {
                    Problem::NotFound => "the version has no linear data kept".to_string(),
                    Problem::Stale => "the version was made from another original".to_string(),
                    other => other.to_string(),
                })?;
            let data = read_fits_bytes(&linear)?;
            drop(linear);
            let stretched = processinator::run_recipe(data, &tweak.recipe_to_run())
                .map_err(|e| format!("recipe: {e}"))?;
            Ok((stretched, parent))
        })
        .await?
    };

    let (picture, warnings) = match tweak.denoise {
        Denoise::Suite => {
            let fits = blocking("encode for the denoise", move || {
                write_fits_bytes(&stretched)
            })
            .await?;
            // Named by a random id: nothing of the user or the file leaves here
            let dir = format!("astra/{}", uuid::Uuid::new_v4().simple());
            let result = denoise(&config.client, &dir, fits, tracker).await;
            forget(&config.client, &dir, &["st.fit", "out.fit"]).await;
            result?
        }
        Denoise::Astra | Denoise::None => {
            let picture = blocking("draw", move || {
                Ok(processinator::to_dynamic_image(&stretched).to_rgb8())
            })
            .await?;
            (picture, Vec::new())
        }
    };

    // How the linear data was made is the parent's to say; how it was
    // stretched is this run's
    let before = parent
        .recipe
        .as_deref()
        .and_then(|r| serde_json::from_str::<Value>(r).ok())
        .unwrap_or_default();
    let mut record = Map::new();
    for key in CARRIED {
        if let Some(value) = before.get(key) {
            record.insert(key.to_string(), value.clone());
        }
    }
    let mut chain = vec!["astra:recipe"];
    if tweak.denoise == Denoise::Suite {
        chain.push("suite:denoise");
    }
    record.insert("chain".to_string(), json!(chain));
    record.insert("warnings".to_string(), json!(warnings));
    record.insert(
        "tweak".to_string(),
        json!({
            "parent": parent.id,
            "parent_seq": parent.seq,
            "recipe": tweak.recipe_to_run(),
            "denoise": tweak.denoise,
        }),
    );
    Ok((
        picture,
        Report {
            made: record,
            source_blob: image.blob_id.clone(),
            linear: parent
                .linear_key
                .clone()
                .map(crate::versions::Linear::Shared),
            parent: Some(parent.id),
        },
    ))
}

/// Everything between "it is this image's turn" and "the picture is in
/// hand": read the original, decide the plan, run the chain, clean up.
async fn refine(
    state: &Arc<DaemonState>,
    config: &Config,
    user_id: &str,
    image: &Image,
    asked: Gradient,
    shoulder: Option<f64>,
    tracker: &Tracker,
) -> Result<(image::RgbImage, Report), Error> {
    let path = resolve_hfs_path(image).ok_or_else(|| Error::Failed("no file".to_string()))?;
    let volume = tenancy::volume_name(user_id);
    let source = {
        let (state, rt) = (state.clone(), tokio::runtime::Handle::current());
        blocking("read of the original", move || {
            rt.block_on(lock(&state)?.get_file(&volume, &path))
                .map_err(|e| format!("FITS fetch {path}: {e}"))
        })
        .await?
    };
    // Every FITS file begins with a "SIMPLE" card; anything else is a
    // cached preview standing in for an original that is not here
    if !source.starts_with(b"SIMPLE") {
        return Err(Error::Failed(
            "the original FITS is not reachable from this server".to_string(),
        ));
    }
    let header = Header::of(&source);
    let mut plan = plan::plan(&header, &[], &config.filters);
    if plan.recipe == Recipe::OscQuick && header.instrume.is_some() {
        // Not a camera this code knows by itself: ask the service's list
        let cameras = config.client.osc_cameras().await?;
        plan = plan::plan(&header, &cameras, &config.filters);
    }

    // Named by a random id: nothing of the user or the file leaves here
    let dir = format!("astra/{}", uuid::Uuid::new_v4().simple());
    let result = chain(
        state,
        &config.client,
        user_id,
        &dir,
        &plan,
        source,
        asked,
        shoulder,
        tracker,
    )
    .await;
    forget(
        &config.client,
        &dir,
        &["in.fit", "lin.fit", "st.fit", "out.fit"],
    )
    .await;
    let (picture, gradient, warnings, linear) = result?;
    let mut made = made(json!({
        "chain": CHAIN,
        "recipe": plan.recipe.as_str(),
        "osc_camera": plan.osc_camera,
        "lp_filter": plan.lp_filter,
        // What the linear half ran with in the end (`off` when it
        // went wrong with what was asked)
        "gradient": gradient.as_str(),
        "gradient_asked": asked.as_str(),
        "gradient_removal": gradient != Gradient::Off,
        "warnings": warnings,
    }));
    if let Some(shoulder) = shoulder {
        // The stretch protected highlights from this level up
        made.insert("shoulder".to_string(), json!(shoulder));
    }
    Ok((
        picture,
        Report {
            made,
            source_blob: image.blob_id.clone(),
            linear: linear.map(crate::versions::Linear::Kept),
            parent: None,
        },
    ))
}

/// Store the master and, when nobody chose another look meanwhile, show
/// it. Blocking.
fn keep(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image_id: &str,
    picture: &image::RgbImage,
    report: Report,
    seconds: f64,
) -> Result<Outcome, String> {
    // The row as it is now: the chain took a minute or more
    let image = get_image_core(&state.db, user_id, image_id)?.ok_or("the image is gone")?;
    if image.blob_id != report.source_blob {
        return Ok(Outcome::Skipped(
            "the original changed while it was refined".to_string(),
        ));
    }
    let path = resolve_hfs_path(&image).ok_or("the image has no file")?;
    let volume = tenancy::volume_name(user_id);
    // Where versions are kept: what the image has now is kept first, the
    // master about to be replaced included
    let image = crate::versions::before_run(state, rt, &image);
    let versions = state.versions.for_user(user_id);

    let mut master = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut master, MASTER_QUALITY)
        .encode(
            picture.as_raw(),
            picture.width(),
            picture.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("JPEG encode: {e}"))?;
    rt.block_on(lock(state)?.add_variant(
        &volume,
        &path,
        super::quality(),
        master.get_ref(),
        "image/jpeg",
    ))
    .map_err(|e| format!("store the refined master: {e}"))?;

    // A picture someone processed here or attached is theirs, and so is
    // the fast picture when they chose it over a refined one
    let chose_fast = metadata_of(&image)
        .get(LOOK_KEY)
        .and_then(|l| l.as_str().map(|l| l == "fast"))
        .unwrap_or(false);
    let untouched = (crate::daemon::rendition::processing_info(&image).is_none() && !chose_fast)
        || super::is_shown(&image);
    // Where versions are kept, the newest picture is the image's: a pass
    // the owner asked for takes it, also from one they made in Process
    // (it is on the list to go back to). A pass nobody asked for still
    // leaves a picture the owner made, and no pass takes it from a
    // version the owner made the default by hand since
    let untouched = match versions {
        true => !image.default_pinned && (untouched || super::asked_by_hand(&image)),
        false => untouched,
    };
    let crop = CropRect::of(&image);
    let drawn = match untouched || versions {
        true => Some(renditions(picture, crop)?),
        false => None,
    };
    if let (true, Some((preview, thumbnail))) = (untouched, &drawn) {
        store_shown(state, rt, user_id, &image, preview, thumbnail)?;
    }
    let mut record = made(json!({
        "state": "done",
        "finished_at": now(),
        "seconds": (seconds * 10.0).round() / 10.0,
        "source_blob": report.source_blob,
        "width": picture.width(),
        "height": picture.height(),
    }));
    record.extend(report.made);
    let record = Value::Object(record);
    let shown_as = shown_record(crop);
    let (record_kept, shown_kept) = (record.clone(), shown_as.clone());
    let updated = update_metadata(state, image_id, untouched, |root| {
        root.insert(METADATA_KEY.to_string(), record);
        if untouched {
            root.insert("processing".to_string(), shown_as);
        }
    })?;
    // The pass as a version of the picture: the default when it is shown,
    // one more on the list when the owner's own picture stays
    if let (true, Some((preview, thumbnail))) = (versions, drawn) {
        use crate::versions::{Kind, NewVersion, Pictures};
        let shown = cut(picture, crop)?;
        let mut new = NewVersion::new(
            Kind::Refined,
            Pictures {
                size: (shown.width(), shown.height()),
                full: Some(match crop {
                    // The whole frame is the master itself
                    None => (master.get_ref().clone(), "image/jpeg".to_string()),
                    Some(_) => crate::versions::full_jpeg(&shown)?,
                }),
                preview,
                thumbnail,
            },
        );
        new.master = Some(master.into_inner());
        new.linear = report.linear;
        new.parent = report.parent;
        new.mirror = Some(json!({ "processing": shown_kept, "refined": record_kept }));
        new.crop = Some(crop);
        if let Err(e) = crate::versions::record(state, rt, &updated, new, untouched) {
            log::warn!("versions: {e}");
        }
    }
    if untouched {
        pictures_changed(state, &updated);
        Ok(Outcome::Shown)
    } else {
        Ok(Outcome::Stored)
    }
}

/// The pass for one image, start to end. Writes its state on the image as
/// it goes and never returns an error: the caller only logs.
pub async fn run(
    state: &Arc<DaemonState>,
    config: &Config,
    user_id: &str,
    image_id: &str,
) -> Outcome {
    let started = Instant::now();
    let image = {
        let (db, user, id) = (state.db.clone(), user_id.to_string(), image_id.to_string());
        match tokio::task::spawn_blocking(move || get_image_core(&db, &user, &id)).await {
            Ok(Ok(Some(image))) => image,
            Ok(Ok(None)) => return Outcome::Skipped("the image is gone".to_string()),
            Ok(Err(e)) => return Outcome::Failed(e),
            Err(e) => return Outcome::Failed(e.to_string()),
        }
    };
    if let Err(why) = super::eligible(&image) {
        mark(
            state,
            image_id,
            json!({ "state": "skipped", "reason": why, "finished_at": now() }),
        )
        .await;
        return Outcome::Skipped(why.to_string());
    }
    // What the queued record asked for; kept on the running one so a
    // pass cut short by a restart is queued again with it
    let job = Job::asked(&image);
    let tracker = Tracker::new(state, image_id);
    tracker.at(match job.tweak {
        Some(_) => "stretch",
        None => "send",
    });
    mark(state, image_id, asked_record("running", "started_at", &job)).await;

    // A service that does not answer is tried again a few times; a job
    // that fails is not (the chain has its own second try)
    let mut waits = config.retry_after.iter();
    let refined = loop {
        let attempt = match &job.tweak {
            Some(tweak) => tweaked(state, config, user_id, &image, tweak, &tracker).await,
            None => {
                refine(
                    state,
                    config,
                    user_id,
                    &image,
                    job.gradient,
                    job.shoulder,
                    &tracker,
                )
                .await
            }
        };
        match attempt {
            Err(Error::Unreachable(_) | Error::Busy) if waits.len() > 0 => {
                tracker.set(
                    match job.tweak {
                        Some(_) => "denoise",
                        None => "send",
                    },
                    None,
                    true,
                );
                tokio::time::sleep(*waits.next().expect("one more")).await;
            }
            other => break other,
        }
    };
    let failed = |reason: &str, error: String| json!({ "state": "failed", "reason": reason, "error": error, "finished_at": now() });
    let (picture, report) = match refined {
        Ok(done) => done,
        Err(e) => {
            let reason = match e {
                Error::Unreachable(_) | Error::Busy => "unavailable",
                Error::Failed(_) => "failed",
            };
            mark(state, image_id, failed(reason, e.to_string())).await;
            return Outcome::Failed(e.to_string());
        }
    };

    tracker.at("save");
    let Some(permit) = wait_for_slot(state, user_id).await else {
        let why = "the owner's processing slot stayed busy".to_string();
        mark(state, image_id, failed("failed", why.clone())).await;
        return Outcome::Failed(why);
    };
    let kept = {
        let (state, rt) = (state.clone(), tokio::runtime::Handle::current());
        let (user, id) = (user_id.to_string(), image_id.to_string());
        let seconds = started.elapsed().as_secs_f64();
        blocking("store", move || {
            let _permit = permit;
            keep(&state, &rt, &user, &id, &picture, report, seconds)
        })
        .await
    };
    match kept {
        Ok(Outcome::Skipped(why)) => {
            mark(
                state,
                image_id,
                json!({ "state": "skipped", "reason": why, "finished_at": now() }),
            )
            .await;
            Outcome::Skipped(why)
        }
        Ok(outcome) => outcome,
        Err(e) => {
            mark(state, image_id, failed("failed", e.to_string())).await;
            Outcome::Failed(e.to_string())
        }
    }
}

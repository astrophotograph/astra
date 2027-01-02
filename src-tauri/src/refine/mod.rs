//! The refined picture: a second, slower pass over an uploaded stack that
//! borrows Seti Astro Suite Pro's algorithms for what Astra's own
//! pipeline does less well (colour calibration against a star catalogue,
//! AI sharpening and denoising) and keeps Astra's stretch.
//!
//! The Suite runs elsewhere, on a machine with a GPU, behind a small HTTP
//! service ([`client`]). The pass ([`pass`]) is:
//!
//! 1. Suite, on the linear data: gradient removal (a tilted plane only:
//!    its full model takes faint nebulosity with the sky), colour
//!    calibration, neutral sky, sharpen. Which recipe and which curves
//!    comes from the stack's header ([`plan`]).
//! 2. Astra: its stretch, with one range for all channels so the
//!    calibration survives it.
//! 3. Suite: denoise of the stretched picture.
//!
//! What it leaves behind:
//!
//! - the **master**, the whole frame at full size, as the
//!   `custom:refined` variant of the image's file. Like an attached
//!   rendition's `Full` variant it is durable: nothing else writes it.
//! - `metadata.refined`: the state of the pass and what it ran.
//! - the image's Preview and Thumbnail, drawn from the master, **if nobody
//!   has chosen another look meanwhile** (`metadata.processing` absent, or
//!   already `engine: "refined"`). A picture someone processed or attached
//!   is theirs; the master is stored beside it and can be chosen later
//!   (`POST /api/images/{id}/look`).
//!
//! Like the automatic composites it runs off the upload path and is
//! careful in the same way: [`on_image_stored`] returns at once, the work
//! happens in a task of its own, and nothing here can fail an upload. One
//! image is refined at a time on the whole server, because the service
//! runs one job at a time.
//!
//! Off unless `ASTRA_REFINE_URL` is set.

pub mod client;
pub mod pass;
pub mod plan;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hoardfs_core::Quality;
use tokio::runtime::Handle;

use crate::daemon::DaemonState;
use crate::db::models::Image;

/// `metadata.processing.engine` while the refined picture is the shown one.
pub const ENGINE: &str = "refined";
/// The metadata key of the pass's record.
pub const METADATA_KEY: &str = "refined";

/// The service's address, e.g. `https://saspro.bcc.sh`. Unset: off.
pub const URL_ENV: &str = "ASTRA_REFINE_URL";
/// Where its bearer token is (`file:<path>`, `env:<VAR>`, `ho:<name>`).
pub const TOKEN_SOURCE_ENV: &str = "ASTRA_REFINE_TOKEN_SOURCE";
/// User ids the pass runs for, comma separated. Unset: everyone.
pub const USERS_ENV: &str = "ASTRA_REFINE_USERS";
/// The owner's filter names and the Suite's curve for each, as
/// `name=curve,name=curve`: e.g. `220=NB_OIII_3NM+HA_3NM`.
pub const FILTERS_ENV: &str = "ASTRA_REFINE_FILTERS";

/// Where the owner's choice of the fast picture is kept on the image
/// (`metadata.refined_look: "fast"`): a pass that was not asked for by
/// hand stores its master and leaves that picture showing.
pub const LOOK_KEY: &str = "refined_look";

/// How much the Suite's gradient removal takes out, by the service's
/// names. No one setting suits every stack, so the owner can ask for a
/// pass with any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Gradient {
    /// The Suite's own model, a degree-2 polynomial and a local surface:
    /// the flattest sky, corner fall-off included, and it takes faint
    /// extended nebulosity with it (18 to 29 percent of the faint signal
    /// left on three test stacks).
    Full,
    /// A tilted plane: takes out a light-pollution slope and nothing
    /// finer (34 to 56 percent left). Corner fall-off stays.
    #[default]
    Plane,
    /// None (58 to 81 percent left, and every gradient).
    Off,
}

impl Gradient {
    pub fn as_str(self) -> &'static str {
        match self {
            Gradient::Full => "full",
            Gradient::Plane => "plane",
            Gradient::Off => "off",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Gradient::Full, Gradient::Plane, Gradient::Off]
            .into_iter()
            .find(|g| g.as_str() == name)
    }

    /// What a queued or running pass on this image was asked to use.
    pub fn asked(image: &Image) -> Self {
        info(image)
            .and_then(|r| {
                r.get("gradient_asked")
                    .and_then(|g| g.as_str().and_then(Self::parse))
            })
            .unwrap_or_default()
    }
}

/// Whether the queued or running pass on this image was asked for by its
/// owner (the Refine button), as against made on upload. One asked for
/// takes the image's picture where versions are kept (`crate::versions`);
/// one that was not leaves a picture the owner made.
pub fn asked_by_hand(image: &Image) -> bool {
    info(image)
        .and_then(|r| r.get("by_hand").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// The highlight protection the queued or running pass on this image was
/// asked to stretch with ([`Job::shoulder`]). A level no stretch takes is
/// none.
pub fn asked_shoulder(image: &Image) -> Option<f64> {
    info(image)
        .and_then(|r| r.get("shoulder_asked").and_then(|s| s.as_f64()))
        .filter(|s| (0.5..=0.99).contains(s))
}

/// The noise reduction a new stretch of a refined version's linear data
/// ends with ([`Tweak`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Denoise {
    /// The Suite's, on the GPU machine: what the pass itself ends with.
    Suite,
    /// Astra's own wavelet denoise, as a step of the recipe; no GPU.
    Astra,
    None,
}

impl Denoise {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "suite" => Some(Denoise::Suite),
            "astra" => Some(Denoise::Astra),
            "none" => Some(Denoise::None),
            _ => None,
        }
    }
}

/// A new stretch of a refined version: its recipe run over the linear
/// data the version's pass kept (`crate::versions::linear`), then the
/// noise reduction. The linear half of the pass (gradient removal, colour
/// calibration against the catalogue, sharpen) is not run again.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tweak {
    /// The refined version whose linear data is stretched.
    pub parent: String,
    pub recipe: processinator::Recipe,
    pub denoise: Denoise,
}

impl Tweak {
    /// What the queued or running record on this image asks for.
    pub fn asked(image: &Image) -> Option<Self> {
        info(image)
            .and_then(|r| r.get("tweak").cloned())
            .and_then(|t| serde_json::from_value(t).ok())
    }

    /// The recipe as it runs over the linear data.
    ///
    /// All channels are normalised with one range, whatever the recipe
    /// says: the data is colour calibrated, and a range per channel would
    /// rescale the channels against each other and undo that. Astra's
    /// denoise, when it is the one asked for and the recipe has none, goes
    /// right after the stretch, where a recipe made from a configuration
    /// has it.
    pub fn recipe_to_run(&self) -> processinator::Recipe {
        use processinator::StepOp;
        let mut recipe = self.recipe.clone();
        recipe.linked_normalization = true;
        let has_denoise = recipe
            .steps
            .iter()
            .any(|s| s.enabled && matches!(s.op, StepOp::Denoise { .. }));
        if self.denoise == Denoise::Astra && !has_denoise {
            let defaults = processinator::PipelineConfig::default();
            let tone = recipe
                .steps
                .iter()
                .position(|s| {
                    s.enabled && matches!(s.op, StepOp::Stretch { .. } | StepOp::View { .. })
                })
                .map_or(recipe.steps.len(), |at| at + 1);
            recipe.steps.insert(
                tone,
                StepOp::Denoise {
                    scales: defaults.denoise_scales,
                    threshold: defaults.denoise_threshold,
                    mode: defaults.denoise_mode,
                }
                .into(),
            );
        }
        recipe
    }
}

/// What a pass is asked to do. It is written on the image when the pass
/// is queued ([`pass::mark_queued`]) and read from there when its turn
/// comes, so a pass cut short by a restart is queued again as it was.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Job {
    pub gradient: Gradient,
    /// Highlight protection in the pass's stretch: the output level its
    /// roll-off starts at (a stretch's `shoulder`). `None`: the stretch
    /// as it always was. Not what an upload gets.
    pub shoulder: Option<f64>,
    /// Asked for by the owner, as against made on upload.
    pub by_hand: bool,
    /// A new stretch of a refined version, in place of the whole pass.
    pub tweak: Option<Tweak>,
}

impl Job {
    /// The pass an upload gets.
    pub fn automatic() -> Self {
        Self::default()
    }

    /// The whole pass, asked for by the owner.
    pub fn by_hand(gradient: Gradient) -> Self {
        Self {
            gradient,
            shoulder: None,
            by_hand: true,
            tweak: None,
        }
    }

    /// The same pass with highlight protection from `shoulder` up.
    pub fn protecting(mut self, shoulder: Option<f64>) -> Self {
        self.shoulder = shoulder;
        self
    }

    pub fn tweak(tweak: Tweak) -> Self {
        Self {
            gradient: Gradient::default(),
            shoulder: None,
            by_hand: true,
            tweak: Some(tweak),
        }
    }

    /// What the queued or running record on this image asks for.
    pub fn asked(image: &Image) -> Self {
        Self {
            gradient: Gradient::asked(image),
            shoulder: asked_shoulder(image),
            by_hand: asked_by_hand(image),
            tweak: Tweak::asked(image),
        }
    }
}

/// The steps of a pass in the order they happen, as [`Progress`] names
/// them: the stack is sent, calibrated and sharpened there, stretched
/// here, denoised there, and the picture is stored.
pub const STEPS: [&str; 6] = ["send", "calibrate", "sharpen", "stretch", "denoise", "save"];

/// Where a running pass is, for the viewer. Kept in memory and not on the
/// image: it changes every few seconds and means nothing after a restart.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Progress {
    /// One of [`STEPS`].
    pub step: &'static str,
    /// Percent done of the step in hand, when the service says.
    pub percent: Option<u8>,
    /// The service has someone else's job; this step waits for it.
    pub waiting: bool,
    pub steps: [&'static str; 6],
}

/// The variant the master is stored as.
pub fn quality() -> Quality {
    Quality::Custom("refined".to_string())
}

pub struct Config {
    pub client: client::Client,
    /// `None`: every user.
    pub users: Option<Vec<String>>,
    pub filters: Vec<(String, String)>,
    /// How long to wait before each further try when the service does not
    /// answer; its length is the number of further tries.
    pub retry_after: Vec<Duration>,
}

impl Config {
    pub fn new(client: client::Client) -> Self {
        Self {
            client,
            users: None,
            filters: Vec::new(),
            retry_after: vec![Duration::from_secs(60), Duration::from_secs(300)],
        }
    }
}

struct Inner {
    config: Config,
    /// One image at a time. Tokio's mutex is fair, so images are refined
    /// in the order they asked.
    turn: tokio::sync::Mutex<()>,
}

/// The daemon's handle on the feature; `default()` is off. The second
/// field is where each running pass is, by image id.
#[derive(Clone, Default)]
pub struct Refine(Option<Arc<Inner>>, Arc<Mutex<HashMap<String, Progress>>>);

impl Refine {
    pub fn with(config: Config) -> Self {
        Self(
            Some(Arc::new(Inner {
                config,
                turn: tokio::sync::Mutex::new(()),
            })),
            Arc::default(),
        )
    }

    /// Where the image's pass is, while one is running.
    pub fn progress(&self, image_id: &str) -> Option<Progress> {
        self.1.lock().ok()?.get(image_id).cloned()
    }

    /// Say where the image's pass is; `None` when it is over.
    pub(crate) fn set_progress(&self, image_id: &str, progress: Option<Progress>) {
        if let Ok(mut all) = self.1.lock() {
            match progress {
                Some(progress) => all.insert(image_id.to_string(), progress),
                None => all.remove(image_id),
            };
        }
    }

    /// From the environment. Off when [`URL_ENV`] is unset; an address
    /// with no readable token is a startup error, so a daemon told to
    /// refine never silently does not.
    pub fn from_env() -> Result<Self, String> {
        let Some(url) = std::env::var(URL_ENV).ok().filter(|u| !u.trim().is_empty()) else {
            log::info!("refined pictures off: {URL_ENV} not set");
            return Ok(Self::default());
        };
        let spec = std::env::var(TOKEN_SOURCE_ENV)
            .map_err(|_| format!("{URL_ENV} is set but {TOKEN_SOURCE_ENV} is not"))?;
        let token = crate::mail::read_secret(&spec)
            .map_err(|e| format!("{TOKEN_SOURCE_ENV}={spec:?}: {e}"))?;
        let mut config = Config::new(client::Client::new(url.trim(), &token)?);
        config.users = std::env::var(USERS_ENV).ok().map(|v| list(&v));
        config.filters = std::env::var(FILTERS_ENV)
            .ok()
            .map(|v| {
                list(&v)
                    .iter()
                    .filter_map(|pair| {
                        let (name, curve) = pair.split_once('=')?;
                        Some((name.trim().to_string(), curve.trim().to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        log::info!(
            "refined pictures on: {} for {}",
            url.trim(),
            config
                .users
                .as_ref()
                .map_or("every user".to_string(), |u| u.join(", "))
        );
        Ok(Self::with(config))
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    /// Whether the pass runs for this user.
    pub fn for_user(&self, user_id: &str) -> bool {
        self.0.as_ref().is_some_and(|inner| {
            inner
                .config
                .users
                .as_ref()
                .is_none_or(|users| users.iter().any(|u| u == user_id))
        })
    }
}

fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The pass's record on an image (`metadata.refined`), if it has one.
pub fn info(image: &Image) -> Option<serde_json::Value> {
    let root = serde_json::from_str::<serde_json::Value>(image.metadata.as_deref()?).ok()?;
    root.get(METADATA_KEY).filter(|v| v.is_object()).cloned()
}

/// Whether the image's Preview and Thumbnail are the refined picture.
pub fn is_shown(image: &Image) -> bool {
    crate::daemon::rendition::processing_info(image)
        .and_then(|p| p.get("engine").and_then(|e| e.as_str().map(str::to_string)))
        .is_some_and(|engine| engine == ENGINE)
}

/// Whether there is a refined master of the file the image has now.
pub fn has_master(image: &Image) -> bool {
    info(image).is_some_and(|r| {
        r.get("state").and_then(|s| s.as_str()) == Some("done")
            && r.get("source_blob").and_then(|b| b.as_str()) == image.blob_id.as_deref()
            && image.blob_id.is_some()
    })
}

/// Why an image is not refined, or `Ok` when it can be.
pub fn eligible(image: &Image) -> Result<(), &'static str> {
    if crate::composite::is_composite(image) {
        return Err("a composite is drawn from its components");
    }
    if !crate::daemon::process::processable(image) {
        return Err("not a FITS image");
    }
    if crate::daemon::rendition::is_externally_processed(image) {
        return Err("its picture was attached from outside Astra");
    }
    Ok(())
}

/// An image's bytes were just stored: refine it, later and elsewhere, if
/// the feature is on for its owner. Returns immediately; never fails.
pub fn on_image_stored(state: &Arc<DaemonState>, rt: &Handle, user_id: &str, image_id: &str) {
    if state.refine.for_user(user_id) {
        spawn(state, rt, user_id, image_id, Job::automatic());
    }
}

/// Queue the pass for one image. The caller has checked that the feature
/// is on for the user.
pub fn spawn(state: &Arc<DaemonState>, rt: &Handle, user_id: &str, image_id: &str, job: Job) {
    let Some(inner) = state.refine.0.clone() else {
        return;
    };
    let (state, user_id, image_id) = (state.clone(), user_id.to_string(), image_id.to_string());
    // Counted from here, before the task exists, to its end
    let counted = state.processing.background_pass();
    rt.spawn(async move {
        let _counted = counted;
        pass::mark_queued(&state, &image_id, &job).await;
        let _turn = inner.turn.lock().await;
        match pass::run(&state, &inner.config, &user_id, &image_id).await {
            pass::Outcome::Shown => log::info!("refined {image_id} for {user_id}: now shown"),
            pass::Outcome::Stored => {
                log::info!("refined {image_id} for {user_id}: stored beside the owner's picture")
            }
            pass::Outcome::Skipped(why) => {
                log::info!("refine of {image_id} for {user_id} skipped: {why}")
            }
            pass::Outcome::Failed(why) => {
                log::warn!("refine of {image_id} for {user_id} failed: {why}")
            }
        }
    });
}

/// At startup: images whose pass was queued or running when the daemon
/// stopped are queued again (the queue is in memory).
pub fn requeue_unfinished(state: &Arc<DaemonState>, rt: &Handle) {
    use crate::db::schema::images;
    use diesel::prelude::*;

    if !state.refine.enabled() {
        return;
    }
    let rows: Vec<Image> = match state.db.get() {
        Ok(mut conn) => images::table
            .filter(images::metadata.like("%\"refined\"%"))
            .load(&mut conn)
            .unwrap_or_default(),
        Err(e) => {
            log::warn!("refine: could not look for unfinished passes: {e}");
            return;
        }
    };
    let mut queued = 0;
    for image in rows {
        let unfinished = info(&image)
            .and_then(|r| r.get("state").and_then(|s| s.as_str().map(str::to_string)))
            .is_some_and(|s| s == "queued" || s == "running");
        if unfinished && state.refine.for_user(&image.user_id) {
            spawn(state, rt, &image.user_id, &image.id, Job::asked(&image));
            queued += 1;
        }
    }
    if queued > 0 {
        log::info!("refine: {queued} unfinished pass(es) queued again");
    }
}

#[cfg(test)]
mod tests;

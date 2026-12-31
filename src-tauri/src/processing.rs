//! Native (no-Python) image processing over the processinator pipeline.
//!
//! The desktop `process_fits_image` command still runs through PyO3; this
//! module is the daemon's equivalent — the staging daemon has no usable
//! Python runtime, so the server path maps the same `ProcessingParams`
//! onto `processinator::PipelineConfig` and runs natively. It also hosts
//! the target-classification table (ported from
//! `python/astra_astro/target_classify.py`, minus the SIMBAD network
//! fallback — that's the separate "SIMBAD proxy" task) and the
//! per-target-type defaults shared with the desktop
//! `get_processing_defaults` command.
//!
//! Every run goes through a [`processinator::Recipe`]: the ordered steps
//! with their numbers, as data. The two parameter forms the UI sends (the
//! processing dialog's `ProcessingParams`, the live stretch's four sliders)
//! are turned into the recipe that gives the same picture
//! (`Recipe::from_config` is bit-identical to the fixed pipeline), and a
//! caller may send a recipe of its own. The recipe that ran is returned and
//! stored with the image, so the next edit can start from it.

use std::path::Path;

use crate::crop::CropRect;
use image::imageops::FilterType;
use processinator::{
    read_fits, run_recipe, to_dynamic_image, PipelineConfig, Recipe, RecipeError, Step, StepOp,
    StretchAlgorithm, View,
};
use serde::Serialize;

use crate::python::image_process::{ProcessingParams, TargetInfo};

/// Astronomical target categories, mirroring the Python `TargetType` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetType {
    EmissionNebula,
    ReflectionNebula,
    PlanetaryNebula,
    Galaxy,
    GlobularCluster,
    OpenCluster,
    StarField,
    Unknown,
}

impl TargetType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EmissionNebula => "emission_nebula",
            Self::ReflectionNebula => "reflection_nebula",
            Self::PlanetaryNebula => "planetary_nebula",
            Self::Galaxy => "galaxy",
            Self::GlobularCluster => "globular_cluster",
            Self::OpenCluster => "open_cluster",
            Self::StarField => "star_field",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_str(value: &str) -> Self {
        match value {
            "emission_nebula" => Self::EmissionNebula,
            "reflection_nebula" => Self::ReflectionNebula,
            "planetary_nebula" => Self::PlanetaryNebula,
            "galaxy" => Self::Galaxy,
            "globular_cluster" => Self::GlobularCluster,
            "open_cluster" => Self::OpenCluster,
            "star_field" => Self::StarField,
            _ => Self::Unknown,
        }
    }
}

/// Per-target processing defaults (`TARGET_PARAMS` in the Python module):
/// (stretch_factor, background_removal, star_reduction).
fn target_defaults(target: TargetType) -> (f64, bool, bool) {
    match target {
        TargetType::EmissionNebula => (0.18, true, true),
        TargetType::ReflectionNebula => (0.15, true, false),
        TargetType::PlanetaryNebula => (0.20, true, false),
        TargetType::Galaxy => (0.12, true, false),
        TargetType::GlobularCluster => (0.10, true, false),
        TargetType::OpenCluster => (0.08, true, false),
        TargetType::StarField => (0.05, false, false),
        TargetType::Unknown => (0.15, true, false),
    }
}

/// Default processing parameters for a target type — the table behind the
/// desktop `get_processing_defaults` command and the daemon's
/// `/api/processing/defaults`.
pub fn processing_defaults(target_type: &str) -> ProcessingParams {
    let target = TargetType::from_str(target_type);
    let (stretch_factor, background_removal, star_reduction) = target_defaults(target);
    ProcessingParams {
        target_type: target_type.to_string(),
        stretch_factor,
        background_removal,
        star_reduction,
        ..ProcessingParams::default()
    }
}

/// Normalize an object name for table lookup (Python `_normalize_name`,
/// plus collapsing "M 42" → "M42": astra stores Messier summaries with the
/// space, and without the SIMBAD fallback the spaced form would never hit
/// the table).
fn normalize_name(name: &str) -> String {
    let mut n = name.trim().to_uppercase();
    if let Some(rest) = n.strip_prefix("MESSIER") {
        n = format!("M{}", rest.trim_start());
    }
    if let Some(rest) = n.strip_prefix("NGC") {
        n = format!("NGC {}", rest.trim_start());
    } else if let Some(rest) = n.strip_prefix("IC") {
        n = format!("IC {}", rest.trim_start());
    } else if let Some(rest) = n.strip_prefix("M") {
        let trimmed = rest.trim_start();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            n = format!("M{trimmed}");
        }
    }
    n
}

/// Well-known objects with definite types (`KNOWN_OBJECTS`).
fn known_object(normalized: &str) -> Option<TargetType> {
    Some(match normalized {
        "M42" | "M43" | "M1" | "M8" | "M16" | "M17" | "M20" | "NGC 7000" | "NGC 6992"
        | "NGC 6960" | "IC 1805" | "IC 1848" | "IC 434" => TargetType::EmissionNebula,
        "M78" => TargetType::ReflectionNebula,
        "M27" | "M57" | "M76" | "M97" | "NGC 6543" | "NGC 7293" => TargetType::PlanetaryNebula,
        "M31" | "M32" | "M33" | "M51" | "M81" | "M82" | "M101" | "M104" | "NGC 253" | "NGC 891" => {
            TargetType::Galaxy
        }
        "M2" | "M3" | "M5" | "M13" | "M15" | "M22" | "M92" | "NGC 5139" => {
            TargetType::GlobularCluster
        }
        "M6" | "M7" | "M11" | "M35" | "M36" | "M37" | "M38" | "M44" | "M45" | "M67" | "NGC 869"
        | "NGC 884" => TargetType::OpenCluster,
        _ => return None,
    })
}

/// `prefix` then optional spaces/`extra` separators then a digit.
fn catalog_number(name: &str, prefix: &str, extra: &[char]) -> bool {
    name.strip_prefix(prefix).is_some_and(|rest| {
        let rest = rest.trim_start_matches(|c: char| c == ' ' || extra.contains(&c));
        rest.starts_with(|c: char| c.is_ascii_digit())
    })
}

/// Catalog name patterns (`KNOWN_PATTERNS`), checked in the Python order.
fn known_pattern(normalized: &str) -> Option<(TargetType, f64)> {
    // Sharpless: "SH" [spaces] "2" [spaces/dashes] digits
    let sharpless = normalized.strip_prefix("SH").is_some_and(|rest| {
        rest.trim_start().strip_prefix('2').is_some_and(|rest| {
            rest.trim_start_matches([' ', '-'])
                .starts_with(|c: char| c.is_ascii_digit())
        })
    });
    if sharpless {
        return Some((TargetType::EmissionNebula, 0.9));
    }
    if catalog_number(normalized, "LBN", &[]) {
        return Some((TargetType::EmissionNebula, 0.8));
    }
    if catalog_number(normalized, "LDN", &[]) {
        return Some((TargetType::StarField, 0.7));
    }
    if catalog_number(normalized, "VDB", &[]) {
        return Some((TargetType::ReflectionNebula, 0.9));
    }
    if catalog_number(normalized, "ABELL", &[]) {
        return Some((TargetType::PlanetaryNebula, 0.6));
    }
    if catalog_number(normalized, "B", &[]) {
        return Some((TargetType::StarField, 0.7));
    }
    None
}

/// Classify a target from its object name using the known-objects table and
/// catalog patterns. No SIMBAD fallback (network lookups belong to the
/// daemon's future SIMBAD proxy) — unmatched names come back `unknown` with
/// zero confidence.
pub fn classify_target_native(object_name: &str) -> TargetInfo {
    let name = object_name.trim();
    if name.is_empty() {
        return TargetInfo {
            target_type: TargetType::Unknown.as_str().to_string(),
            object_name: String::new(),
            confidence: 0.0,
            simbad_type: None,
        };
    }

    let normalized = normalize_name(name);
    let (target, confidence) = if let Some(t) = known_object(&normalized) {
        (t, 1.0)
    } else if let Some((t, c)) = known_pattern(&normalized) {
        (t, c)
    } else {
        (TargetType::Unknown, 0.0)
    };

    TargetInfo {
        target_type: target.as_str().to_string(),
        object_name: name.to_string(),
        confidence,
        simbad_type: None,
    }
}

/// The parameters actually applied after target-default resolution —
/// recorded in the image's processing metadata and echoed to the client.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedParams {
    pub target_type: String,
    pub stretch_method: String,
    pub stretch_factor: f64,
    pub background_removal: bool,
    pub star_reduction: bool,
    pub color_calibration: bool,
    pub noise_reduction: f64,
    pub contrast: f64,
    /// MTF stretch parameters — present only for `stretch_method: "mtf"`
    /// runs (the web Apply of the live stretch preview).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigma: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub green_removal: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saturation: Option<f64>,
    /// Highlight protection: the output level above which the stretch
    /// rolled off (a stretch step's or a view's `shoulder`). Absent: none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shoulder: Option<f64>,
}

/// Where the Process form's "Protect highlights" starts the roll-off: the
/// level the live stretch editor's switch starts at (`SHOULDER_DEFAULT`).
pub const HIGHLIGHT_SHOULDER: f64 = 0.85;

/// Output of a native processing run.
pub struct ProcessedImage {
    pub preview_jpeg: Vec<u8>,
    pub thumbnail_jpeg: Vec<u8>,
    /// The picture at full size, not yet encoded: the version kept of
    /// this run encodes it (`crate::versions`), and a run nothing is kept
    /// of pays nothing for it.
    pub full: image::RgbImage,
    pub preview_dims: (u32, u32),
    pub thumbnail_dims: (u32, u32),
    pub applied: AppliedParams,
    /// The steps that produced the JPEGs, in full. Stored with the image so
    /// it can be opened and edited again.
    pub recipe: Recipe,
}

/// Map processing parameters onto the native pipeline. `stretch_factor`
/// and `star_reduction` are the target-default-resolved values.
fn pipeline_config(
    params: &ProcessingParams,
    stretch_factor: f64,
    star_reduction: bool,
) -> PipelineConfig {
    PipelineConfig {
        gradient_removal: params.background_removal,
        color_calibration: params.color_calibration,
        stretch: match params.stretch_method.as_str() {
            "arcsinh" => StretchAlgorithm::Arcsinh {
                factor: stretch_factor,
            },
            "log" => StretchAlgorithm::Log {
                factor: stretch_factor,
            },
            // "statistical" and anything unrecognized, like the Python flow
            _ => StretchAlgorithm::Statistical {
                target_median: stretch_factor,
                low_percentile: 0.5,
                high_percentile: 99.9,
            },
        },
        contrast: params.contrast,
        star_reduction,
        // Wavelet denoise stands in for the Python path's gaussian blur:
        // strength (0-1) maps onto the threshold in noise sigmas, hitting
        // the library default (3.0) at strength ~0.33
        denoise: params.noise_reduction > 0.0,
        denoise_threshold: 2.0 + params.noise_reduction.clamp(0.0, 1.0) * 3.0,
        ..Default::default()
    }
}

/// Process FITS bytes into preview + thumbnail JPEGs using the native
/// pipeline. Auto-classification uses `object_name` when
/// `params.target_type` is "auto".
///
/// Takes the bytes by value so a 150 MB source file isn't kept in memory
/// while the pipeline runs — the buffer is released as soon as it lands
/// in the temp file the FITS reader wants.
///
/// `crop` is the owner's crop of the image (`crate::crop`): the frame is
/// cut to it before anything runs. It is the image's, not the run's, so
/// it is an argument here and never part of a recipe.
pub fn process_fits_bytes(
    fits_bytes: Vec<u8>,
    params: &ProcessingParams,
    object_name: Option<&str>,
    crop: Option<CropRect>,
) -> Result<ProcessedImage, String> {
    with_temp_fits(fits_bytes, |tmp| {
        process_fits_file(tmp, params, object_name, crop)
    })
}

/// The recipe for the live stretch's four sliders: the desktop
/// `regenerate_preview` pipeline (`StretchParams::to_pipeline_config` —
/// linked MTF, gradient removal, autocrop), so the stored variants match
/// what the WebGL preview showed. `green_removal`/`saturation` fall back to
/// the pipeline defaults (the same values the payload header seeds the
/// sliders with).
///
/// `gradient` is the editor's "remove background gradient" switch. Off, the
/// gradient step stays in the recipe, switched off (`"enabled": false`), so
/// the stored recipe says what the editor showed and opens the same way. It
/// must be the same switch the preview's payload was built with
/// (`stretch::display::build_stretch_payload`), or preview and Apply differ.
///
/// `contrast` is the editor's contrast slider: above 1 it becomes a
/// `contrast` step at the very end ([`with_contrast`]).
pub fn stretch_recipe(
    bg_percent: f64,
    sigma: f64,
    green_removal: Option<f64>,
    saturation: Option<f64>,
    gradient: bool,
    contrast: Option<f64>,
) -> Recipe {
    let defaults = crate::stretch::StretchParams::default();
    let stretch = crate::stretch::StretchParams {
        bg_percent,
        sigma,
        green_removal: green_removal.unwrap_or(defaults.green_removal),
        saturation: saturation.unwrap_or(defaults.saturation),
        ..defaults
    };
    let mut recipe = Recipe {
        name: Some("Live stretch".to_string()),
        ..Recipe::from_config(&stretch.to_pipeline_config())
    };
    if !gradient {
        for step in &mut recipe.steps {
            if matches!(step.op, StepOp::Gradient { .. }) {
                step.enabled = false;
            }
        }
    }
    with_contrast(recipe, contrast)
}

/// The live editor's contrast, as the last step of its recipe.
///
/// Last, because that is where the editor's preview draws it: after green
/// removal, saturation and the master curve (stretchinator's `contrast`
/// stage). `Recipe::from_config` would put a contrast step before green
/// removal and saturation, which is the batch pipeline's order and not what
/// the editor showed. At or below 1, or absent, there is no step, as the
/// library skips contrast there.
///
/// Over a stretch that protects its highlights (a `shoulder`) the step
/// keeps them too: plain contrast clips everything above
/// `mean + (1 - mean) / amount`, which is most of what the shoulder kept.
/// The editor's canvas draws it the same way.
fn with_contrast(mut recipe: Recipe, contrast: Option<f64>) -> Recipe {
    if let Some(amount) = contrast.filter(|c| *c > 1.0) {
        let keep_highlights = protects_highlights(&recipe);
        recipe.steps.push(
            StepOp::Contrast {
                amount,
                keep_highlights,
            }
            .into(),
        );
    }
    recipe
}

/// Whether the recipe's stretch rolls its highlights off.
fn protects_highlights(recipe: &Recipe) -> bool {
    recipe
        .steps
        .iter()
        .filter(|s| s.enabled)
        .any(|s| match &s.op {
            StepOp::Stretch { shoulder, .. } => shoulder.is_some(),
            StepOp::View { view, .. } => view.shoulder.is_some(),
            _ => false,
        })
}

/// The recipe for the live stretch editor when it has done more than its
/// four sliders can say: curves, or a stretch per channel. `view` is the
/// stretchinator view document the editor drew with.
///
/// The steps before the stretch are [`stretch_recipe`]'s, because the
/// preview's pixels came from them. The stretch and everything after it is
/// one `view` step, which is the same arithmetic as the browser's shader
/// (processinator pins the two against shared fixtures). A linked view is
/// solved again here at full resolution from `bg_percent` and `sigma`, as
/// the plain live stretch is; a per-channel view carries its own numbers.
pub fn view_recipe(
    bg_percent: f64,
    sigma: f64,
    mut view: View,
    gradient: bool,
    contrast: Option<f64>,
) -> Result<Recipe, RecipeError> {
    // The view records that the stretch is linked and where the background
    // goes; the editor's slider is the authority on the second
    view.background = bg_percent;
    let base = stretch_recipe(bg_percent, sigma, None, None, gradient, None);
    let mut steps: Vec<Step> = base
        .steps
        .iter()
        .take_while(|s| !matches!(s.op, StepOp::Stretch { .. }))
        .cloned()
        .collect();
    steps.push(
        StepOp::View {
            view,
            sigma,
            shadow_rule: Default::default(),
        }
        .into(),
    );
    let recipe = with_contrast(Recipe { steps, ..base }, contrast);
    recipe.validate()?;
    Ok(recipe)
}

/// Apply the live-stretch parameters over FITS bytes ([`stretch_recipe`]).
/// The web Apply path of the live stretch. `crop`: see
/// [`process_fits_bytes`].
#[allow(clippy::too_many_arguments)]
pub fn stretch_fits_bytes(
    fits_bytes: Vec<u8>,
    bg_percent: f64,
    sigma: f64,
    green_removal: Option<f64>,
    saturation: Option<f64>,
    gradient: bool,
    contrast: Option<f64>,
    crop: Option<CropRect>,
) -> Result<ProcessedImage, String> {
    let recipe = stretch_recipe(
        bg_percent,
        sigma,
        green_removal,
        saturation,
        gradient,
        contrast,
    );
    let mut out = recipe_fits_bytes(fits_bytes, recipe, crop)?;
    // The summary has always carried both numbers for this path, including
    // a 0 green removal or a saturation of 1, which the recipe expresses by
    // having no such step
    let defaults = crate::stretch::StretchParams::default();
    out.applied.green_removal = Some(green_removal.unwrap_or(defaults.green_removal));
    out.applied.saturation = Some(saturation.unwrap_or(defaults.saturation));
    Ok(out)
}

/// Run a recipe over FITS bytes into preview + thumbnail JPEGs. The recipe
/// is checked first; an invalid one is an `Err` naming the step. `crop`:
/// see [`process_fits_bytes`].
pub fn recipe_fits_bytes(
    fits_bytes: Vec<u8>,
    recipe: Recipe,
    crop: Option<CropRect>,
) -> Result<ProcessedImage, String> {
    recipe.validate().map_err(|e| e.to_string())?;
    let applied = applied_from_recipe(&recipe, "manual");
    let (preview, thumbnail, full) =
        with_temp_fits(fits_bytes, |tmp| render_jpegs(tmp, &recipe, crop))?;
    Ok(ProcessedImage {
        full,
        preview_jpeg: preview.0,
        thumbnail_jpeg: thumbnail.0,
        preview_dims: preview.1,
        thumbnail_dims: thumbnail.1,
        applied,
        recipe,
    })
}

/// The flat summary of a recipe that `metadata.processing.params` has always
/// held, for readers that predate recipes (the provenance line, API
/// clients). The recipe is the record; this is a description of it, and a
/// recipe can say things it cannot (step order, curves, per-channel
/// stretches).
pub fn applied_from_recipe(recipe: &Recipe, target_type: &str) -> AppliedParams {
    let mut applied = AppliedParams {
        target_type: target_type.to_string(),
        stretch_method: "recipe".to_string(),
        stretch_factor: 0.0,
        background_removal: false,
        star_reduction: false,
        color_calibration: false,
        noise_reduction: 0.0,
        contrast: 1.0,
        bg_percent: None,
        sigma: None,
        green_removal: None,
        saturation: None,
        shoulder: None,
    };
    for step in recipe.steps.iter().filter(|s| s.enabled) {
        match &step.op {
            StepOp::Gradient { .. } => applied.background_removal = true,
            StepOp::ColorCalibrate {} => applied.color_calibration = true,
            StepOp::Stretch {
                algorithm,
                shoulder,
                ..
            } => match *algorithm {
                StretchAlgorithm::Mtf {
                    bg_percent, sigma, ..
                } => {
                    applied.shoulder = *shoulder;
                    applied.stretch_method = "mtf".to_string();
                    applied.bg_percent = Some(bg_percent);
                    applied.sigma = Some(sigma);
                }
                StretchAlgorithm::Arcsinh { factor } => {
                    applied.stretch_method = "arcsinh".to_string();
                    applied.stretch_factor = factor;
                }
                StretchAlgorithm::Log { factor } => {
                    applied.stretch_method = "log".to_string();
                    applied.stretch_factor = factor;
                }
                StretchAlgorithm::Statistical { target_median, .. } => {
                    applied.shoulder = *shoulder;
                    applied.stretch_method = "statistical".to_string();
                    applied.stretch_factor = target_median;
                }
                StretchAlgorithm::Linear { .. } => applied.stretch_method = "linear".to_string(),
            },
            StepOp::View { view, sigma, .. } => {
                applied.stretch_method = "view".to_string();
                // A linked view is solved from these two, as "mtf" is
                if view.linked {
                    applied.bg_percent = Some(view.background);
                    applied.sigma = Some(*sigma);
                }
                applied.green_removal = Some(view.green_removal);
                applied.saturation = Some(view.saturation);
                applied.shoulder = view.shoulder;
            }
            // The inverse of `pipeline_config`'s strength-to-threshold map
            StepOp::Denoise { threshold, .. } => {
                applied.noise_reduction = ((threshold - 2.0) / 3.0).clamp(0.0, 1.0)
            }
            StepOp::Contrast { amount, .. } => applied.contrast = *amount,
            StepOp::StarReduction { .. } => applied.star_reduction = true,
            StepOp::GreenRemoval { amount } => applied.green_removal = Some(*amount),
            StepOp::Saturation { amount } => applied.saturation = Some(*amount),
            StepOp::WhiteBalanceStars { .. } | StepOp::Curve { .. } => {}
        }
    }
    applied
}

/// Stage FITS bytes in a temp file for the path-based reader, releasing
/// the buffer before `f` runs and cleaning up afterwards.
pub(crate) fn with_temp_fits<T>(
    fits_bytes: Vec<u8>,
    f: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    let tmp = std::env::temp_dir().join(format!("astra_process_{}.fits", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, &fits_bytes).map_err(|e| format!("temp write: {e}"))?;
    drop(fits_bytes);
    let result = f(&tmp);
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Read → pipeline → preview + thumbnail JPEGs, releasing the f64 planes
/// before encoding. Each entry is `(jpeg_bytes, (width, height))`.
pub(crate) type Jpeg = (Vec<u8>, (u32, u32));
fn render_jpegs(
    fits_path: &Path,
    recipe: &Recipe,
    crop: Option<CropRect>,
) -> Result<(Jpeg, Jpeg, image::RgbImage), String> {
    let data = read_fits(fits_path).map_err(|e| format!("FITS read: {e}"))?;
    // The owner's crop comes first: everything after it, the edge
    // detection included, sees only the frame they kept
    let data = crate::crop::cut(data, crop)?;
    let processed = run_recipe(data, recipe).map_err(|e| format!("recipe: {e}"))?;
    let rgb = to_dynamic_image(&processed).to_rgb8();
    // The f64 planes are ~8x the u8 copy; release them before encoding
    drop(processed);
    let preview = encode_jpeg(&rgb, 1920, 85)?;
    let thumbnail = encode_jpeg(&rgb, 256, 70)?;
    Ok((preview, thumbnail, rgb))
}

/// The recipe for the processing dialog's parameters, with the target type
/// resolved ("auto" classifies from `object_name`) and the per-target
/// defaults filled in, plus the flat summary of what was resolved.
pub fn params_recipe(
    params: &ProcessingParams,
    object_name: Option<&str>,
) -> (Recipe, AppliedParams) {
    // Resolve target type: explicit wins; "auto" classifies from the name
    let target = if params.target_type == "auto" {
        match object_name {
            Some(name) => TargetType::from_str(&classify_target_native(name).target_type),
            None => TargetType::Unknown,
        }
    } else {
        TargetType::from_str(&params.target_type)
    };
    let (default_factor, _, default_star_reduction) = target_defaults(target);
    let stretch_factor = if params.stretch_factor > 0.0 {
        params.stretch_factor
    } else {
        default_factor
    };
    let star_reduction = params.star_reduction || default_star_reduction;

    let config = pipeline_config(params, stretch_factor, star_reduction);
    let mut recipe = Recipe {
        name: Some(format!("Processing ({})", target.as_str())),
        ..Recipe::from_config(&config)
    };
    // Highlight protection is a property of the stretch step. Only the
    // statistical stretch ends in the midtone function it rolls off; on the
    // others the switch is not offered and would do nothing
    let shoulder = (params.protect_highlights
        && matches!(config.stretch, StretchAlgorithm::Statistical { .. }))
    .then_some(HIGHLIGHT_SHOULDER);
    for step in &mut recipe.steps {
        match &mut step.op {
            StepOp::Stretch { shoulder: at, .. } => *at = shoulder,
            // The form's contrast (1.3 by default) would clip the bright
            // end again: on M42 it is what blows the whole nebula
            StepOp::Contrast {
                keep_highlights, ..
            } => *keep_highlights = shoulder.is_some(),
            _ => {}
        }
    }
    let applied = AppliedParams {
        target_type: target.as_str().to_string(),
        stretch_method: params.stretch_method.clone(),
        stretch_factor,
        background_removal: params.background_removal,
        star_reduction,
        color_calibration: params.color_calibration,
        noise_reduction: params.noise_reduction,
        contrast: params.contrast,
        bg_percent: None,
        sigma: None,
        green_removal: None,
        saturation: None,
        shoulder,
    };
    (recipe, applied)
}

fn process_fits_file(
    fits_path: &Path,
    params: &ProcessingParams,
    object_name: Option<&str>,
    crop: Option<CropRect>,
) -> Result<ProcessedImage, String> {
    let (recipe, applied) = params_recipe(params, object_name);
    let (preview, thumbnail, full) = render_jpegs(fits_path, &recipe, crop)?;
    Ok(ProcessedImage {
        full,
        preview_jpeg: preview.0,
        thumbnail_jpeg: thumbnail.0,
        preview_dims: preview.1,
        thumbnail_dims: thumbnail.1,
        applied,
        recipe,
    })
}

/// Resize (if needed) and JPEG-encode, matching the FITS variant
/// generator's quality settings.
pub(crate) fn encode_jpeg(
    rgb: &image::RgbImage,
    max_dim: u32,
    quality: u8,
) -> Result<(Vec<u8>, (u32, u32)), String> {
    let (w, h) = (rgb.width(), rgb.height());
    let resized;
    let out = if w > max_dim || h > max_dim {
        let scale = max_dim as f64 / w.max(h) as f64;
        resized = image::imageops::resize(
            rgb,
            (w as f64 * scale) as u32,
            (h as f64 * scale) as u32,
            FilterType::Lanczos3,
        );
        &resized
    } else {
        rgb
    };

    let mut buf = std::io::Cursor::new(Vec::new());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode(
            out.as_raw(),
            out.width(),
            out.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("JPEG encode: {e}"))?;
    Ok((buf.into_inner(), (out.width(), out.height())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recipes the live stretch's Apply builds, for a table of editor
    /// values, written out for the browser side: the web editor builds the
    /// recipe itself (`src/lib/recipe/step-list.ts`) and its tests require
    /// the same recipes from the same values. Run with `UPDATE_FIXTURES=1`
    /// to rewrite the file after changing either builder.
    #[test]
    fn live_recipes_fixture_is_what_the_builders_make() {
        let view = |linked: bool, master: serde_json::Value| {
            let channel = |id: &str, color: [f64; 3]| {
                serde_json::json!({
                    "id": id, "enabled": true, "color": color, "auto": false,
                    "black": 0.01, "white": 0.9, "mid": 0.2,
                    "curve": [[0.0, 0.0], [1.0, 1.0]],
                })
            };
            serde_json::json!({
                "channels": [
                    channel("R", [1.0, 0.0, 0.0]),
                    channel("G", [0.0, 1.0, 0.0]),
                    channel("B", [0.0, 0.0, 1.0]),
                ],
                "linked": linked,
                "master": master,
                "saturation": 1.4,
                "greenRemoval": 0.3,
                "background": 0.5,
            })
        };
        let straight = serde_json::json!([[0.0, 0.0], [1.0, 1.0]]);
        let lifted = serde_json::json!([[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]]);
        // Highlight protection alone makes a view: the four sliders cannot say it
        let mut protected = view(true, straight.clone());
        protected["shoulder"] = serde_json::json!(0.85);
        // name, bgPercent, sigma, greenRemoval, saturation, gradient, contrast, view
        #[allow(clippy::type_complexity)]
        let table: Vec<(
            &str,
            f64,
            f64,
            f64,
            f64,
            bool,
            f64,
            Option<serde_json::Value>,
        )> = vec![
            ("the defaults", 0.15, 3.0, 0.5, 1.25, true, 1.0, None),
            ("other numbers", 0.25, 2.0, 0.3, 1.4, true, 1.0, None),
            (
                "no green removal, saturation 1",
                0.2,
                2.5,
                0.0,
                1.0,
                true,
                1.0,
                None,
            ),
            ("gradient off", 0.15, 3.0, 0.5, 1.25, false, 1.0, None),
            ("contrast", 0.15, 3.0, 0.5, 1.25, true, 1.6, None),
            (
                "gradient off and contrast",
                0.2,
                2.5,
                0.0,
                1.0,
                false,
                2.5,
                None,
            ),
            (
                "a linked view with a master curve",
                0.25,
                2.0,
                0.3,
                1.4,
                true,
                1.0,
                Some(view(true, lifted.clone())),
            ),
            (
                "a per-channel view",
                0.25,
                2.0,
                0.3,
                1.4,
                true,
                1.0,
                Some(view(false, straight)),
            ),
            (
                "a view, gradient off, contrast",
                0.25,
                2.0,
                0.3,
                1.4,
                false,
                1.35,
                Some(view(true, lifted)),
            ),
            (
                "highlight protection: a linked view with a shoulder and no curves",
                0.25,
                2.0,
                0.3,
                1.4,
                true,
                1.0,
                Some(protected.clone()),
            ),
            (
                "highlight protection with contrast: the contrast step keeps highlights",
                0.25,
                2.0,
                0.3,
                1.4,
                true,
                1.5,
                Some(protected),
            ),
        ];
        let cases: Vec<serde_json::Value> = table
            .into_iter()
            .map(|(name, bg, sigma, green, sat, gradient, contrast, view)| {
                let recipe = match &view {
                    Some(v) => view_recipe(
                        bg,
                        sigma,
                        serde_json::from_value(v.clone()).unwrap(),
                        gradient,
                        Some(contrast),
                    )
                    .unwrap(),
                    None => {
                        stretch_recipe(bg, sigma, Some(green), Some(sat), gradient, Some(contrast))
                    }
                };
                serde_json::json!({
                    "name": name, "bgPercent": bg, "sigma": sigma,
                    "greenRemoval": green, "saturation": sat,
                    "gradient": gradient, "contrast": contrast,
                    "view": view, "recipe": recipe,
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&cases).unwrap() + "\n";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../src/lib/recipe/live-recipes.json");
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        let on_disk =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(
            on_disk, text,
            "src/lib/recipe/live-recipes.json is stale: rerun with UPDATE_FIXTURES=1"
        );
    }

    #[test]
    fn classification_matches_python_table() {
        for (name, expected, confidence) in [
            ("M42", "emission_nebula", 1.0),
            ("messier 42", "emission_nebula", 1.0),
            ("NGC7000", "emission_nebula", 1.0),
            ("M 78", "reflection_nebula", 1.0),
            ("m31", "galaxy", 1.0),
            ("Sh2-155", "emission_nebula", 0.9),
            ("SH 2 155", "emission_nebula", 0.9),
            ("vdB 141", "reflection_nebula", 0.9),
            ("B33", "star_field", 0.7),
            ("LBN 437", "emission_nebula", 0.8),
            ("Abell 39", "planetary_nebula", 0.6),
            ("Some Random Star", "unknown", 0.0),
            ("", "unknown", 0.0),
        ] {
            let info = classify_target_native(name);
            assert_eq!(info.target_type, expected, "{name}");
            assert_eq!(info.confidence, confidence, "{name}");
        }
    }

    #[test]
    fn m78_is_reflection_not_pattern_b() {
        // "M78" must hit the known-objects table, not fall through
        assert_eq!(
            classify_target_native("M78").target_type,
            "reflection_nebula"
        );
    }

    #[test]
    fn defaults_match_desktop_command_table() {
        let emission = processing_defaults("emission_nebula");
        assert_eq!(emission.stretch_factor, 0.18);
        assert!(emission.star_reduction);
        let star_field = processing_defaults("star_field");
        assert_eq!(star_field.stretch_factor, 0.05);
        assert!(!star_field.background_removal);
        let unknown = processing_defaults("something_else");
        assert_eq!(unknown.stretch_factor, 0.15);
    }

    #[test]
    fn process_synthetic_fits_end_to_end() {
        let field = processinator::make_test_image(&processinator::SyntheticParams {
            rgb: true,
            seed: 42,
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.fits");
        processinator::write_fits(&field.data, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();

        let params = ProcessingParams {
            noise_reduction: 0.3,
            star_reduction: true,
            ..ProcessingParams::default()
        };
        let out = process_fits_bytes(bytes, &params, Some("M42"), None).unwrap();

        assert!(!out.preview_jpeg.is_empty());
        assert!(!out.thumbnail_jpeg.is_empty());
        assert!(out.thumbnail_dims.0 <= 256 && out.thumbnail_dims.1 <= 256);
        assert_eq!(out.applied.target_type, "emission_nebula");
        // Explicit stretch_factor (default 0.15) wins over the target table
        assert_eq!(out.applied.stretch_factor, 0.15);
        assert!(out.applied.star_reduction);
        // JPEG magic bytes
        assert_eq!(&out.preview_jpeg[..2], &[0xFF, 0xD8]);

        // The recipe that ran comes back, complete: gradient, colour
        // calibration, the stretch, then the display steps in pipeline order
        let ops: Vec<&str> = out.recipe.steps.iter().map(|s| s.op.name()).collect();
        assert_eq!(
            ops,
            [
                "gradient",
                "colorCalibrate",
                "stretch",
                "denoise",
                "contrast",
                "starReduction",
                "greenRemoval",
                "saturation"
            ]
        );
        assert_eq!(
            out.recipe.name.as_deref(),
            Some("Processing (emission_nebula)")
        );
    }

    fn synthetic_fits() -> Vec<u8> {
        let field = processinator::make_test_image(&processinator::SyntheticParams {
            rgb: true,
            seed: 42,
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.fits");
        processinator::write_fits(&field.data, &path).unwrap();
        std::fs::read(&path).unwrap()
    }

    /// A frame with a bright core far above the sky: a smooth ramp, the
    /// kind a strong stretch runs into white.
    fn core_fits() -> Vec<u8> {
        let (w, h) = (240, 200);
        let mut rng: u64 = 7;
        let mut noise = move || {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((rng >> 33) as f64) / (1u64 << 31) as f64 - 0.5
        };
        let mut plane = |gain: f64| -> Vec<f64> {
            let mut data: Vec<f64> = (0..w * h).map(|_| 100.0 + 20.0 * noise()).collect();
            for y in 70..130 {
                for x in 90..150 {
                    data[y * w + x] = gain * (2000.0 + 58000.0 * (x - 90) as f64 / 59.0);
                }
            }
            data
        };
        let image = processinator::Image::new_rgb(w, h, [plane(1.0), plane(0.8), plane(0.6)]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.fits");
        processinator::write_fits(&image, &path).unwrap();
        std::fs::read(&path).unwrap()
    }

    /// How many different levels the core has across its width in a
    /// picture: what "structure in the core" comes to.
    fn core_levels(picture: &image::RgbImage) -> usize {
        let (w, h) = picture.dimensions();
        let y = h / 2;
        let levels: std::collections::BTreeSet<u8> = (w * 94 / 240..w * 148 / 240)
            .map(|x| picture.get_pixel(x, y).0[0])
            .collect();
        levels.len()
    }

    #[test]
    fn the_forms_highlight_switch_is_a_shoulder_on_the_stretch_step() {
        use serde_json::json;
        // The form's defaults but for the gradient: contrast 1.3 included
        let plain = ProcessingParams {
            background_removal: false,
            ..ProcessingParams::default()
        };
        let protected = ProcessingParams {
            protect_highlights: true,
            ..plain.clone()
        };
        let off = process_fits_bytes(core_fits(), &plain, None, None).unwrap();
        let on = process_fits_bytes(core_fits(), &protected, None, None).unwrap();

        let shoulder = |recipe: &Recipe| {
            recipe.steps.iter().find_map(|s| match &s.op {
                StepOp::Stretch { shoulder, .. } => Some(*shoulder),
                _ => None,
            })
        };
        assert_eq!(shoulder(&off.recipe), Some(None));
        assert_eq!(shoulder(&on.recipe), Some(Some(HIGHLIGHT_SHOULDER)));
        assert_eq!(off.applied.shoulder, None);
        assert_eq!(on.applied.shoulder, Some(HIGHLIGHT_SHOULDER));
        // and the form's contrast step keeps what the stretch kept
        let keeps = |recipe: &Recipe| {
            recipe.steps.iter().find_map(|s| match &s.op {
                StepOp::Contrast {
                    keep_highlights, ..
                } => Some(*keep_highlights),
                _ => None,
            })
        };
        assert_eq!(keeps(&off.recipe), Some(false));
        assert_eq!(keeps(&on.recipe), Some(true));
        // a run without it is stored as it always was
        let stored = serde_json::to_value(&off.recipe).unwrap().to_string();
        assert!(!stored.contains("shoulder") && !stored.contains("keepHighlights"));
        let summary = serde_json::to_value(&off.applied).unwrap();
        assert!(summary.get("shoulder").is_none());
        assert_eq!(
            serde_json::to_value(&on.applied).unwrap()["shoulder"],
            json!(HIGHLIGHT_SHOULDER)
        );

        // The core: nearly one level without (the contrast step alone
        // sends it to white), a ramp with
        let (flat, ramp) = (core_levels(&off.full), core_levels(&on.full));
        assert!(flat <= 2, "the plain run left {flat} levels in the core");
        assert!(ramp >= flat + 5, "protected: {ramp} levels against {flat}");

        // and the stored recipe gives the same picture again
        let again = recipe_fits_bytes(core_fits(), on.recipe.clone(), None).unwrap();
        assert_eq!(on.preview_jpeg, again.preview_jpeg);

        // A stretch with no midtone step has nothing to roll off: the
        // switch is not written into its recipe
        let arcsinh = ProcessingParams {
            stretch_method: "arcsinh".to_string(),
            ..protected.clone()
        };
        let out = process_fits_bytes(core_fits(), &arcsinh, None, None).unwrap();
        assert_eq!(shoulder(&out.recipe), Some(None));
        assert_eq!(out.applied.shoulder, None);
    }

    #[test]
    fn a_views_shoulder_runs_and_is_summarised() {
        use serde_json::json;
        let view = |shoulder: Option<f64>| -> View {
            let ch = |id: &str, color: [f64; 3]| {
                json!({ "id": id, "enabled": true, "color": color, "auto": false,
                        "black": 0.0, "white": 1.0, "mid": 0.5, "curve": [[0, 0], [1, 1]] })
            };
            let mut v = json!({
                "channels": [ch("R", [1.0, 0.0, 0.0]), ch("G", [0.0, 1.0, 0.0]), ch("B", [0.0, 0.0, 1.0])],
                "linked": true, "master": [[0, 0], [1, 1]],
                "saturation": 1.0, "greenRemoval": 0.0, "background": 0.15
            });
            if let Some(level) = shoulder {
                v["shoulder"] = json!(level);
            }
            serde_json::from_value(v).unwrap()
        };
        let run = |shoulder| {
            let recipe = view_recipe(0.15, 3.0, view(shoulder), false, None).unwrap();
            recipe_fits_bytes(core_fits(), recipe, None).unwrap()
        };
        let (off, on) = (run(None), run(Some(0.8)));
        assert_eq!(off.applied.shoulder, None);
        assert_eq!(on.applied.shoulder, Some(0.8));
        assert!(core_levels(&on.full) >= core_levels(&off.full) + 4);
        // a level the stretch cannot take is refused, with the step named
        let err = view_recipe(0.15, 3.0, view(Some(0.3)), false, None).unwrap_err();
        assert!(err.to_string().contains("view.shoulder"), "{err}");
    }

    /// The point of storing the recipe: running the stored one again gives
    /// the same bytes, for both of the forms the UI sends.
    #[test]
    fn rerunning_the_stored_recipe_reproduces_the_result() {
        let params = ProcessingParams {
            noise_reduction: 0.3,
            star_reduction: true,
            ..ProcessingParams::default()
        };
        let first = process_fits_bytes(synthetic_fits(), &params, Some("M42"), None).unwrap();
        let stored = serde_json::to_string(&first.recipe).unwrap();
        let again =
            recipe_fits_bytes(synthetic_fits(), Recipe::from_json(&stored).unwrap(), None).unwrap();
        assert_eq!(first.preview_jpeg, again.preview_jpeg);
        assert_eq!(first.thumbnail_jpeg, again.thumbnail_jpeg);

        let first = stretch_fits_bytes(
            synthetic_fits(),
            0.2,
            2.5,
            Some(0.3),
            Some(1.4),
            true,
            None,
            None,
        )
        .unwrap();
        let stored = serde_json::to_string(&first.recipe).unwrap();
        let again =
            recipe_fits_bytes(synthetic_fits(), Recipe::from_json(&stored).unwrap(), None).unwrap();
        assert_eq!(first.preview_jpeg, again.preview_jpeg);
        // and a different recipe gives a different picture
        let other = stretch_fits_bytes(
            synthetic_fits(),
            0.3,
            2.5,
            Some(0.3),
            Some(1.4),
            true,
            None,
            None,
        )
        .unwrap();
        assert_ne!(first.preview_jpeg, other.preview_jpeg);
    }

    #[test]
    fn live_stretch_summary_is_what_it_always_was() {
        let out =
            stretch_fits_bytes(synthetic_fits(), 0.2, 2.5, None, None, true, None, None).unwrap();
        let lib = PipelineConfig::default();
        let a = &out.applied;
        assert_eq!(a.target_type, "manual");
        assert_eq!(a.stretch_method, "mtf");
        assert_eq!(a.stretch_factor, 0.0);
        assert!(a.background_removal);
        assert!(!a.star_reduction && !a.color_calibration);
        assert_eq!(a.noise_reduction, 0.0);
        assert_eq!(a.contrast, 1.0);
        assert_eq!(a.bg_percent, Some(0.2));
        assert_eq!(a.sigma, Some(2.5));
        assert_eq!(a.green_removal, Some(lib.green_removal));
        assert_eq!(a.saturation, Some(lib.saturation));
    }

    #[test]
    fn an_invalid_recipe_is_refused_with_the_step_named() {
        let recipe: Recipe = serde_json::from_value(serde_json::json!({
            "version": 1,
            "steps": [
                { "op": "stretch", "algorithm": { "method": "arcsinh", "factor": 0.1 } },
                { "op": "gradient" }
            ]
        }))
        .unwrap();
        let err = recipe_fits_bytes(synthetic_fits(), recipe, None)
            .err()
            .unwrap();
        assert!(err.contains("step 1 (gradient)"), "{err}");
    }

    #[test]
    fn a_custom_recipe_is_summarised() {
        let recipe = Recipe::from_json(
            r#"{ "version": 1, "steps": [
                { "op": "gradient" },
                { "op": "stretch", "algorithm": { "method": "arcsinh", "factor": 0.1 } },
                { "op": "starReduction", "enabled": false },
                { "op": "denoise", "threshold": 3.5 },
                { "op": "curve", "points": [[0, 0], [0.5, 0.6], [1, 1]] }
            ] }"#,
        )
        .unwrap();
        let a = applied_from_recipe(&recipe, "manual");
        assert_eq!(a.stretch_method, "arcsinh");
        assert_eq!(a.stretch_factor, 0.1);
        assert!(a.background_removal);
        assert!(!a.star_reduction, "a disabled step is not applied");
        assert!((a.noise_reduction - 0.5).abs() < 1e-12);
        assert_eq!(a.saturation, None);
    }
}

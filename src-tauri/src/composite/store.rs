//! Making and re-rendering composites in a user's library.
//!
//! A composite is an image row like any other; what is particular is where
//! its bytes come from. Its stored file is the small [`Manifest`] JSON
//! (written into the caller's HoardFS volume like any upload), and its
//! picture is the Preview / Thumbnail variants of that file, rendered here
//! from the component FITS files. Serving, ETags, collections and
//! publishing therefore work on a composite without knowing it is one.
//!
//! Everything here is blocking: call it from `spawn_blocking`. Two rules
//! shape the code, both learned the hard way (a FITS reader that panicked
//! while the storage lock was held took storage down for every user):
//!
//! - The HoardFS lock is held only to fetch bytes and to write the result,
//!   never while FITS files are read or pixels are rendered.
//! - Reading and rendering run under `catch_unwind`.

use std::panic::{catch_unwind, AssertUnwindSafe};

use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;
use hoardfs_core::Quality;
use processinator::{Recipe, StepOp, View, RECIPE_VERSION};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use super::manifest::{Crop, Manifest, SourcePlane, SourceRef, Transform};
use super::palette::{self, Palette};
use super::prep::{self, Prep};
use super::render::{self, ChannelPlane};
use super::{align, grouping, is_composite, CONTENT_TYPE};
use crate::commands::hoardfs::resolve_hfs_path;
use crate::commands::images::fetch_owned_image;
use crate::crop::CropRect;
use crate::daemon::process::ProcessingPermit;
use crate::daemon::DaemonState;
use crate::db::models::{Image, ImageComponent, NewImage, NewImageComponent};
use crate::db::schema::images;
use crate::db::{repository, tenancy};
use crate::processing::{with_temp_fits, Jpeg};

/// The most channels a composite may have: stretchinator's `MAX_CHANNELS`.
pub const MAX_CHANNELS: usize = 8;

/// Key of [`Settings`] in a composite row's metadata.
pub const SETTINGS_KEY: &str = "composite";

#[derive(Debug)]
pub enum CompositeError {
    /// No such composite for this user.
    NotFound,
    /// The request cannot be carried out as asked; the text says why.
    Invalid(String),
    /// The per-channel preparation sent is not one that can be run.
    InvalidPrep(String),
    /// A component's FITS file is not reachable from this host.
    SourceUnavailable(String),
    Internal(String),
}

impl std::fmt::Display for CompositeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "not found"),
            Self::Invalid(m)
            | Self::InvalidPrep(m)
            | Self::SourceUnavailable(m)
            | Self::Internal(m) => write!(f, "{m}"),
        }
    }
}

fn internal(e: impl std::fmt::Display) -> CompositeError {
    CompositeError::Internal(e.to_string())
}

fn default_plane() -> String {
    "L".to_string()
}

/// One component of a composite to be made.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentSpec {
    pub image_id: String,
    /// Channel id it feeds (`H`, `O`, `S`, `R`, …).
    pub channel: String,
    /// Plane of the image: `L` (mono, the default), `R`, `G` or `B`.
    #[serde(default = "default_plane")]
    pub source_plane: String,
}

#[derive(Debug, Clone, Default)]
pub struct CreateOpts {
    /// `None`: the default for the channel set.
    pub palette: Option<Palette>,
    /// Made by the upload path, not by a person.
    pub auto: bool,
    /// What each channel is prepared with before the mix. `None`: the
    /// default ([`prep::default_prep`]); an empty map: nothing.
    pub prep: Option<Prep>,
}

/// How a composite is shown and who made it: `metadata.composite` on its
/// row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// The preset the view's colours are, `None` when they were set by hand.
    pub palette: Option<Palette>,
    /// The stretchinator view the picture was rendered with.
    pub view: View,
    /// Channel ids, in display order.
    pub channels: Vec<String>,
    /// Made by the upload path, not by a person.
    #[serde(default)]
    pub auto: bool,
    /// A person has set its look; automation no longer rewrites it.
    #[serde(default)]
    pub edited: bool,
    /// What each channel is prepared with before the mix (gradient
    /// removal, denoise), by channel id. A channel not named is mixed as
    /// loaded.
    #[serde(default, skip_serializing_if = "Prep::is_empty")]
    pub prep: Prep,
    /// The part of its components' frame the composite is, when it is not
    /// all of it. The manifest's `crop`, repeated here for what has the
    /// row and not the file (a plate solution arriving from a component).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered_at: Option<String>,
}

fn metadata_of(image: &Image) -> serde_json::Value {
    image
        .metadata
        .as_deref()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

/// A composite's stored settings.
pub fn settings_of(image: &Image) -> Option<Settings> {
    serde_json::from_value(metadata_of(image).get(SETTINGS_KEY)?.clone()).ok()
}

/// What is wrong with a view sent by a client, if anything. Processinator's
/// own checks (finite numbers, curves, ranges) plus the limits of
/// stretchinator's schema that it leaves to the caller.
pub fn check_view(view: &View) -> Result<(), String> {
    if view.channels.len() > MAX_CHANNELS {
        return Err(format!("a view has at most {MAX_CHANNELS} channels"));
    }
    for (i, channel) in view.channels.iter().enumerate() {
        if channel.id.is_empty() || channel.id.len() > 40 {
            return Err("a channel id is 1 to 40 characters".to_string());
        }
        if view.channels[..i].iter().any(|c| c.id == channel.id) {
            return Err(format!("channel {} is listed twice", channel.id));
        }
        if channel.color.iter().any(|c| !(0.0..=2.0).contains(c)) {
            return Err(format!("channel {} colour must be within 0..2", channel.id));
        }
    }
    Recipe {
        version: RECIPE_VERSION,
        name: None,
        autocrop: false,
        linked_normalization: false,
        steps: vec![StepOp::View {
            view: view.clone(),
            sigma: 3.0,
            shadow_rule: Default::default(),
        }
        .into()],
    }
    .validate()
    .map_err(|e| e.message)
}

/// A component with its row in hand.
struct Source {
    image: Image,
    channel: String,
    source_plane: String,
    hfs_path: String,
    blob_id: String,
    /// How its plane is brought onto the composite's grid. Identity until
    /// measured ([`align_planes`]) or read back ([`stored_transforms`]).
    transform: Transform,
}

fn source_of(image: Image, channel: &str, source_plane: &str) -> Result<Source, CompositeError> {
    let invalid = |why: &str| {
        CompositeError::Invalid(format!("image {} ({}) {why}", image.id, image.filename))
    };
    if is_composite(&image) {
        return Err(invalid("is a composite; a composite cannot be a component"));
    }
    if !crate::daemon::process::processable(&image) {
        return Err(invalid("has no FITS file"));
    }
    let (Some(hfs_path), Some(blob_id)) = (resolve_hfs_path(&image), image.blob_id.clone()) else {
        return Err(invalid("has no stored file yet"));
    };
    Ok(Source {
        image,
        channel: channel.to_string(),
        source_plane: source_plane.to_string(),
        hfs_path,
        blob_id,
        transform: Transform::Identity,
    })
}

/// Check a request's components and load their rows.
fn resolve_specs(
    conn: &mut SqliteConnection,
    user_id: &str,
    specs: &[ComponentSpec],
) -> Result<Vec<Source>, CompositeError> {
    let invalid = |m: String| Err(CompositeError::Invalid(m));
    if specs.len() < 2 {
        return invalid("a composite needs at least two channels".to_string());
    }
    if specs.len() > MAX_CHANNELS {
        return invalid(format!("a composite has at most {MAX_CHANNELS} channels"));
    }
    let mut sources: Vec<Source> = Vec::with_capacity(specs.len());
    for spec in specs {
        let channel = spec.channel.trim();
        if channel.is_empty() || channel.len() > 40 {
            return invalid("a channel id is 1 to 40 characters".to_string());
        }
        if !["L", "R", "G", "B"].contains(&spec.source_plane.as_str()) {
            return invalid(format!(
                "source plane {} is not one of L, R, G, B",
                spec.source_plane
            ));
        }
        if sources.iter().any(|s| s.channel == channel) {
            return invalid(format!("channel {channel} is given twice"));
        }
        // Someone else's image reads exactly like a missing one.
        let Some(image) = fetch_owned_image(conn, user_id, &spec.image_id).map_err(internal)?
        else {
            return invalid(format!("image {} not found", spec.image_id));
        };
        sources.push(source_of(image, channel, &spec.source_plane)?);
    }
    check_same_size(&sources)?;
    Ok(sources)
}

/// The components a composite already has, with their rows.
fn resolve_links(
    conn: &mut SqliteConnection,
    user_id: &str,
    links: &[ImageComponent],
) -> Result<Vec<Source>, CompositeError> {
    let mut sources = Vec::with_capacity(links.len());
    for link in links {
        let Some(image) = fetch_owned_image(conn, user_id, &link.component_id).map_err(internal)?
        else {
            continue;
        };
        sources.push(source_of(image, &link.channel, &link.source_plane)?);
    }
    if sources.is_empty() {
        return Err(CompositeError::Invalid(
            "this composite has no components left".to_string(),
        ));
    }
    Ok(sources)
}

/// Refuse early, from the headers, what rendering would refuse after
/// reading hundreds of megabytes. Sizes the headers do not give are left
/// to the renderer.
fn check_same_size(sources: &[Source]) -> Result<(), CompositeError> {
    let mut known: Option<(&Source, (u32, u32))> = None;
    for source in sources {
        let Some(size) = grouping::dimensions(&metadata_of(&source.image)) else {
            continue;
        };
        match known {
            Some((first, first_size)) if first_size != size => {
                return Err(CompositeError::Invalid(format!(
                    "{} is {}x{} and {} is {}x{}: the channels of a composite must be the same size",
                    first.image.filename, first_size.0, first_size.1,
                    source.image.filename, size.0, size.1
                )));
            }
            Some(_) => {}
            None => known = Some((source, size)),
        }
    }
    Ok(())
}

/// Fetch one component's FITS bytes and read its plane. The storage lock
/// is released before the file is parsed.
fn load_source(
    state: &DaemonState,
    rt: &Handle,
    volume: &str,
    source: &Source,
) -> Result<ChannelPlane, CompositeError> {
    let bytes = {
        let hfs = state
            .hoardfs
            .lock()
            .map_err(|_| internal("HoardFS lock poisoned"))?;
        rt.block_on(hfs.get_file(volume, &source.hfs_path))
            .map_err(|e| internal(format!("FITS fetch {}: {e}", source.hfs_path)))?
    };
    // Every FITS file begins with a "SIMPLE" card; anything else means the
    // original is an external reference this host cannot reach and HoardFS
    // answered with its cached JPEG.
    if !bytes.starts_with(b"SIMPLE") {
        return Err(CompositeError::SourceUnavailable(format!(
            "the original FITS file of {} isn't reachable from the server",
            source.image.filename
        )));
    }
    if let Some(problem) = crate::daemon::upload::fits_header_problem(&bytes) {
        return Err(CompositeError::Invalid(format!(
            "{} has a malformed FITS header: {problem}",
            source.image.filename
        )));
    }
    let (plane, channel) = (source.source_plane.clone(), source.channel.clone());
    let filename = source.image.filename.clone();
    catch_unwind(AssertUnwindSafe(|| {
        with_temp_fits(bytes, |path| render::load_plane(path, &plane, &channel))
    }))
    .map_err(|_| internal(format!("reading {filename} panicked")))?
    .map_err(|e| CompositeError::Invalid(format!("{filename}: {e}")))
}

/// Every component's plane, as its file has it.
fn load_sources(
    state: &DaemonState,
    rt: &Handle,
    user_id: &str,
    sources: &[Source],
) -> Result<Vec<ChannelPlane>, CompositeError> {
    let volume = tenancy::volume_name(user_id);
    sources
        .iter()
        .map(|source| load_source(state, rt, &volume, source))
        .collect()
}

/// Measure how each plane sits against the reference channel's, record
/// it on its source, move the plane into place, and cut every plane down
/// to the area they all cover when a move left a band without data
/// ([`align::common_area`]). Returns that area.
///
/// Stacks of one night are registered to within a pixel or two; this
/// takes out the rest, which would otherwise be a colour fringe on every
/// star. A plane with nothing to measure by stays where it is. Planes of
/// one file (the R, G, B of a colour stack) are in place by construction.
fn align_planes(
    sources: &mut [Source],
    planes: &mut [ChannelPlane],
) -> Result<Option<Crop>, CompositeError> {
    let anchor = sources.iter().position(|s| s.channel == "H").unwrap_or(0);
    let anchor_image = sources[anchor].image.id.clone();
    for index in 0..sources.len() {
        sources[index].transform = Transform::Identity;
        if index == anchor || sources[index].image.id == anchor_image {
            continue;
        }
        let transform = catch_unwind(AssertUnwindSafe(|| {
            align::measure(&planes[anchor], &planes[index])
        }))
        .map_err(|_| internal("measuring channel alignment panicked"))?;
        if transform != Transform::Identity {
            log::info!(
                "composite: {} channel sits {transform:?} from {}",
                sources[index].channel,
                sources[anchor].channel
            );
        }
        sources[index].transform = transform;
    }
    let transforms: Vec<Transform> = sources.iter().map(|s| s.transform).collect();
    let crop = planes
        .first()
        .and_then(|plane| align::common_area(plane.width, plane.height, &transforms));
    if let Some(crop) = crop {
        log::info!("composite: cropped to the area its channels share, {crop:?}");
    }
    place_planes(sources, planes, crop)?;
    Ok(crop)
}

/// Move each plane by its source's transform, then cut it down to `crop`.
fn place_planes(
    sources: &[Source],
    planes: &mut [ChannelPlane],
    crop: Option<Crop>,
) -> Result<(), CompositeError> {
    for (source, plane) in sources.iter().zip(planes.iter_mut()) {
        let transform = source.transform;
        catch_unwind(AssertUnwindSafe(|| align::apply(plane, transform)))
            .map_err(|_| internal("aligning a channel panicked"))?;
        if let Some(crop) = crop {
            align::crop(plane, crop).map_err(CompositeError::Invalid)?;
        }
    }
    Ok(())
}

/// Cut the placed planes to the owner's crop of the composite
/// (`crate::crop`, the composite row's `crop_rect`): a rectangle of the
/// composite's own frame, which is its components' after [`place_planes`]
/// has cut them to what they share. Before [`prepare_planes`], so the
/// gradient fit and everything after see only what was kept.
///
/// This is the composite's crop. A component's own crop is its picture
/// as a single stack and is not read here: the components must stay the
/// same size as each other.
fn crop_planes(planes: &mut [ChannelPlane], crop: Option<CropRect>) -> Result<(), CompositeError> {
    let Some(crop) = crop else {
        return Ok(());
    };
    let area = Crop {
        x: crop.x,
        y: crop.y,
        width: crop.w,
        height: crop.h,
    };
    for plane in planes.iter_mut() {
        align::crop(plane, area).map_err(|problem| {
            CompositeError::Invalid(format!("the composite's crop no longer fits: {problem}"))
        })?;
    }
    Ok(())
}

/// Run each plane's own steps on it (gradient removal, denoise): the last
/// thing done to a plane before it is mixed or sent to the editor.
fn prepare_planes(planes: &mut [ChannelPlane], prep: &Prep) -> Result<(), CompositeError> {
    for plane in planes.iter_mut() {
        let channel = plane.channel.clone();
        catch_unwind(AssertUnwindSafe(|| prep::apply(plane, prep)))
            .map_err(|_| internal(format!("preparing channel {channel} panicked")))?;
    }
    Ok(())
}

fn checked_prep(prep: Prep, channels: &[String]) -> Result<Prep, CompositeError> {
    prep::check(&prep, channels).map_err(CompositeError::InvalidPrep)?;
    Ok(prep)
}

/// A composite's manifest, as stored.
pub fn read_manifest(
    state: &DaemonState,
    rt: &Handle,
    user_id: &str,
    hfs_path: &str,
) -> Result<Manifest, CompositeError> {
    let volume = tenancy::volume_name(user_id);
    let bytes = {
        let hfs = state
            .hoardfs
            .lock()
            .map_err(|_| internal("HoardFS lock poisoned"))?;
        rt.block_on(hfs.get_file(&volume, hfs_path))
            .map_err(|e| internal(format!("manifest fetch {hfs_path}: {e}")))?
    };
    Manifest::from_bytes(&bytes).map_err(internal)
}

/// Give each source the transform the composite's manifest records for
/// it, and return the crop it records. They are measured when the
/// components are set and kept after that: a re-render, by a person or by
/// the live editor, moves nothing.
///
/// A source whose file has changed since (another blob) is not the plane
/// that was measured, and reads as identity; so does everything when the
/// manifest cannot be read, which is logged: the picture is then at worst
/// a pixel or two less sharp in colour, where failing would leave none.
fn stored_transforms(
    state: &DaemonState,
    rt: &Handle,
    user_id: &str,
    hfs_path: &str,
    sources: &mut [Source],
) -> Option<Crop> {
    let manifest = match read_manifest(state, rt, user_id, hfs_path) {
        Ok(manifest) => manifest,
        Err(e) => {
            log::warn!("composite {hfs_path}: rendering without its transforms: {e}");
            return None;
        }
    };
    for source in sources {
        source.transform = manifest
            .sources
            .iter()
            .find(|m| {
                m.image_id == source.image.id
                    && m.blob_id == source.blob_id
                    && m.planes.iter().any(|p| p.plane == source.source_plane)
            })
            .map(|m| m.transform)
            .unwrap_or_default();
    }
    manifest.crop
}

/// The planes of a composite, read from its components at full size, each
/// normalised on its own range, brought onto the composite's grid and
/// prepared: what a render mixes, and what the live editor is sent.
/// Prepared with `trial_prep` when one is given (the editor trying
/// settings before they are stored; refused as [`CompositeError::InvalidPrep`]
/// when it cannot be run), else with the stored steps. Blocking; the
/// caller holds the user's processing slot. HoardFS is locked only while
/// each file is fetched.
pub fn load_planes(
    state: &DaemonState,
    rt: &Handle,
    _permit: &ProcessingPermit,
    user_id: &str,
    composite_id: &str,
    trial_prep: Option<Prep>,
) -> Result<Vec<ChannelPlane>, CompositeError> {
    let (image, mut sources) = {
        let mut conn = state.db.get().map_err(internal)?;
        let image = fetch_owned_image(&mut conn, user_id, composite_id)
            .map_err(internal)?
            .filter(is_composite)
            .ok_or(CompositeError::NotFound)?;
        let links = repository::components_of(&mut conn, composite_id).map_err(internal)?;
        (image, resolve_links(&mut conn, user_id, &links)?)
    };
    check_same_size(&sources)?;
    // Before any file is read: a trial that cannot be run costs nothing.
    let prep = match trial_prep {
        Some(prep) => {
            let channels: Vec<String> = sources
                .iter()
                .map(|source| source.channel.clone())
                .collect();
            checked_prep(prep, &channels)?
        }
        None => settings_of(&image).map(|s| s.prep).unwrap_or_default(),
    };
    let crop = resolve_hfs_path(&image)
        .and_then(|hfs_path| stored_transforms(state, rt, user_id, &hfs_path, &mut sources));
    let mut planes = load_sources(state, rt, user_id, &sources)?;
    place_planes(&sources, &mut planes, crop)?;
    crop_planes(&mut planes, CropRect::of(&image))?;
    prepare_planes(&mut planes, &prep)?;
    Ok(planes)
}

/// Planes → preview + thumbnail JPEGs under `view`.
fn build_jpegs(planes: Vec<ChannelPlane>, view: &View) -> Result<(Jpeg, Jpeg), CompositeError> {
    catch_unwind(AssertUnwindSafe(|| render::render_jpegs(planes, view)))
        .map_err(|_| internal("composite render panicked"))?
        .map_err(CompositeError::Invalid)
}

/// Write the manifest (when given) and both variants; returns the blob id
/// of the composite's file.
fn write_files(
    state: &DaemonState,
    rt: &Handle,
    user_id: &str,
    hfs_path: &str,
    manifest: Option<&[u8]>,
    jpegs: &(Jpeg, Jpeg),
) -> Result<String, CompositeError> {
    let volume = tenancy::volume_name(user_id);
    let hfs = state
        .hoardfs
        .lock()
        .map_err(|_| internal("HoardFS lock poisoned"))?;
    tenancy::ensure_user_volume(&hfs, user_id).map_err(internal)?;
    if let Some(bytes) = manifest {
        // Plain put: the manifest is not an image, there is nothing for
        // the variant pipeline to generate from it.
        rt.block_on(hfs.put_file(&volume, hfs_path, bytes))
            .map_err(|e| internal(format!("put manifest {hfs_path}: {e}")))?;
    }
    for (quality, jpeg) in [(Quality::Preview, &jpegs.0), (Quality::Thumbnail, &jpegs.1)] {
        rt.block_on(hfs.add_variant(&volume, hfs_path, quality, &jpeg.0, "image/jpeg"))
            .map_err(|e| internal(format!("store variant of {hfs_path}: {e}")))?;
    }
    Ok(hfs
        .get_file_info(&volume, hfs_path)
        .map_err(internal)?
        .current_version
        .blob_id
        .to_string())
}

/// The component a composite takes its name, date and position from: the
/// H stack when there is one (the strongest line, usually the best
/// headers), else the first.
fn reference(sources: &[Source]) -> &Source {
    sources
        .iter()
        .find(|s| s.channel == "H")
        .unwrap_or(&sources[0])
}

/// Header fields a composite inherits from its reference component: what
/// names, dates and places it (the observation log reads the date), and
/// nothing that describes one filter or one file.
const INHERITED_KEYS: &[&str] = &[
    "OBJECT",
    "object_name",
    "DATE-OBS",
    "date_obs",
    "RA",
    "DEC",
    "ra",
    "dec",
    "OBJCTRA",
    "OBJCTDEC",
    "TELESCOP",
    "telescope",
    "INSTRUME",
    "instrument",
    "FOCALLEN",
    "focal_length",
    "XPIXSZ",
    "YPIXSZ",
    "XBINNING",
    "YBINNING",
    "NAXIS1",
    "NAXIS2",
    "image_width",
    "image_height",
    "SITELAT",
    "SITELONG",
];

/// Key of a composite's total exposure in its metadata, in seconds: what
/// the web app reads first when it adds up a session's integration time.
const INTEGRATION_KEY: &str = "total_integration_time";

/// Seconds of exposure behind a composite: frames x sub-exposure of each
/// component, added up. `None` when no component says.
fn integration_seconds(sources: &[Source]) -> Option<f64> {
    let total: f64 = sources
        .iter()
        .filter_map(|source| {
            let metadata = metadata_of(&source.image);
            let exposure =
                grouping::header_number(&metadata, &["EXPTIME", "EXPOSURE", "exposure"])?;
            let frames = grouping::header_number(
                &metadata,
                &["NCOMBINE", "STACKCNT", "IMGCOUNT", "stacked_frames"],
            )
            .unwrap_or(1.0);
            (exposure > 0.0 && frames > 0.0).then_some(exposure * frames)
        })
        .sum();
    (total > 0.0).then_some(total)
}

/// Key of a plate solution in image metadata (written by the solve route).
const PLATE_SOLVE_KEY: &str = "plate_solve";

/// The plate solution a composite can take over from its components: the
/// reference component's, else the first there is. A composite has the
/// pixel grid of its components (a cropped one a part of it: see
/// [`cropped_plate_solve`]), so their solution is its own; without one
/// the sky map would lose a target the moment its stacks are tucked under
/// the composite.
fn plate_solve_of(sources: &[Source]) -> Option<(serde_json::Value, Option<String>)> {
    let from = reference(sources);
    std::iter::once(from)
        .chain(sources.iter())
        .find_map(|source| {
            let solve = metadata_of(&source.image).get(PLATE_SOLVE_KEY)?.clone();
            (!solve.is_null()).then(|| (solve, source.image.location.clone()))
        })
}

/// A component was plate solved: give the solution to the composites it
/// feeds that have none. Returns how many took it.
pub fn share_plate_solve(conn: &mut SqliteConnection, component: &Image) -> QueryResult<usize> {
    let Some(solve) = metadata_of(component)
        .get(PLATE_SOLVE_KEY)
        .filter(|v| !v.is_null())
        .cloned()
    else {
        return Ok(0);
    };
    let mut shared = 0;
    for composite_id in repository::composites_of(conn, &component.id)? {
        let Some(composite) = images::table
            .find(&composite_id)
            .first::<Image>(conn)
            .optional()?
        else {
            continue;
        };
        let mut metadata = metadata_of(&composite);
        let Some(obj) = metadata.as_object_mut() else {
            continue;
        };
        if obj.get(PLATE_SOLVE_KEY).is_some_and(|v| !v.is_null()) {
            continue;
        }
        let crop = settings_of(&composite).and_then(|s| s.crop);
        obj.insert(PLATE_SOLVE_KEY.to_string(), solve_for(solve.clone(), crop));
        diesel::update(images::table.find(&composite_id))
            .set((
                images::metadata.eq(Some(metadata.to_string())),
                images::location.eq(component.location.clone()),
                images::updated_at.eq(chrono::Utc::now().naive_utc()),
            ))
            .execute(conn)?;
        shared += 1;
    }
    Ok(shared)
}

/// The stack a composite is plate solved through: its reference component
/// (the H channel's, else the first), the one [`reference`] picks among
/// loaded sources. A composite has no pixels of its own to solve.
pub fn reference_component(
    conn: &mut SqliteConnection,
    composite_id: &str,
) -> QueryResult<Option<Image>> {
    let components = repository::components_of(conn, composite_id)?;
    let Some(link) = components
        .iter()
        .find(|c| c.channel == "H")
        .or(components.first())
    else {
        return Ok(None);
    };
    images::table
        .find(&link.component_id)
        .first::<Image>(conn)
        .optional()
}

/// A composite was plate solved through `component`: the component's
/// solution becomes the composite's, fitted to its crop, in place of any
/// it had ([`share_plate_solve`] only fills an empty one). The composite's
/// object annotations go: they were placed by the old solution, and the
/// web app places them again from the new one. Returns the composite's
/// row, or None when the component has no solution or the composite is
/// gone.
pub fn take_plate_solve(
    conn: &mut SqliteConnection,
    composite_id: &str,
    component: &Image,
) -> QueryResult<Option<Image>> {
    let Some(solve) = metadata_of(component)
        .get(PLATE_SOLVE_KEY)
        .filter(|v| !v.is_null())
        .cloned()
    else {
        return Ok(None);
    };
    let Some(composite) = images::table
        .find(composite_id)
        .first::<Image>(conn)
        .optional()?
    else {
        return Ok(None);
    };
    let mut metadata = metadata_of(&composite);
    let Some(obj) = metadata.as_object_mut() else {
        return Ok(None);
    };
    let crop = settings_of(&composite).and_then(|s| s.crop);
    obj.insert(PLATE_SOLVE_KEY.to_string(), solve_for(solve, crop));
    diesel::update(images::table.find(composite_id))
        .set((
            images::metadata.eq(Some(metadata.to_string())),
            images::location.eq(component.location.clone()),
            images::annotations.eq(None::<String>),
            images::updated_at.eq(chrono::Utc::now().naive_utc()),
        ))
        .execute(conn)?;
    images::table
        .find(composite_id)
        .first::<Image>(conn)
        .optional()
}

fn manifest_for(composite_id: &str, sources: &[Source], crop: Option<Crop>) -> Manifest {
    Manifest::new(
        composite_id,
        sources
            .iter()
            .map(|s| SourceRef {
                image_id: s.image.id.clone(),
                blob_id: s.blob_id.clone(),
                planes: vec![SourcePlane {
                    plane: s.source_plane.clone(),
                    channel: s.channel.clone(),
                }],
                transform: s.transform,
            })
            .collect(),
    )
    .cropped(crop)
}

/// The size of the planes a composite is drawn from.
fn frame_of(planes: &[ChannelPlane]) -> (usize, usize) {
    planes
        .first()
        .map(|plane| (plane.width, plane.height))
        .unwrap_or_default()
}

/// Record the size of a composite's frame where a FITS header would have
/// it. A composite inherits these two from its reference component, which
/// is right until it is cropped.
fn set_frame_size(
    metadata: &mut serde_json::Map<String, serde_json::Value>,
    planes: (usize, usize),
) {
    metadata.insert("NAXIS1".to_string(), serde_json::json!(planes.0));
    metadata.insert("NAXIS2".to_string(), serde_json::json!(planes.1));
}

/// A component's plate solution as the solution of the composite cropped
/// out of its frame: the same sky, a smaller picture.
///
/// The frame size and field are the crop's. With a WCS the reference
/// pixel moves by the crop's corner (the WCS then holds for the cropped
/// picture exactly) and the centre is where the WCS puts the crop's
/// middle; without one the centre is left, at most half the crop off.
pub fn cropped_plate_solve(solve: &serde_json::Value, crop: Crop) -> serde_json::Value {
    let mut out = solve.clone();
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    let number = |v: Option<&serde_json::Value>| v.and_then(|v| v.as_f64());
    let full = (
        number(obj.get("image_width")),
        number(obj.get("image_height")),
    );
    let (w, h) = (f64::from(crop.width), f64::from(crop.height));
    // The field: by the pixel scale when there is one, else in proportion
    let scale = number(obj.get("pixel_scale")).filter(|s| *s > 0.0);
    for (key, size, whole) in [("width_deg", w, full.0), ("height_deg", h, full.1)] {
        let field = match (scale, number(obj.get(key)), whole) {
            (Some(scale), _, _) => Some(size * scale / 3600.0),
            (None, Some(field), Some(whole)) if whole > 0.0 => Some(field * size / whole),
            _ => None,
        };
        if let Some(field) = field {
            obj.insert(key.to_string(), serde_json::json!(field));
        }
    }
    obj.insert("image_width".to_string(), serde_json::json!(crop.width));
    obj.insert("image_height".to_string(), serde_json::json!(crop.height));

    // The crop's corner and middle in the WCS's pixel frame: rows count
    // from the top in the pictures drawn here, from the bottom in a FITS
    // file's own WCS.
    let top_left = obj
        .get("wcs")
        .and_then(|wcs| wcs.get("pixel_origin"))
        .and_then(|v| v.as_str())
        == Some("top-left");
    let corner_y = if top_left {
        Some(f64::from(crop.y))
    } else {
        full.1.map(|height| height - f64::from(crop.y) - h)
    };
    let pair = |v: Option<&serde_json::Value>| -> Option<(f64, f64)> {
        let list = v?.as_array()?;
        Some((list.first()?.as_f64()?, list.get(1)?.as_f64()?))
    };
    let wcs = obj.get("wcs").cloned().unwrap_or_default();
    let (Some(crpix), Some(corner_y)) = (pair(wcs.get("crpix")), corner_y) else {
        return out;
    };
    let corner = (f64::from(crop.x), corner_y);
    let moved = (crpix.0 - corner.0, crpix.1 - corner.1);
    if let Some(wcs) = obj.get_mut("wcs").and_then(|v| v.as_object_mut()) {
        wcs.insert("crpix".to_string(), serde_json::json!([moved.0, moved.1]));
    }
    let cd = wcs.get("cd").and_then(|cd| {
        let rows = cd.as_array()?;
        Some((pair(rows.first())?, pair(rows.get(1))?))
    });
    if let (Some(crval), Some(cd)) = (pair(wcs.get("crval")), cd) {
        // The middle of the cropped picture, from the reference pixel, on
        // the tangent plane (degrees east and north), then onto the sky.
        let (dx, dy) = (w / 2.0 - moved.0, h / 2.0 - moved.1);
        let xi = (cd.0 .0 * dx + cd.0 .1 * dy).to_radians();
        let eta = (cd.1 .0 * dx + cd.1 .1 * dy).to_radians();
        let (ra0, dec0) = (crval.0.to_radians(), crval.1.to_radians());
        let along = dec0.cos() - eta * dec0.sin();
        let ra = (ra0 + xi.atan2(along)).to_degrees().rem_euclid(360.0);
        let dec = (dec0.sin() + eta * dec0.cos())
            .atan2(along.hypot(xi))
            .to_degrees();
        obj.insert("center_ra".to_string(), serde_json::json!(ra));
        obj.insert("center_dec".to_string(), serde_json::json!(dec));
    }
    out
}

/// A component's plate solution as its composite's: as it is, or cropped.
fn solve_for(solve: serde_json::Value, crop: Option<Crop>) -> serde_json::Value {
    match crop {
        Some(crop) => cropped_plate_solve(&solve, crop),
        None => solve,
    }
}

/// A composite's title parts: the target's name, and the letters of its
/// palette (`SHO`) or, for hand-set colours, of its channels.
fn title_of(sources: &[Source], palette: Option<Palette>, channels: &[String]) -> (String, String) {
    let from = reference(sources);
    let name = grouping::target_name(&from.image.filename, &metadata_of(&from.image));
    let label = match palette {
        Some(palette) => palette.label(channels),
        None => channels.concat(),
    };
    (name, label)
}

fn describe(label: &str, channels: &[String]) -> String {
    format!("{label} composite of {}", channels.join(", "))
}

fn links_for(composite_id: &str, sources: &[Source]) -> Vec<NewImageComponent> {
    sources
        .iter()
        .enumerate()
        .map(|(position, s)| NewImageComponent {
            id: uuid::Uuid::new_v4().to_string(),
            composite_id: composite_id.to_string(),
            component_id: s.image.id.clone(),
            channel: s.channel.clone(),
            source_plane: s.source_plane.clone(),
            position: position as i32,
        })
        .collect()
}

/// The renditions of a composite were rewritten: cached digests are stale
/// and any signed record that references them must follow the bytes. Best
/// effort, as on the single-image processing path.
fn after_write(state: &DaemonState, composite_id: &str, blob_id: &str) {
    if let Err(e) = crate::share::records::on_variant_written(
        &state.db,
        &state.hoardfs,
        state.signer.as_deref(),
        blob_id,
        &crate::share::records::PUBLIC_RENDITIONS,
    ) {
        log::warn!("composite {composite_id}: digest invalidation after render failed: {e}");
    }
}

/// A name that is safe as one path segment.
fn path_segment(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "composite".to_string()
    } else {
        cleaned
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Make a composite of the caller's images and render it.
///
/// The caller holds the user's processing slot (`_permit`): rendering is
/// seconds of CPU and hundreds of megabytes per channel.
///
/// Nothing is written until the picture exists: a request that is refused,
/// or whose render fails, leaves no row and no file behind.
pub fn create(
    state: &DaemonState,
    rt: &Handle,
    _permit: &ProcessingPermit,
    user_id: &str,
    specs: &[ComponentSpec],
    opts: CreateOpts,
) -> Result<Image, CompositeError> {
    let mut sources = {
        let mut conn = state.db.get().map_err(internal)?;
        resolve_specs(&mut conn, user_id, specs)?
    };
    let channels: Vec<String> = sources.iter().map(|s| s.channel.clone()).collect();
    let palette = opts
        .palette
        .unwrap_or_else(|| palette::default_palette(&channels));
    let order = palette::ordered(&channels, palette);
    sources.sort_by_key(|s| order.iter().position(|c| *c == s.channel));
    let view = palette::default_view(&channels, palette);
    let prep = match opts.prep {
        Some(prep) => checked_prep(prep, &channels)?,
        None => prep::default_prep(&channels),
    };

    let mut planes = load_sources(state, rt, user_id, &sources)?;
    let crop = align_planes(&mut sources, &mut planes)?;
    let frame = frame_of(&planes);
    prepare_planes(&mut planes, &prep)?;
    let jpegs = build_jpegs(planes, &view)?;

    let id = uuid::Uuid::new_v4().to_string();
    let from = reference(&sources);
    let from_metadata = metadata_of(&from.image);
    let (name, label) = title_of(&sources, Some(palette), &order);
    let title = format!("{name} {label}");
    let hfs_path = format!(
        "/{}/{}__{id}.composite.json",
        chrono::Utc::now().format("%Y-%m"),
        path_segment(&title)
    );
    let manifest = manifest_for(&id, &sources, crop);
    manifest
        .validate()
        .map_err(|e| CompositeError::Invalid(e.to_string()))?;
    let blob_id = write_files(
        state,
        rt,
        user_id,
        &hfs_path,
        Some(&manifest.to_bytes()),
        &jpegs,
    )?;

    let mut metadata = serde_json::Map::new();
    if let Some(inherited) = from_metadata.as_object() {
        for key in INHERITED_KEYS {
            if let Some(value) = inherited.get(*key) {
                metadata.insert(key.to_string(), value.clone());
            }
        }
    }
    metadata.insert(
        "hoardfs".to_string(),
        serde_json::json!({ "hfs_path": hfs_path }),
    );
    if crop.is_some() {
        set_frame_size(&mut metadata, frame);
    }
    if let Some(seconds) = integration_seconds(&sources) {
        metadata.insert(INTEGRATION_KEY.to_string(), serde_json::json!(seconds));
    }
    let solved = plate_solve_of(&sources);
    if let Some((solve, _)) = &solved {
        metadata.insert(PLATE_SOLVE_KEY.to_string(), solve_for(solve.clone(), crop));
    }
    let settings = Settings {
        palette: Some(palette),
        view,
        channels: order.clone(),
        auto: opts.auto,
        edited: false,
        prep,
        crop,
        rendered_at: Some(now_rfc3339()),
    };
    metadata.insert(
        SETTINGS_KEY.to_string(),
        serde_json::to_value(&settings).map_err(internal)?,
    );

    let row = NewImage {
        id: id.clone(),
        user_id: user_id.to_string(),
        collection_id: None,
        filename: format!("{}.composite.json", path_segment(&title)),
        url: None,
        summary: from
            .image
            .summary
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or(Some(name)),
        description: Some(describe(&label, &order)),
        content_type: Some(CONTENT_TYPE.to_string()),
        favorite: false,
        tags: from.image.tags.clone(),
        visibility: Some("private".to_string()),
        location: solved
            .and_then(|(_, location)| location)
            .or_else(|| from.image.location.clone()),
        annotations: None,
        metadata: Some(serde_json::Value::Object(metadata).to_string()),
        thumbnail: None,
        fits_url: None,
        blob_id: Some(blob_id),
    };
    let links = links_for(&id, &sources);

    let mut conn = state.db.get().map_err(internal)?;
    conn.transaction::<Image, diesel::result::Error, _>(|conn| {
        let image = repository::create_image(conn, &row)?;
        for link in &links {
            repository::add_image_component(conn, link)?;
        }
        Ok(image)
    })
    .map_err(|e| {
        // The file is written and nothing refers to it: say so, it is the
        // only trace.
        log::error!("composite {id}: row insert failed after writing {hfs_path}: {e}");
        internal(e)
    })
}

/// The look to render a composite with.
#[derive(Debug, Clone)]
pub enum Look {
    /// What it was last rendered with (or the default, if nothing is stored).
    Stored,
    /// A preset, from its defaults.
    Palette(Palette),
    /// A view sent by the editor.
    View(View),
}

/// Render an existing composite again and replace its picture.
///
/// `prep` replaces what each channel is prepared with; `None` keeps what
/// is stored. `edited` records that a person chose this look (automation
/// then stops rewriting it); it is never cleared here. The caller holds
/// the user's processing slot.
#[allow(clippy::too_many_arguments)]
pub fn rerender(
    state: &DaemonState,
    rt: &Handle,
    permit: &ProcessingPermit,
    user_id: &str,
    composite_id: &str,
    look: Look,
    prep: Option<Prep>,
    edited: bool,
) -> Result<Image, CompositeError> {
    rerender_with(
        state,
        rt,
        permit,
        user_id,
        composite_id,
        look,
        prep,
        edited,
        None,
    )
}

/// Set or clear the owner's crop of a composite (`crate::crop`) and draw
/// it again with the look and preparation it has. `crop` is in the
/// composite's own frame and already checked against it
/// (`crate::crop::frame_of`); `None` clears. Cropping is not a choice of
/// look: the composite is not marked as edited by it. The picture is
/// drawn before anything is stored. The caller holds the user's
/// processing slot.
pub fn set_crop(
    state: &DaemonState,
    rt: &Handle,
    permit: &ProcessingPermit,
    user_id: &str,
    composite_id: &str,
    crop: Option<CropRect>,
) -> Result<Image, CompositeError> {
    rerender_with(
        state,
        rt,
        permit,
        user_id,
        composite_id,
        Look::Stored,
        None,
        false,
        Some(crop),
    )
}

/// [`rerender`], drawn with the owner's crop `new_crop` and storing it
/// when one is given (`Some(None)` clears it), else with the crop the
/// composite has.
#[allow(clippy::too_many_arguments)]
fn rerender_with(
    state: &DaemonState,
    rt: &Handle,
    _permit: &ProcessingPermit,
    user_id: &str,
    composite_id: &str,
    look: Look,
    prep: Option<Prep>,
    edited: bool,
    new_crop: Option<Option<CropRect>>,
) -> Result<Image, CompositeError> {
    let (image, mut sources) = {
        let mut conn = state.db.get().map_err(internal)?;
        let image = fetch_owned_image(&mut conn, user_id, composite_id)
            .map_err(internal)?
            .filter(is_composite)
            .ok_or(CompositeError::NotFound)?;
        let links = repository::components_of(&mut conn, composite_id).map_err(internal)?;
        let sources = resolve_links(&mut conn, user_id, &links)?;
        (image, sources)
    };
    let hfs_path = resolve_hfs_path(&image)
        .ok_or_else(|| internal(format!("composite {composite_id} has no stored file")))?;
    let channels: Vec<String> = sources.iter().map(|s| s.channel.clone()).collect();
    let stored = settings_of(&image);

    let (view, palette) = match look {
        Look::View(view) => {
            check_view(&view).map_err(CompositeError::Invalid)?;
            let palette = palette::matching(&view, &channels);
            (view, palette)
        }
        Look::Palette(palette) => (palette::default_view(&channels, palette), Some(palette)),
        Look::Stored => match &stored {
            Some(settings) => (settings.view.clone(), settings.palette),
            None => {
                let palette = palette::default_palette(&channels);
                (palette::default_view(&channels, palette), Some(palette))
            }
        },
    };

    let prep = match prep {
        Some(prep) => checked_prep(prep, &channels)?,
        None => stored.as_ref().map(|s| s.prep.clone()).unwrap_or_default(),
    };

    // The manifest is not rewritten here, so the planes go where it says
    // and are cut as it says.
    let crop = stored_transforms(state, rt, user_id, &hfs_path, &mut sources);
    let owner_crop = new_crop.unwrap_or_else(|| CropRect::of(&image));
    let mut planes = load_sources(state, rt, user_id, &sources)?;
    place_planes(&sources, &mut planes, crop)?;
    crop_planes(&mut planes, owner_crop)?;
    prepare_planes(&mut planes, &prep)?;
    let jpegs = build_jpegs(planes, &view)?;
    let blob_id = write_files(state, rt, user_id, &hfs_path, None, &jpegs)?;

    let settings = Settings {
        palette,
        view,
        channels,
        auto: stored.as_ref().is_some_and(|s| s.auto),
        edited: edited || stored.as_ref().is_some_and(|s| s.edited),
        prep,
        crop,
        rendered_at: Some(now_rfc3339()),
    };
    let mut metadata = metadata_of(&image);
    if let Some(obj) = metadata.as_object_mut() {
        obj.insert(
            SETTINGS_KEY.to_string(),
            serde_json::to_value(&settings).map_err(internal)?,
        );
    }
    let updated = {
        use crate::db::schema::images;
        let mut conn = state.db.get().map_err(internal)?;
        // Bumping updated_at busts the versioned preview URLs and the
        // variant ETag.
        diesel::update(images::table.find(composite_id))
            .set((
                images::metadata.eq(Some(metadata.to_string())),
                images::blob_id.eq(Some(&blob_id)),
                // What the picture was just drawn with
                images::crop_rect.eq(owner_crop.map(CropRect::to_stored)),
                images::updated_at.eq(chrono::Utc::now().naive_utc()),
            ))
            .execute(&mut conn)
            .map_err(internal)?;
        images::table
            .find(composite_id)
            .first::<Image>(&mut conn)
            .map_err(internal)?
    };

    after_write(state, composite_id, &blob_id);
    Ok(updated)
}

/// Give an existing composite a new set of components and render it.
///
/// This is how automation extends a composite when another filter of the
/// same target arrives, or swaps in a newer stack of a filter it already
/// has. What happens to the look depends on who set it:
///
/// - Nobody has edited it: it gets the default palette, view and
///   preparation of its new channel set (an HOO that gains S becomes an
///   SHO).
/// - A person has: their view and each channel's preparation are kept as
///   they are. A channel that is new is added with its default colour and
///   the default preparation; nothing they set is touched.
///
/// The manifest changes, so the composite's content hash does; so may the
/// transforms in it, which are measured again here. The caller holds the
/// user's processing slot.
pub fn set_components(
    state: &DaemonState,
    rt: &Handle,
    _permit: &ProcessingPermit,
    user_id: &str,
    composite_id: &str,
    specs: &[ComponentSpec],
) -> Result<Image, CompositeError> {
    let (image, mut sources) = {
        let mut conn = state.db.get().map_err(internal)?;
        let image = fetch_owned_image(&mut conn, user_id, composite_id)
            .map_err(internal)?
            .filter(is_composite)
            .ok_or(CompositeError::NotFound)?;
        let sources = resolve_specs(&mut conn, user_id, specs)?;
        (image, sources)
    };
    let hfs_path = resolve_hfs_path(&image)
        .ok_or_else(|| internal(format!("composite {composite_id} has no stored file")))?;
    let channels: Vec<String> = sources.iter().map(|s| s.channel.clone()).collect();
    let stored = settings_of(&image);
    let fresh = palette::default_palette(&channels);

    let (view, palette) = match &stored {
        Some(settings) if settings.edited => {
            let mut view = settings.view.clone();
            view.channels.retain(|c| channels.contains(&c.id));
            for (index, id) in palette::ordered(&channels, fresh).iter().enumerate() {
                if !view.channels.iter().any(|c| c.id == *id) {
                    view.channels.push(palette::channel_view(fresh, id, index));
                }
            }
            let palette = palette::matching(&view, &channels);
            (view, palette)
        }
        _ => (palette::default_view(&channels, fresh), Some(fresh)),
    };
    let prep = match &stored {
        Some(settings) if settings.edited => prep::carried_over(&settings.prep, &channels),
        _ => prep::default_prep(&channels),
    };
    // Components in the order the view lists its channels.
    sources.sort_by_key(|s| view.channels.iter().position(|c| c.id == s.channel));
    let order: Vec<String> = sources.iter().map(|s| s.channel.clone()).collect();

    // Measured afresh for the whole set: the reference channel may be the
    // one that changed, and a measurement repeated on unchanged planes
    // gives what it gave.
    let mut planes = load_sources(state, rt, user_id, &sources)?;
    let crop = align_planes(&mut sources, &mut planes)?;
    let frame = frame_of(&planes);
    // The owner's crop is a rectangle of the composite's frame. While
    // that frame is the one it was chosen on (the same size, cut out of
    // the components at the same place) it still means the same pixels
    // and is kept; on any other frame it is dropped, not guessed at.
    let owner_crop = CropRect::of(&image).filter(|_| {
        crop == stored.as_ref().and_then(|s| s.crop)
            && crate::crop::frame_of(&image) == Some((frame.0 as u32, frame.1 as u32))
    });
    if owner_crop.is_none() && image.crop_rect.is_some() {
        log::info!(
            "composite {composite_id}: its frame changed ({} x {} now), the owner's crop is dropped",
            frame.0,
            frame.1
        );
    }
    crop_planes(&mut planes, owner_crop)?;
    prepare_planes(&mut planes, &prep)?;
    let jpegs = build_jpegs(planes, &view)?;
    let manifest = manifest_for(composite_id, &sources, crop);
    manifest
        .validate()
        .map_err(|e| CompositeError::Invalid(e.to_string()))?;
    let blob_id = write_files(
        state,
        rt,
        user_id,
        &hfs_path,
        Some(&manifest.to_bytes()),
        &jpegs,
    )?;

    let (name, label) = title_of(&sources, palette, &order);
    let filename = format!(
        "{}.composite.json",
        path_segment(&format!("{name} {label}"))
    );
    // The description is the owner's to edit: replace it only while it is
    // still the one written here.
    let description = match image.description.as_deref() {
        Some(text) if !text.contains(" composite of ") => image.description.clone(),
        _ => Some(describe(&label, &order)),
    };
    let settings = Settings {
        palette,
        view,
        channels: order,
        auto: stored.as_ref().is_some_and(|s| s.auto),
        edited: stored.as_ref().is_some_and(|s| s.edited),
        prep,
        crop,
        rendered_at: Some(now_rfc3339()),
    };
    let cropped_before = stored.as_ref().and_then(|s| s.crop);
    let mut metadata = metadata_of(&image);
    let mut moved = false;
    if let Some(obj) = metadata.as_object_mut() {
        obj.insert(
            SETTINGS_KEY.to_string(),
            serde_json::to_value(&settings).map_err(internal)?,
        );
        // The frame is another size than it was, or was already not its
        // components': say what it is now, and fit the plate solution to
        // it again from a component's.
        if crop.is_some() || cropped_before.is_some() {
            set_frame_size(obj, frame);
        }
        if crop != cropped_before {
            if let Some((solve, _)) = plate_solve_of(&sources) {
                obj.insert(PLATE_SOLVE_KEY.to_string(), solve_for(solve, crop));
            }
        }
        // The frame moved, so the pixel places of its objects are another
        // frame's: drop them, and the web app places them again
        moved = crop != cropped_before;
        match integration_seconds(&sources) {
            Some(seconds) => obj.insert(INTEGRATION_KEY.to_string(), serde_json::json!(seconds)),
            None => obj.remove(INTEGRATION_KEY),
        };
    }
    let links = links_for(composite_id, &sources);

    let updated = {
        use crate::db::schema::images;
        let mut conn = state.db.get().map_err(internal)?;
        conn.transaction::<Image, diesel::result::Error, _>(|conn| {
            repository::clear_image_components(conn, composite_id)?;
            for link in &links {
                repository::add_image_component(conn, link)?;
            }
            diesel::update(images::table.find(composite_id))
                .set((
                    images::metadata.eq(Some(metadata.to_string())),
                    images::blob_id.eq(Some(&blob_id)),
                    images::filename.eq(&filename),
                    images::description.eq(&description),
                    images::crop_rect.eq(owner_crop.map(CropRect::to_stored)),
                    images::updated_at.eq(chrono::Utc::now().naive_utc()),
                ))
                .execute(conn)?;
            if moved {
                diesel::update(images::table.find(composite_id))
                    .set(images::annotations.eq(None::<String>))
                    .execute(conn)?;
            }
            images::table.find(composite_id).first::<Image>(conn)
        })
        .map_err(internal)?
    };
    after_write(state, composite_id, &blob_id);
    Ok(updated)
}

/// Measure how a composite's channels sit against each other again, and
/// render it: for a composite whose stacks were measured by an earlier,
/// shorter-sighted version of [`align`], or one whose owner sees fringes.
/// Its components, look and preparation are what they were (see
/// [`set_components`], which this is with the components unchanged). The
/// caller holds the user's processing slot.
pub fn realign(
    state: &DaemonState,
    rt: &Handle,
    permit: &ProcessingPermit,
    user_id: &str,
    composite_id: &str,
) -> Result<Image, CompositeError> {
    let specs: Vec<ComponentSpec> = {
        let mut conn = state.db.get().map_err(internal)?;
        fetch_owned_image(&mut conn, user_id, composite_id)
            .map_err(internal)?
            .filter(is_composite)
            .ok_or(CompositeError::NotFound)?;
        repository::components_of(&mut conn, composite_id)
            .map_err(internal)?
            .into_iter()
            .map(|link| ComponentSpec {
                image_id: link.component_id,
                channel: link.channel,
                source_plane: link.source_plane,
            })
            .collect()
    };
    set_components(state, rt, permit, user_id, composite_id, &specs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, within: f64) -> bool {
        (a - b).abs() < within
    }

    /// A 6000 x 4000 frame at 3.6 arcsec a pixel (0.001 degrees), north
    /// up and east left, in the top-left pixel frame the daemon's solver
    /// writes.
    fn solve() -> serde_json::Value {
        serde_json::json!({
            "success": true,
            "center_ra": 60.0,
            "center_dec": 36.0,
            "pixel_scale": 3.6,
            "rotation": 0.0,
            "width_deg": 6.0,
            "height_deg": 4.0,
            "image_width": 6000,
            "image_height": 4000,
            "solver": "tetra3",
            "wcs": {
                "crpix": [3000.0, 2000.0],
                "crval": [60.0, 36.0],
                "cd": [[-0.001, 0.0], [0.0, -0.001]],
                "pixel_origin": "top-left"
            }
        })
    }

    #[test]
    fn a_cropped_composite_keeps_the_sky_of_its_component() {
        // The left 58 columns and bottom 10 rows gone
        let crop = Crop {
            x: 58,
            y: 0,
            width: 5942,
            height: 3990,
        };
        let cropped = cropped_plate_solve(&solve(), crop);
        assert_eq!(cropped["image_width"], 5942);
        assert_eq!(cropped["image_height"], 3990);
        assert!(close(cropped["width_deg"].as_f64().unwrap(), 5.942, 1e-9));
        assert!(close(cropped["height_deg"].as_f64().unwrap(), 3.990, 1e-9));
        // The same pixel of sky is the reference, 58 columns nearer the edge
        assert_eq!(cropped["wcs"]["crpix"], serde_json::json!([2942.0, 2000.0]));
        assert_eq!(cropped["wcs"]["crval"], solve()["wcs"]["crval"]);
        assert_eq!(cropped["wcs"]["cd"], solve()["wcs"]["cd"]);
        // The middle moved 29 px right (west: RA falls) and 5 px up (north)
        let (ra, dec) = (
            cropped["center_ra"].as_f64().unwrap(),
            cropped["center_dec"].as_f64().unwrap(),
        );
        let west = 29.0 * 0.001 / 36f64.to_radians().cos();
        assert!(close(ra, 60.0 - west, 1e-4), "{ra}");
        assert!(close(dec, 36.0 + 0.005, 1e-4), "{dec}");
        // What it does not touch is as it was
        for key in ["pixel_scale", "rotation", "solver", "success"] {
            assert_eq!(cropped[key], solve()[key], "{key}");
        }
    }

    #[test]
    fn a_solution_in_a_fits_frame_counts_rows_from_the_bottom() {
        let mut fits = solve();
        fits["wcs"].as_object_mut().unwrap().remove("pixel_origin");
        // The bottom 10 rows gone: in a frame counted from the bottom the
        // reference pixel is 10 rows lower
        let crop = Crop {
            x: 0,
            y: 0,
            width: 6000,
            height: 3990,
        };
        let cropped = cropped_plate_solve(&fits, crop);
        assert_eq!(cropped["wcs"]["crpix"], serde_json::json!([3000.0, 1990.0]));
    }

    #[test]
    fn a_solution_without_a_wcs_gets_the_size_and_field_only() {
        let mut bare = solve();
        bare.as_object_mut().unwrap().remove("wcs");
        let crop = Crop {
            x: 58,
            y: 0,
            width: 5942,
            height: 3990,
        };
        let cropped = cropped_plate_solve(&bare, crop);
        assert_eq!(cropped["image_width"], 5942);
        assert!(close(cropped["width_deg"].as_f64().unwrap(), 5.942, 1e-9));
        assert_eq!(cropped["center_ra"], 60.0);
        assert_eq!(cropped["center_dec"], 36.0);
        // Without a pixel scale the field shrinks in proportion
        bare.as_object_mut().unwrap().remove("pixel_scale");
        let cropped = cropped_plate_solve(&bare, crop);
        assert!(close(cropped["width_deg"].as_f64().unwrap(), 5.942, 1e-9));
        assert!(close(cropped["height_deg"].as_f64().unwrap(), 3.990, 1e-9));
    }
}

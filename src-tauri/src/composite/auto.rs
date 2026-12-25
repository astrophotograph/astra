//! Automatic composites: when the stored images include two or more
//! filter stacks of one target from one night, they get a composite
//! without anyone asking.
//!
//! A **set** is the caller's visible FITS images that share an observing
//! night, a target, a pixel size and a filter family, one image per
//! channel (the newest, when a filter was stacked again later in the
//! night). Narrowband filters (H, O, S) make a set from two channels up; R,
//! G and B planes of an OSC stack only when all three are there.
//!
//! This runs off the upload path, which is why it is careful:
//!
//! - [`on_image_stored`] returns at once. Grouping and rendering happen in
//!   a task of their own, after the upload has been answered, and nothing
//!   that goes wrong here can fail an upload.
//! - Rendering takes the user's processing slot and waits for it (without
//!   holding a thread) when it is busy.
//! - A person's choices win. A composite they have edited keeps its look
//!   when a channel is added. One they deleted is not made again: its
//!   former components are marked ([`DISMISSED_KEY`]), and a set with a
//!   marked member is left alone.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime};
use diesel::prelude::*;
use serde::Serialize;
use tokio::runtime::Handle;

use super::store::{self, ComponentSpec, CompositeError, CreateOpts};
use super::{grouping, is_composite, CONTENT_TYPE};
use crate::daemon::process::ProcessingPermit;
use crate::daemon::session_log::{session_date_of, SESSION_TEMPLATE};
use crate::daemon::DaemonState;
use crate::db::models::{Image, ImageComponent, NewCollectionImage};
use crate::db::repository;

/// Metadata flag on an image that fed an automatic composite its owner
/// deleted: "do not make one from this again".
pub const DISMISSED_KEY: &str = "composite_dismissed";

/// How long a queued automatic render waits for the user's processing
/// slot before giving up (the backfill pass picks it up later).
const SLOT_WAIT: Duration = Duration::from_secs(15 * 60);
const SLOT_POLL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    Narrowband,
    Rgb,
}

fn family_of(role: &str) -> Option<Family> {
    match role {
        "H" | "O" | "S" => Some(Family::Narrowband),
        "R" | "G" | "B" => Some(Family::Rgb),
        // Luminance needs a different mix (LRGB); not combined on its own.
        _ => None,
    }
}

/// A set of images that belong in one composite.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedSet {
    pub target_key: String,
    pub target_name: String,
    pub session_date: NaiveDate,
    /// Channel ids, sorted.
    pub channels: Vec<String>,
    /// One image per channel: the newest of that filter.
    pub components: Vec<PlannedComponent>,
    /// Every image of the set, older stacks of a filter included.
    #[serde(skip)]
    pub all_image_ids: Vec<String>,
    /// A member fed an automatic composite that was deleted.
    pub dismissed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedComponent {
    pub image_id: String,
    pub channel: String,
}

impl PlannedSet {
    fn specs(&self) -> Vec<ComponentSpec> {
        self.components
            .iter()
            .map(|c| ComponentSpec {
                image_id: c.image_id.clone(),
                channel: c.channel.clone(),
                source_plane: "L".to_string(),
            })
            .collect()
    }
}

struct Candidate {
    id: String,
    created_at: NaiveDateTime,
    role: String,
    name: String,
    dismissed: bool,
}

type GroupKey = (NaiveDate, String, (u32, u32), Family);

/// Every set in a user's library, in night / target order.
pub fn sets(conn: &mut SqliteConnection, user_id: &str) -> QueryResult<Vec<PlannedSet>> {
    use crate::db::schema::images;
    // Only what grouping needs: rows can carry a large legacy thumbnail.
    let rows: Vec<(
        String,
        String,
        Option<String>,
        NaiveDateTime,
        Option<String>,
    )> = images::table
        .filter(images::user_id.eq(user_id))
        .filter(images::hidden.eq(false))
        .filter(images::blob_id.is_not_null())
        .select((
            images::id,
            images::filename,
            images::metadata,
            images::created_at,
            images::content_type,
        ))
        .load(conn)?;

    let mut groups: BTreeMap<GroupKey, Vec<Candidate>> = BTreeMap::new();
    for (id, filename, metadata, created_at, content_type) in rows {
        if content_type.as_deref() == Some(CONTENT_TYPE) {
            continue;
        }
        let lower = filename.to_ascii_lowercase();
        let fits = [".fit", ".fits", ".fts"].iter().any(|e| lower.ends_with(e))
            || content_type
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains("fits"));
        if !fits {
            continue;
        }
        let Some(metadata) = metadata
            .as_deref()
            .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        else {
            continue;
        };
        let (Some(role), Some(key), Some(size), Some(date)) = (
            grouping::channel_role(&filename, &metadata),
            grouping::target_key(&filename, &metadata),
            grouping::dimensions(&metadata),
            session_date_of(&metadata),
        ) else {
            continue;
        };
        let Some(family) = family_of(&role) else {
            continue;
        };
        groups
            .entry((date, key, size, family))
            .or_default()
            .push(Candidate {
                name: grouping::target_name(&filename, &metadata),
                dismissed: metadata.get(DISMISSED_KEY).and_then(|v| v.as_bool()) == Some(true),
                id,
                created_at,
                role,
            });
    }

    let mut out = Vec::new();
    for ((session_date, target_key, _size, family), mut members) in groups {
        // Newest first, so the first of each role is the one to use.
        members.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        let mut components: Vec<PlannedComponent> = Vec::new();
        for member in &members {
            if !components.iter().any(|c| c.channel == member.role) {
                components.push(PlannedComponent {
                    image_id: member.id.clone(),
                    channel: member.role.clone(),
                });
            }
        }
        let enough = match family {
            Family::Narrowband => components.len() >= 2,
            Family::Rgb => components.len() == 3,
        };
        if !enough {
            continue;
        }
        components.sort_by(|a, b| a.channel.cmp(&b.channel));
        out.push(PlannedSet {
            target_name: members[0].name.clone(),
            channels: components.iter().map(|c| c.channel.clone()).collect(),
            dismissed: members.iter().any(|m| m.dismissed),
            all_image_ids: members.iter().map(|m| m.id.clone()).collect(),
            components,
            session_date,
            target_key,
        });
    }
    Ok(out)
}

/// The automatic composite a set already has, with its component links.
fn existing_auto(
    conn: &mut SqliteConnection,
    user_id: &str,
    set: &PlannedSet,
) -> Result<Option<(Image, Vec<ImageComponent>)>, String> {
    let mut seen: Vec<String> = Vec::new();
    let mut found: Vec<Image> = Vec::new();
    for image_id in &set.all_image_ids {
        for composite_id in repository::composites_of(conn, image_id).map_err(|e| e.to_string())? {
            if seen.contains(&composite_id) {
                continue;
            }
            seen.push(composite_id.clone());
            let Some(image) =
                crate::commands::images::fetch_owned_image(conn, user_id, &composite_id)?
            else {
                continue;
            };
            if is_composite(&image) && store::settings_of(&image).is_some_and(|s| s.auto) {
                found.push(image);
            }
        }
    }
    // The oldest, should there ever be two.
    found.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    let Some(image) = found.into_iter().next() else {
        return Ok(None);
    };
    let links = repository::components_of(conn, &image.id).map_err(|e| e.to_string())?;
    Ok(Some((image, links)))
}

/// What a set needs done.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Need {
    Create,
    Update(String),
    /// It has its composite and the composite has these components.
    Nothing(String),
    Dismissed,
}

fn need_of(conn: &mut SqliteConnection, user_id: &str, set: &PlannedSet) -> Result<Need, String> {
    Ok(match existing_auto(conn, user_id, set)? {
        Some((image, links)) => {
            let mut have: Vec<(String, String)> = links
                .into_iter()
                .map(|l| (l.channel, l.component_id))
                .collect();
            have.sort();
            let mut want: Vec<(String, String)> = set
                .components
                .iter()
                .map(|c| (c.channel.clone(), c.image_id.clone()))
                .collect();
            want.sort();
            if have == want {
                Need::Nothing(image.id)
            } else {
                Need::Update(image.id)
            }
        }
        None if set.dismissed => Need::Dismissed,
        None => Need::Create,
    })
}

/// What an automatic pass did about one set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The image is in no set (no filter role, alone, wrong family, …).
    NoSet,
    /// A member's automatic composite was deleted by its owner.
    Dismissed,
    UpToDate(String),
    Created(String),
    Updated(String),
}

/// Put a composite into every observation-log session that holds all of
/// its components, so a night shows the colour picture beside (and, once
/// components are tucked away, instead of) the stacks it came from.
fn file_beside_components(
    conn: &mut SqliteConnection,
    user_id: &str,
    composite_id: &str,
    set: &PlannedSet,
) -> Result<(), String> {
    use crate::db::schema::collections;
    let Some(first) = set.components.first() else {
        return Ok(());
    };
    for collection_id in
        repository::get_image_collection_ids(conn, &first.image_id).map_err(|e| e.to_string())?
    {
        let is_session: i64 = collections::table
            .filter(collections::id.eq(&collection_id))
            .filter(collections::user_id.eq(user_id))
            .filter(collections::template.eq(SESSION_TEMPLATE))
            .count()
            .get_result(conn)
            .map_err(|e| e.to_string())?;
        if is_session == 0 {
            continue;
        }
        let mut holds_all = true;
        for component in &set.components {
            if !repository::is_image_in_collection(conn, &collection_id, &component.image_id)
                .map_err(|e| e.to_string())?
            {
                holds_all = false;
                break;
            }
        }
        if !holds_all
            || repository::is_image_in_collection(conn, &collection_id, composite_id)
                .map_err(|e| e.to_string())?
        {
            continue;
        }
        repository::add_image_to_collection(
            conn,
            &NewCollectionImage {
                id: uuid::Uuid::new_v4().to_string(),
                collection_id,
                image_id: composite_id.to_string(),
            },
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Bring one set's automatic composite up to date. Blocking; the caller
/// holds the user's processing slot.
pub fn apply(
    state: &DaemonState,
    rt: &Handle,
    permit: &ProcessingPermit,
    user_id: &str,
    set: &PlannedSet,
) -> Result<Outcome, CompositeError> {
    let internal = CompositeError::Internal;
    let need = {
        let mut conn = state.db.get().map_err(|e| internal(e.to_string()))?;
        need_of(&mut conn, user_id, set).map_err(internal)?
    };
    let (composite_id, outcome) = match need {
        Need::Dismissed => return Ok(Outcome::Dismissed),
        Need::Nothing(id) => (id.clone(), Outcome::UpToDate(id)),
        Need::Create => {
            let image = store::create(
                state,
                rt,
                permit,
                user_id,
                &set.specs(),
                CreateOpts {
                    palette: None,
                    auto: true,
                    prep: None,
                },
            )?;
            (image.id.clone(), Outcome::Created(image.id))
        }
        Need::Update(id) => {
            store::set_components(state, rt, permit, user_id, &id, &set.specs())?;
            (id.clone(), Outcome::Updated(id))
        }
    };
    let mut conn = state.db.get().map_err(|e| internal(e.to_string()))?;
    if let Err(e) = file_beside_components(&mut conn, user_id, &composite_id, set) {
        log::warn!("composite {composite_id}: filing into the session failed: {e}");
    }
    Ok(outcome)
}

/// The set `image_id` belongs to, if any.
fn set_of(
    conn: &mut SqliteConnection,
    user_id: &str,
    image_id: &str,
) -> Result<Option<PlannedSet>, String> {
    Ok(sets(conn, user_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|set| set.all_image_ids.iter().any(|id| id == image_id)))
}

/// Do what a newly stored image calls for. Blocking; the caller holds the
/// user's processing slot.
pub fn run(
    state: &DaemonState,
    rt: &Handle,
    permit: &ProcessingPermit,
    user_id: &str,
    image_id: &str,
) -> Result<Outcome, CompositeError> {
    let set = {
        let mut conn = state
            .db
            .get()
            .map_err(|e| CompositeError::Internal(e.to_string()))?;
        set_of(&mut conn, user_id, image_id).map_err(CompositeError::Internal)?
    };
    match set {
        Some(set) => apply(state, rt, permit, user_id, &set),
        None => Ok(Outcome::NoSet),
    }
}

/// What a backfill pass would do about one set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlannedAction {
    /// The set has no automatic composite.
    Create,
    /// Its composite is behind the set (a channel or a newer stack missing).
    Update,
}

/// A set whose automatic composite is missing or behind.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Planned {
    /// Names the set in a request: the id of one of its component images.
    pub key: String,
    pub action: PlannedAction,
    /// The palette the composite gets (or keeps being offered) by default.
    pub palette: super::Palette,
    #[serde(flatten)]
    pub set: PlannedSet,
}

/// Every set of a library that a backfill would act on, oldest night
/// first: sets without their automatic composite, and sets whose composite
/// lacks a channel or a newer stack. Sets a user dismissed are left out.
pub fn plan(conn: &mut SqliteConnection, user_id: &str) -> Result<Vec<Planned>, String> {
    let mut planned = Vec::new();
    for set in sets(conn, user_id).map_err(|e| e.to_string())? {
        let action = match need_of(conn, user_id, &set)? {
            Need::Create => PlannedAction::Create,
            Need::Update(_) => PlannedAction::Update,
            Need::Nothing(_) | Need::Dismissed => continue,
        };
        let Some(key) = set.components.first().map(|c| c.image_id.clone()) else {
            continue;
        };
        planned.push(Planned {
            key,
            action,
            palette: super::palette::default_palette(&set.channels),
            set,
        });
    }
    planned.sort_by(|a, b| {
        (a.set.session_date, &a.set.target_key, &a.key).cmp(&(
            b.set.session_date,
            &b.set.target_key,
            &b.key,
        ))
    });
    Ok(planned)
}

/// Bring one planned set up to date, off the async thread: waits up to
/// `wait` for the user's processing slot, holds it for this one composite
/// only, and turns a panic in the render into an error.
pub async fn apply_planned(
    state: &Arc<DaemonState>,
    user_id: &str,
    set: PlannedSet,
    wait: Duration,
) -> Result<Outcome, String> {
    let Some(permit) = wait_for_slot(state, user_id, wait).await else {
        return Err("processing already in progress; try again".to_string());
    };
    let rt = Handle::current();
    let (state, user_id) = (state.clone(), user_id.to_string());
    let done = tokio::task::spawn_blocking(move || {
        catch_unwind(AssertUnwindSafe(|| {
            apply(&state, &rt, &permit, &user_id, &set)
        }))
    })
    .await;
    match done {
        Ok(Ok(Ok(outcome))) => Ok(outcome),
        Ok(Ok(Err(e))) => Err(e.to_string()),
        Ok(Err(_)) => Err("render panicked".to_string()),
        Err(e) => Err(format!("render task: {e}")),
    }
}

/// Whether a stored image calls for a render at all: the cheap question,
/// asked before a slot is waited for.
fn wants_render(state: &DaemonState, user_id: &str, image_id: &str) -> Result<bool, String> {
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    let Some(set) = set_of(&mut conn, user_id, image_id)? else {
        return Ok(false);
    };
    Ok(matches!(
        need_of(&mut conn, user_id, &set)?,
        Need::Create | Need::Update(_)
    ))
}

async fn wait_for_slot(
    state: &DaemonState,
    user_id: &str,
    wait: Duration,
) -> Option<ProcessingPermit> {
    let deadline = tokio::time::Instant::now() + wait;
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

/// An image's bytes were just stored: see, later and elsewhere, whether a
/// composite should be made or extended. Returns immediately; never fails.
///
/// The wait for the processing slot is an async sleep, not a parked
/// thread, so a queue of these does not hold the daemon up at shutdown.
pub fn on_image_stored(state: &Arc<DaemonState>, rt: &Handle, user_id: &str, image_id: &str) {
    let (state, user_id, image_id) = (state.clone(), user_id.to_string(), image_id.to_string());
    // Counted from here, before the task exists, to its end.
    let pass = state.processing.background_pass();
    rt.spawn(async move {
        let _pass = pass;
        let wanted = {
            let (state, user_id, image_id) = (state.clone(), user_id.clone(), image_id.clone());
            tokio::task::spawn_blocking(move || {
                catch_unwind(AssertUnwindSafe(|| wants_render(&state, &user_id, &image_id)))
            })
            .await
        };
        match wanted {
            Ok(Ok(Ok(true))) => {}
            Ok(Ok(Ok(false))) => return,
            Ok(Ok(Err(e))) => {
                log::warn!("auto composite for image {image_id}: {e}");
                return;
            }
            Ok(Err(_)) | Err(_) => {
                log::warn!("auto composite for image {image_id}: grouping panicked");
                return;
            }
        }
        let Some(permit) = wait_for_slot(&state, &user_id, SLOT_WAIT).await else {
            log::warn!(
                "auto composite for image {image_id}: processing slot of {user_id} stayed busy; left for the backfill"
            );
            return;
        };
        let rt = Handle::current();
        let (task_user, task_image) = (user_id.clone(), image_id.clone());
        let done = tokio::task::spawn_blocking(move || {
            catch_unwind(AssertUnwindSafe(|| {
                run(&state, &rt, &permit, &task_user, &task_image)
            }))
        })
        .await;
        match done {
            Ok(Ok(Ok(Outcome::Created(id)))) => {
                log::info!("auto composite {id} created for {user_id} (image {image_id})")
            }
            Ok(Ok(Ok(Outcome::Updated(id)))) => {
                log::info!("auto composite {id} updated for {user_id} (image {image_id})")
            }
            Ok(Ok(Ok(_))) => {}
            Ok(Ok(Err(e))) => log::warn!("auto composite for image {image_id}: {e}"),
            Ok(Err(_)) | Err(_) => {
                log::warn!("auto composite for image {image_id}: render panicked")
            }
        }
    });
}

/// An image is about to be deleted. If it is an automatic composite, mark
/// its components so the same composite is not made again behind its
/// owner's back.
pub fn remember_dismissal(conn: &mut SqliteConnection, image: &Image) -> QueryResult<()> {
    use crate::db::schema::images;
    if !is_composite(image) || !store::settings_of(image).is_some_and(|s| s.auto) {
        return Ok(());
    }
    for link in repository::components_of(conn, &image.id)? {
        let Some(component) = repository::get_image_by_id(conn, &link.component_id)? else {
            continue;
        };
        let mut metadata = component
            .metadata
            .as_deref()
            .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| serde_json::json!({}));
        metadata[DISMISSED_KEY] = serde_json::Value::Bool(true);
        diesel::update(images::table.find(&component.id))
            .set(images::metadata.eq(Some(metadata.to_string())))
            .execute(conn)?;
    }
    Ok(())
}

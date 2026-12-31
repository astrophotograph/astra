//! Authenticated read API: the caller's library as JSON plus image bytes
//! from HoardFS variants.
//!
//! JSON shapes are the database models serialized as-is (snake_case) — the
//! exact serialization the desktop's `invoke()` layer returns, matching the
//! zod schemas in `src/lib/models.ts`. One deviation: the legacy embedded
//! base64 `thumbnail` field is always stripped (`null`) from responses —
//! bytes come from `/api/images/{id}/thumbnail`, backed by HoardFS. The
//! `/api/me` endpoint (in `daemon::mod`) is a daemon-native shape and stays
//! camelCase.
//!
//! Every handler takes [`AuthedUser`] and passes `user_id` to the command
//! cores, which enforce the tenancy boundary (not-owned reads as 404/empty).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hoardfs_core::Quality;
use serde::{Deserialize, Serialize};

use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::collections::{get_collection_core, get_collections_core};
use crate::commands::hoardfs::resolve_hfs_path;
use crate::commands::images::{
    get_collection_images_core, get_image_core, get_images_core, get_unique_cameras_core,
    get_unique_tags_core,
};
use crate::commands::library_scan::get_image_stats_core;
use crate::commands::publish::{
    get_publish_status_core, publish_collection_core, unpublish_collection_core, PublishVisibility,
};
use crate::commands::schedules::{
    get_active_schedules_core, get_schedule_core, get_schedules_core,
};
use crate::commands::targets::{
    get_images_by_target_core, get_targets_core, search_images_by_target_core,
};
use crate::commands::todos::{get_todo_core, get_todos_core};
use crate::db::models::{Collection, Image};
use crate::db::repository::TargetWithCount;
use crate::db::tenancy;
use crate::share::records::{self, SignError};

const DEFAULT_PAGE_LIMIT: usize = 100;
const MAX_PAGE_LIMIT: usize = 500;

#[derive(Debug, Deserialize)]
pub struct PageParams {
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Debug, Serialize)]
struct PageOut<T> {
    items: Vec<T>,
    total: usize,
    limit: usize,
    offset: usize,
}

#[derive(Debug, Serialize)]
struct CollectionDetail {
    collection: Collection,
    images: Vec<ImageOut>,
}

pub(crate) fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "not found" })),
    )
        .into_response()
}

pub(crate) fn internal(context: &str, detail: String) -> Response {
    log::error!("{context}: {detail}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "internal error" })),
    )
        .into_response()
}

/// The embedded base64 thumbnail is legacy storage being decommissioned —
/// never ship it over the API.
pub(crate) fn strip_thumbnail(mut image: Image) -> Image {
    image.thumbnail = None;
    image
}

/// One component of a composite image, as the API lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ComponentOut {
    image_id: String,
    /// Channel it feeds: H, O, S, R, …
    channel: String,
    source_plane: String,
    position: i32,
}

/// The composite links of a set of images (see [`crate::composite`]):
/// loaded once per request, then attached to each image going out.
#[derive(Debug, Default)]
pub(crate) struct ComponentLinks {
    /// composite id → its components, in display order.
    of_composite: HashMap<String, Vec<ComponentOut>>,
    /// component id → the composites it feeds.
    of_component: HashMap<String, Vec<String>>,
}

impl ComponentLinks {
    fn from_rows(rows: Vec<crate::db::models::ImageComponent>) -> Self {
        let mut links = Self::default();
        for row in rows {
            let feeds = links
                .of_component
                .entry(row.component_id.clone())
                .or_default();
            if !feeds.contains(&row.composite_id) {
                feeds.push(row.composite_id.clone());
            }
            links
                .of_composite
                .entry(row.composite_id)
                .or_default()
                .push(ComponentOut {
                    image_id: row.component_id,
                    channel: row.channel,
                    source_plane: row.source_plane,
                    position: row.position,
                });
        }
        for components in links.of_composite.values_mut() {
            components.sort_by_key(|c| c.position);
        }
        links
    }

    /// Every link among one user's images: for a list.
    pub(crate) fn for_user(
        conn: &mut diesel::sqlite::SqliteConnection,
        user_id: &str,
    ) -> diesel::QueryResult<Self> {
        crate::db::repository::image_components_for_user(conn, user_id).map(Self::from_rows)
    }

    /// The links that touch one image, as composite or as component.
    pub(crate) fn for_image(
        conn: &mut diesel::sqlite::SqliteConnection,
        image_id: &str,
    ) -> diesel::QueryResult<Self> {
        crate::db::repository::image_components_touching(conn, image_id).map(Self::from_rows)
    }
}

/// Which links a response needs.
pub(crate) enum LinkScope {
    User(String),
    Image(String),
}

/// Load composite links off the async thread. A failure is logged and
/// reads as "no links": the images still go out.
pub(crate) async fn load_links(state: &Arc<DaemonState>, scope: LinkScope) -> ComponentLinks {
    let db = state.db.clone();
    let loaded = tokio::task::spawn_blocking(move || {
        let mut conn = db.get().map_err(|e| e.to_string())?;
        match scope {
            LinkScope::User(user_id) => ComponentLinks::for_user(&mut conn, &user_id),
            LinkScope::Image(image_id) => ComponentLinks::for_image(&mut conn, &image_id),
        }
        .map_err(|e| e.to_string())
    })
    .await;
    match loaded {
        Ok(Ok(links)) => links,
        Ok(Err(e)) => {
            log::warn!("composite links: {e}");
            ComponentLinks::default()
        }
        Err(e) => {
            log::warn!("composite links task: {e}");
            ComponentLinks::default()
        }
    }
}

/// Image row plus server-truth flags the browser can't derive itself.
#[derive(Debug, Serialize)]
pub(crate) struct ImageOut {
    #[serde(flatten)]
    image: Image,
    /// Whether `/api/images/{id}/process` can run on this image (a FITS
    /// asset exists in the caller's volume). Gates the web Process action.
    processable: bool,
    /// Whether `/api/images/{id}/plate-solve` can run: processable AND this
    /// server has a tetra3 database. Gates the web Plate Solve action. A
    /// composite is solved through its reference stack, so it is solvable
    /// when it has components ([`ImageOut::linked`] says so).
    solvable: bool,
    /// Whether this server has a solver database: kept for `linked`.
    #[serde(skip)]
    solver_available: bool,
    /// Whether the refined pass (`crate::refine`) is on for the image's
    /// owner and this is an image it takes. Behind the viewer's Refine
    /// button and its Fast / Refined switch.
    refinable: bool,
    /// Where the image's refined pass is, while one is running: the step
    /// in hand and how far it is. Behind the viewer's list of steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    refine_progress: Option<crate::refine::Progress>,
    /// Whether versions of this image's picture are kept
    /// (`crate::versions`). Behind the viewer's list of versions; the
    /// row's `default_version_id` says which one is showing.
    versioned: bool,
    /// Composites this image is a component of. Not empty means "tucked":
    /// the library shows the composite in its place.
    component_of: Vec<String>,
    /// For a composite: what it is made of, in display order.
    components: Vec<ComponentOut>,
}

impl ImageOut {
    /// Say whether the refined pass takes this image.
    pub(crate) fn refinable(mut self, refine: &crate::refine::Refine) -> Self {
        self.refinable =
            refine.for_user(&self.image.user_id) && crate::refine::eligible(&self.image).is_ok();
        self.refine_progress = refine.progress(&self.image.id);
        self
    }

    /// Say whether versions of this image's picture are kept.
    pub(crate) fn versioned(mut self, versions: &crate::versions::Versions) -> Self {
        self.versioned =
            versions.for_user(&self.image.user_id) && !crate::composite::is_composite(&self.image);
        self
    }

    /// Attach the image's composite links.
    pub(crate) fn linked(mut self, links: &ComponentLinks) -> Self {
        self.component_of = links
            .of_component
            .get(&self.image.id)
            .cloned()
            .unwrap_or_default();
        self.components = links
            .of_composite
            .get(&self.image.id)
            .cloned()
            .unwrap_or_default();
        if crate::composite::is_composite(&self.image) {
            self.solvable = self.solver_available && !self.components.is_empty();
        }
        self
    }
}

/// API output shape for an image row: legacy thumbnail stripped, server
/// flags attached. `solver_available` is the per-request answer to "does
/// this server have a tetra3 database" (compute once, not per row).
///
/// Composite links are left empty: use [`ImageOut::linked`] with links
/// loaded for the request, or [`image_out_linked`] for one image.
pub(crate) fn image_out(image: Image, solver_available: bool) -> ImageOut {
    let processable = super::process::processable(&image);
    ImageOut {
        solvable: solver_available && processable,
        solver_available,
        image: strip_thumbnail(image),
        processable,
        refinable: false,
        refine_progress: None,
        versioned: false,
        component_of: Vec::new(),
        components: Vec::new(),
    }
}

/// [`image_out`] for one image, with its composite links looked up.
pub(crate) async fn image_out_linked(state: &Arc<DaemonState>, image: Image) -> ImageOut {
    let links = load_links(state, LinkScope::Image(image.id.clone())).await;
    image_out(image, super::solve::solver_available_for(state))
        .refinable(&state.refine)
        .versioned(&state.versions)
        .linked(&links)
}

/// [`image_out`] for a user's images, with composite links loaded once.
pub(crate) async fn images_out_linked(
    state: &Arc<DaemonState>,
    user_id: &str,
    images: impl IntoIterator<Item = Image>,
) -> Vec<ImageOut> {
    let links = load_links(state, LinkScope::User(user_id.to_string())).await;
    let solver = super::solve::solver_available_for(state);
    images
        .into_iter()
        .map(|image| {
            image_out(image, solver)
                .refinable(&state.refine)
                .versioned(&state.versions)
                .linked(&links)
        })
        .collect()
}

pub async fn list_images(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Query(page): Query<PageParams>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let all = match tokio::task::spawn_blocking(move || get_images_core(&db, &user_id)).await {
        Ok(Ok(images)) => images,
        Ok(Err(e)) => return internal("list_images", e),
        Err(e) => return internal("list_images task", e.to_string()),
    };

    let limit = page.limit.unwrap_or(DEFAULT_PAGE_LIMIT).min(MAX_PAGE_LIMIT);
    let offset = page.offset.unwrap_or(0);
    let total = all.len();
    let items: Vec<ImageOut> = images_out_linked(
        &state,
        &user.user_id,
        all.into_iter().skip(offset).take(limit),
    )
    .await;

    Json(PageOut {
        items,
        total,
        limit,
        offset,
    })
    .into_response()
}

pub async fn get_image(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_image_core(&db, &user_id, &id)).await {
        Ok(Ok(Some(image))) => Json(image_out_linked(&state, image).await).into_response(),
        Ok(Ok(None)) => not_found(),
        Ok(Err(e)) => internal("get_image", e),
        Err(e) => internal("get_image task", e.to_string()),
    }
}

/// `GET /api/library/tags`: the caller's distinct image tags, sorted.
pub async fn library_tags(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_unique_tags_core(&db, &user_id)).await {
        Ok(Ok(tags)) => Json(tags).into_response(),
        Ok(Err(e)) => internal("library_tags", e),
        Err(e) => internal("library_tags task", e.to_string()),
    }
}

/// `GET /api/library/cameras`: the caller's distinct camera names, sorted.
pub async fn library_cameras(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_unique_cameras_core(&db, &user_id)).await {
        Ok(Ok(cameras)) => Json(cameras).into_response(),
        Ok(Err(e)) => internal("library_cameras", e),
        Err(e) => internal("library_cameras task", e.to_string()),
    }
}

/// `GET /api/library/stats`: `{totalImages, stackedImages}`, the desktop
/// `get_image_stats` shape.
pub async fn library_stats(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_image_stats_core(&db, &user_id)).await {
        Ok(Ok(stats)) => Json(stats).into_response(),
        Ok(Err(e)) => internal("library_stats", e),
        Err(e) => internal("library_stats task", e.to_string()),
    }
}

pub async fn list_collections(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_collections_core(&db, &user_id)).await {
        Ok(Ok(collections)) => Json(collections).into_response(),
        Ok(Err(e)) => internal("list_collections", e),
        Err(e) => internal("list_collections task", e.to_string()),
    }
}

pub async fn get_collection(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let collection = get_collection_core(&db, &user_id, &id)?;
        match collection {
            None => Ok(None),
            Some(collection) => {
                let images = get_collection_images_core(&db, &user_id, &id)?;
                Ok(Some((collection, images)))
            }
        }
    })
    .await;

    match result {
        Ok(Ok(Some((collection, images)))) => Json(CollectionDetail {
            collection,
            images: images_out_linked(&state, &user.user_id, images).await,
        })
        .into_response(),
        Ok(Ok(None)) => not_found(),
        Ok(Err(e)) => internal("get_collection", e),
        Err(e) => internal("get_collection task", e.to_string()),
    }
}

pub async fn list_todos(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_todos_core(&db, &user_id)).await {
        Ok(Ok(todos)) => Json(todos).into_response(),
        Ok(Err(e)) => internal("list_todos", e),
        Err(e) => internal("list_todos task", e.to_string()),
    }
}

pub async fn get_todo(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_todo_core(&db, &user_id, &id)).await {
        Ok(Ok(Some(todo))) => Json(todo).into_response(),
        Ok(Ok(None)) => not_found(),
        Ok(Err(e)) => internal("get_todo", e),
        Err(e) => internal("get_todo task", e.to_string()),
    }
}

pub async fn list_schedules(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_schedules_core(&db, &user_id)).await {
        Ok(Ok(schedules)) => Json(schedules).into_response(),
        Ok(Err(e)) => internal("list_schedules", e),
        Err(e) => internal("list_schedules task", e.to_string()),
    }
}

/// The plural active list; a singular consumer takes the first element.
pub async fn active_schedules(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_active_schedules_core(&db, &user_id)).await {
        Ok(Ok(schedules)) => Json(schedules).into_response(),
        Ok(Err(e)) => internal("active_schedules", e),
        Err(e) => internal("active_schedules task", e.to_string()),
    }
}

pub async fn get_schedule(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_schedule_core(&db, &user_id, &id)).await {
        Ok(Ok(Some(schedule))) => Json(schedule).into_response(),
        Ok(Ok(None)) => not_found(),
        Ok(Err(e)) => internal("get_schedule", e),
        Err(e) => internal("get_schedule task", e.to_string()),
    }
}

/// Like image rows, the embedded base64 `latest_thumbnail` is legacy —
/// clients fetch bytes from `/api/images/{latest_image_id}/thumbnail`.
fn strip_target_thumbnail(mut target: TargetWithCount) -> TargetWithCount {
    target.latest_thumbnail = None;
    target
}

pub async fn list_targets(State(state): State<Arc<DaemonState>>, user: AuthedUser) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_targets_core(&db, &user_id)).await {
        Ok(Ok(targets)) => Json(
            targets
                .into_iter()
                .map(strip_target_thumbnail)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Ok(Err(e)) => internal("list_targets", e),
        Err(e) => internal("list_targets task", e.to_string()),
    }
}

/// Target names arrive as query params (`?q=` / `?name=`), not path
/// segments — names like "Sh2-155 / Cave Nebula" would break path routing.
#[derive(Debug, Deserialize)]
pub struct TargetSearchParams {
    q: String,
}

#[derive(Debug, Deserialize)]
pub struct TargetImagesParams {
    name: String,
}

pub async fn target_search(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Query(params): Query<TargetSearchParams>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let result =
        tokio::task::spawn_blocking(move || search_images_by_target_core(&db, &user_id, &params.q))
            .await;
    match result {
        Ok(Ok(images)) => {
            Json(images_out_linked(&state, &user.user_id, images).await).into_response()
        }
        Ok(Err(e)) => internal("target_search", e),
        Err(e) => internal("target_search task", e.to_string()),
    }
}

pub async fn target_images(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Query(params): Query<TargetImagesParams>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let result =
        tokio::task::spawn_blocking(move || get_images_by_target_core(&db, &user_id, &params.name))
            .await;
    match result {
        Ok(Ok(images)) => {
            Json(images_out_linked(&state, &user.user_id, images).await).into_response()
        }
        Ok(Err(e)) => internal("target_images", e),
        Err(e) => internal("target_images task", e.to_string()),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct PublishBody {
    visibility: Option<PublishVisibility>,
    slug: Option<String>,
}

enum PublishFailure {
    Core(String),
    Sign(SignError),
}

/// 400 for a record that failed lexicon validation — the publish record
/// itself is in place (legacy manifest serves), but no signed records were
/// stored. The body names the offending record and the failing paths.
pub(crate) fn sign_error_response(context: &str, e: SignError) -> Response {
    match e {
        SignError::Invalid { uri, errors } => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "record validation failed",
                "uri": uri,
                "paths": errors,
            })),
        )
            .into_response(),
        SignError::Other(e) => internal(context, e),
    }
}

/// The publish response: the `published_collections` row as before, plus
/// `signed` (whether kenning records were written) and, when they were,
/// `record` with the collection record's `uri`/`cid`.
fn publish_response(
    record: crate::db::models::PublishedCollection,
    signed: Option<records::SignedPublish>,
) -> Response {
    let mut value = match serde_json::to_value(&record) {
        Ok(v) => v,
        Err(e) => return internal("publish_collection serialize", e.to_string()),
    };
    if let Some(obj) = value.as_object_mut() {
        obj.insert("signed".into(), serde_json::json!(signed.is_some()));
        if let Some(s) = signed {
            obj.insert("record".into(), serde_json::json!(s));
        }
    }
    Json(value).into_response()
}

pub async fn publish_collection(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    body: Option<Json<PublishBody>>,
) -> Response {
    let PublishBody { visibility, slug } = body.map(|Json(b)| b).unwrap_or_default();
    let db = state.db.clone();
    let hoardfs = state.hoardfs.clone();
    let signer = state.signer.clone();
    let user_id = user.user_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        // Fresh publish vs. update of an existing record — only the former
        // fans out to followers below.
        let was_new = get_publish_status_core(&db, &user_id, &id)
            .map_err(PublishFailure::Core)?
            .is_none();
        let record = publish_collection_core(
            &db,
            &user_id,
            &id,
            visibility.unwrap_or(PublishVisibility::Public),
            slug.as_deref(),
        )
        .map_err(PublishFailure::Core)?;
        // Signed records after the publish bookkeeping: a signer plus a
        // linked DID write them; otherwise the legacy live manifest serves.
        let signed = match &signer {
            Some(signer) => records::publish_signed(&db, &hoardfs, signer, &user_id, &id)
                .map_err(PublishFailure::Sign)?,
            None => None,
        };
        Ok::<_, PublishFailure>((record, was_new, signed))
    })
    .await;

    match result {
        Ok(Ok((record, was_new, signed))) => {
            // Notify followers post-commit, fire-and-forget: fan-out latency
            // and errors never touch the publish response. Unlisted galleries
            // stay quiet.
            if was_new && record.visibility == crate::commands::publish::PUBLIC {
                tokio::spawn(super::social_events::emit_new_gallery(
                    state.clone(),
                    record.user_id.clone(),
                    record.title.clone(),
                    record.slug.clone(),
                ));
            }
            publish_response(record, signed)
        }
        Ok(Err(PublishFailure::Core(e))) if e.starts_with("Collection not found") => not_found(),
        // `circle:<name>` without a linked DID: the caller's problem, 400.
        Ok(Err(PublishFailure::Core(e)))
            if e.starts_with(crate::commands::publish::CIRCLE_NEEDS_DID) =>
        {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "circle visibility requires a linked DID", "message": e })),
            )
                .into_response()
        }
        Ok(Err(PublishFailure::Core(e))) => internal("publish_collection", e),
        Ok(Err(PublishFailure::Sign(e))) => sign_error_response("publish_collection sign", e),
        Err(e) => internal("publish_collection task", e.to_string()),
    }
}

pub async fn publish_status(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || get_publish_status_core(&db, &user_id, &id)).await {
        Ok(Ok(Some(record))) => Json(record).into_response(),
        Ok(Ok(None)) => not_found(),
        Ok(Err(e)) => internal("publish_status", e),
        Err(e) => internal("publish_status task", e.to_string()),
    }
}

pub async fn unpublish_collection(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let db = state.db.clone();
    let signer = state.signer.clone();
    let user_id = user.user_id.clone();
    match tokio::task::spawn_blocking(move || {
        let removed = unpublish_collection_core(&db, &user_id, &id)?;
        if let (true, Some(signer)) = (removed, signer.as_deref()) {
            // The records are gone; the manifest says so.
            records::refresh_manifest_logged(&db, signer, &user_id);
        }
        Ok::<bool, String>(removed)
    })
    .await
    {
        Ok(Ok(true)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(false)) => not_found(),
        Ok(Err(e)) => internal("unpublish_collection", e),
        Err(e) => internal("unpublish_collection task", e.to_string()),
    }
}

pub async fn image_thumbnail(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    serve_variant(state, user, id, Quality::Thumbnail, headers).await
}

pub async fn image_preview(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    serve_variant(state, user, id, Quality::Preview, headers).await
}

/// Long edge, in pixels, of the picture a card shows ([`image_card`]): a
/// card a third of a wide page across, on a screen of two device pixels
/// to one.
pub(crate) const CARD_EDGE: u32 = 960;
const CARD_QUALITY: u8 = 80;

/// `GET /api/images/{id}/card`: the image's preview scaled down for a
/// card (long edge [`CARD_EDGE`]). The thumbnail is 256 pixels, made for
/// small tiles, and shows its pixels on anything larger; the preview is
/// the better part of a megabyte. Scaled per request, from the preview
/// the store already holds, and cached by the browser like the other two
/// (the same ETag, checked before any work is done).
pub async fn image_card(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let preview = serve_variant(state, user, id, Quality::Preview, headers).await;
    card_of(preview).await
}

/// A served picture, scaled down to a card's size. Whatever is not a
/// picture this can read, or is already small enough, goes out as it is.
async fn card_of(response: Response) -> Response {
    if response.status() != StatusCode::OK {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(e) => return internal("card body", e.to_string()),
    };
    let picture = bytes.clone();
    let scaled = tokio::task::spawn_blocking(move || {
        let rgb = image::load_from_memory(&picture).ok()?.to_rgb8();
        if rgb.width().max(rgb.height()) <= CARD_EDGE {
            return None;
        }
        crate::processing::encode_jpeg(&rgb, CARD_EDGE, CARD_QUALITY)
            .ok()
            .map(|(jpeg, _)| jpeg)
    })
    .await
    .ok()
    .flatten();
    parts.headers.remove(header::CONTENT_LENGTH);
    match scaled {
        Some(jpeg) => {
            parts.headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("image/jpeg"),
            );
            Response::from_parts(parts, axum::body::Body::from(jpeg))
        }
        None => Response::from_parts(parts, axum::body::Body::from(bytes)),
    }
}

/// Content-addressed blob id plus the row's update stamp: changes when the
/// bytes change *or* when processing replaces the served variants.
fn etag_for(image: &crate::db::models::Image) -> String {
    format!(
        "\"{}-{}\"",
        image.blob_id.as_deref().unwrap_or(""),
        image.updated_at.and_utc().timestamp_micros()
    )
}

pub(crate) fn if_none_match_hits(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|inm| inm.split(',').any(|c| c.trim() == etag || c.trim() == "*"))
        .unwrap_or(false)
}

/// Serve image bytes at the requested quality from the caller's HoardFS
/// volume (authenticated flavor: private cache).
async fn serve_variant(
    state: Arc<DaemonState>,
    user: AuthedUser,
    image_id: String,
    quality: Quality,
    headers: HeaderMap,
) -> Response {
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let lookup_id = image_id.clone();
    let image = match tokio::task::spawn_blocking(move || get_image_core(&db, &user_id, &lookup_id))
        .await
    {
        Ok(Ok(Some(image))) => image,
        Ok(Ok(None)) => return not_found(),
        Ok(Err(e)) => return internal("serve_variant lookup", e),
        Err(e) => return internal("serve_variant lookup task", e.to_string()),
    };

    let volume = tenancy::volume_name(&user.user_id);
    variant_response(
        state,
        image,
        volume,
        quality,
        &headers,
        "private, max-age=3600",
        true,
    )
    .await
}

/// Shared variant-bytes response: conditional ETag handling (blob_id is the
/// natural ETag — content-addressed, it changes exactly when the bytes do),
/// HoardFS fetch, content-type + cache headers. Callers decide the
/// cache-control policy (private for the authed API, public for galleries).
pub(crate) async fn variant_response(
    state: Arc<DaemonState>,
    image: crate::db::models::Image,
    volume: String,
    quality: Quality,
    req_headers: &HeaderMap,
    cache_control: &'static str,
    backfill: bool,
) -> Response {
    let etag = image.blob_id.as_ref().map(|_| etag_for(&image));
    if let Some(etag) = &etag {
        if if_none_match_hits(req_headers, etag) {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            let response_headers = response.headers_mut();
            if let Ok(etag) = etag.parse() {
                response_headers.insert(header::ETAG, etag);
            }
            response_headers.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static(cache_control),
            );
            return response;
        }
    }

    let image_id = image.id.clone();
    let composite = crate::composite::is_composite(&image);
    let crop = crate::crop::CropRect::of(&image).filter(|_| !composite);
    let Some(hfs_path) = resolve_hfs_path(&image) else {
        log::debug!("image {image_id} has no HoardFS path");
        return not_found();
    };

    let hfs_arc = state.hoardfs.clone();
    let rt = tokio::runtime::Handle::current();
    // Files whose own bytes are never a picture: a FITS asset, and a
    // composite's manifest.
    let fits = hoardfs_core::detect_content_type(&hfs_path).is_some_and(|t| t.contains("fits"))
        || crate::composite::is_composite(&image);
    let fetched = tokio::task::spawn_blocking(move || {
        let hfs = hfs_arc
            .lock()
            .map_err(|_| "HoardFS lock poisoned".to_string())?;
        let mut served = rt
            .block_on(hfs.get_file_quality(&volume, &hfs_path, quality.clone()))
            .map_err(|e| e.to_string())?;
        // No rendition yet (the asset landed before uploads generated
        // them, or generation failed then): build them once, now. Only
        // for the owner's own API — public `/blob/{cid}` and gallery
        // routes must keep serving the bytes the signed digests describe;
        // they pick up new renditions through the re-sign path.
        if backfill && served.1 == Quality::Raw && quality != Quality::Raw {
            // HoardFS's generator draws the whole frame (it is given bytes,
            // not the image): an image the owner cropped is drawn here
            let made = match crop {
                Some(crop) if served.0.starts_with(b"SIMPLE") => {
                    super::crop::store_default_renditions(
                        &rt,
                        &hfs,
                        &volume,
                        &hfs_path,
                        &served.0,
                        Some(crop),
                    )
                    .map(|()| true)
                }
                _ => rt
                    .block_on(hfs.generate_variants(&volume, &hfs_path))
                    .map(|made| !made.is_empty())
                    .map_err(|e| e.to_string()),
            };
            match made {
                Ok(true) => {
                    served = rt
                        .block_on(hfs.get_file_quality(&volume, &hfs_path, quality.clone()))
                        .map_err(|e| e.to_string())?;
                }
                Ok(false) => {}
                Err(e) => log::warn!("rendition generation for {hfs_path}: {e}"),
            }
        }
        // Raw FITS bytes are no use to an <img>, and a stacked frame runs
        // to hundreds of MB: answer 404 rather than ship the file. Nor is
        // a composite's manifest a picture, to its owner or to a gallery.
        if served.1 == Quality::Raw && quality != Quality::Raw && fits && (backfill || composite) {
            return Err(format!("no rendition for FITS asset {hfs_path}"));
        }
        Ok(served)
    })
    .await;

    match fetched {
        Ok(Ok((data, _served_quality, content_type))) => {
            let mut response = (StatusCode::OK, data).into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                content_type
                    .parse()
                    .unwrap_or(header::HeaderValue::from_static("application/octet-stream")),
            );
            headers.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static(cache_control),
            );
            if let Some(etag) = etag.and_then(|e| e.parse().ok()) {
                headers.insert(header::ETAG, etag);
            }
            response
        }
        Ok(Err(e)) => {
            log::debug!("variant fetch for image {image_id} failed: {e}");
            not_found()
        }
        Err(e) => internal("variant fetch task", e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::collections::{create_collection_core, CreateCollectionInput};
    use crate::commands::images::{
        add_image_to_collection_core, create_image_core, CreateImageInput,
    };
    use crate::daemon::auth::mint_token;
    use crate::db::test_support::{insert_user, test_pool};
    use crate::db::DbPool;
    use axum::body::to_bytes;
    use diesel::prelude::*;
    use std::sync::Mutex;
    use tower::ServiceExt;

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(64, 64, image::Rgb([200, 30, 80]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn seed_image(db: &DbPool, user: &str, filename: &str) -> Image {
        create_image_core(
            db,
            user,
            CreateImageInput {
                collection_id: None,
                filename: filename.to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: None,
                tags: None,
                visibility: None,
                location: None,
                annotations: None,
                metadata: None,
                thumbnail: Some("data:image/jpeg;base64,legacy".to_string()),
            },
        )
        .unwrap()
    }

    /// State with alice + bob, tokens for both, and one HoardFS-backed image
    /// for alice (real PNG through the variant pipeline).
    async fn seeded() -> (
        Arc<DaemonState>,
        tempfile::TempDir,
        String, // alice token
        String, // bob token
        Image,  // alice's hoardfs-backed image
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let db = test_pool();
        insert_user(&db, "alice");
        insert_user(&db, "bob");

        let mut hfs = hoardfs_volume::HoardFs::init(&tmp.path().join("hoardfs"))
            .await
            .unwrap();
        hfs.set_variant_pipeline(hoardfs_variant::VariantPipeline::new().with_image_generator());

        tenancy::ensure_user_volume(&hfs, "alice").unwrap();
        hfs.put_file("user-alice", "/gallery/m42.png", &tiny_png())
            .await
            .unwrap();
        let blob_id = hfs
            .get_file_info("user-alice", "/gallery/m42.png")
            .unwrap()
            .current_version
            .blob_id;

        let image = seed_image(&db, "alice", "m42.png");
        let metadata = serde_json::json!({ "hoardfs": { "hfs_path": "/gallery/m42.png" } });
        {
            use crate::db::schema::images;
            diesel::update(images::table.find(&image.id))
                .set((
                    images::blob_id.eq(Some(blob_id)),
                    images::metadata.eq(Some(metadata.to_string())),
                ))
                .execute(&mut db.get().unwrap())
                .unwrap();
        }

        let alice_token = mint_token(&db, "alice", "t").unwrap().token;
        let bob_token = mint_token(&db, "bob", "t").unwrap().token;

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
        (state, tmp, alice_token, bob_token, image)
    }

    async fn get(
        router: &axum::Router,
        token: &str,
        uri: &str,
        extra: &[(header::HeaderName, &str)],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = axum::http::Request::builder()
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
        let body = to_bytes(resp.into_body(), 16 << 20).await.unwrap().to_vec();
        (status, headers, body)
    }

    fn json(body: &[u8]) -> serde_json::Value {
        serde_json::from_slice(body).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn images_paginate_strip_thumbnails_and_isolate() {
        let (state, _tmp, alice, bob, _img) = seeded().await;
        for i in 0..4 {
            seed_image(&state.db, "alice", &format!("extra-{i}.png"));
        }
        let router = crate::daemon::router(state.clone());

        let (status, _, body) = get(&router, &alice, "/api/images?limit=2&offset=2", &[]).await;
        assert_eq!(status, StatusCode::OK);
        let page = json(&body);
        assert_eq!(page["total"], 5);
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        assert_eq!(page["limit"], 2);
        assert_eq!(page["offset"], 2);
        // models.ts shape: snake_case fields, legacy thumbnail stripped.
        assert!(page["items"][0].get("user_id").is_some());
        assert!(page["items"][0]["thumbnail"].is_null());

        let (status, _, body) = get(&router, &bob, "/api/images", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["total"], 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn library_filters_and_stats_isolate_users() {
        let (state, _tmp, alice, bob, _img) = seeded().await;
        let tagged = |user: &str, name: &str, tags: &str, camera: &str| {
            let input = CreateImageInput {
                collection_id: None,
                filename: name.to_string(),
                url: None,
                summary: None,
                description: None,
                content_type: None,
                tags: Some(tags.to_string()),
                visibility: None,
                location: None,
                annotations: None,
                metadata: Some(serde_json::json!({ "INSTRUME": camera }).to_string()),
                thumbnail: None,
            };
            create_image_core(&state.db, user, input).unwrap();
        };
        tagged("alice", "a1.fit", "nebula, ha", "ZWO ASI2600MM");
        tagged("alice", "a2.fit", "ha,galaxy", "ZWO ASI2600MM");
        tagged("bob", "b1.fit", "bob-secret", "Bob Cam");
        let router = crate::daemon::router(state.clone());

        let (status, _, body) = get(&router, &alice, "/api/library/tags", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body), serde_json::json!(["galaxy", "ha", "nebula"]));

        let (status, _, body) = get(&router, &alice, "/api/library/cameras", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body), serde_json::json!(["ZWO ASI2600MM"]));

        let (_, _, body) = get(&router, &bob, "/api/library/tags", &[]).await;
        assert_eq!(json(&body), serde_json::json!(["bob-secret"]));
        let (_, _, body) = get(&router, &bob, "/api/library/cameras", &[]).await;
        assert_eq!(json(&body), serde_json::json!(["Bob Cam"]));

        // seeded() gave alice one image already: 3 total.
        let (status, _, body) = get(&router, &alice, "/api/library/stats", &[]).await;
        assert_eq!(status, StatusCode::OK);
        let stats = json(&body);
        assert_eq!(stats["totalImages"], 3);
        assert!(stats.get("stackedImages").is_some());
        let (_, _, body) = get(&router, &bob, "/api/library/stats", &[]).await;
        assert_eq!(json(&body)["totalImages"], 1);

        let req = axum::http::Request::builder()
            .uri("/api/library/tags")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn single_image_scoped_to_owner() {
        let (state, _tmp, alice, bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());

        let (status, _, body) = get(&router, &alice, &format!("/api/images/{}", img.id), &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["filename"], "m42.png");

        let (status, _, _) = get(&router, &bob, &format!("/api/images/{}", img.id), &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn collections_list_and_detail() {
        let (state, _tmp, alice, bob, img) = seeded().await;
        let collection = create_collection_core(
            &state.db,
            "alice",
            CreateCollectionInput {
                name: "Nebulae".to_string(),
                description: None,
                visibility: None,
                template: None,
                tags: None,
            },
        )
        .unwrap();
        add_image_to_collection_core(&state.db, "alice", &img.id, &collection.id).unwrap();
        let router = crate::daemon::router(state.clone());

        let (status, _, body) = get(&router, &alice, "/api/collections", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body).as_array().unwrap().len(), 1);

        let uri = format!("/api/collections/{}", collection.id);
        let (status, _, body) = get(&router, &alice, &uri, &[]).await;
        assert_eq!(status, StatusCode::OK);
        let detail = json(&body);
        assert_eq!(detail["collection"]["name"], "Nebulae");
        assert_eq!(detail["images"].as_array().unwrap().len(), 1);
        assert!(detail["images"][0]["thumbnail"].is_null());

        let (status, _, _) = get(&router, &bob, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn publish_endpoints_round_trip() {
        let (state, _tmp, alice, bob, _img) = seeded().await;
        let collection = create_collection_core(
            &state.db,
            "alice",
            CreateCollectionInput {
                name: "Deep Sky".to_string(),
                description: None,
                visibility: None,
                template: None,
                tags: None,
            },
        )
        .unwrap();
        let router = crate::daemon::router(state.clone());
        let uri = format!("/api/collections/{}/publish", collection.id);

        // Unpublished: status 404.
        let (status, _, _) = get(&router, &alice, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // POST publish (empty body defaults to public).
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(&uri)
                    .header("Authorization", format!("Bearer {alice}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let record = json(&to_bytes(resp.into_body(), 1 << 20).await.unwrap());
        assert_eq!(record["slug"], "deep-sky");
        assert_eq!(record["visibility"], "public");

        let (status, _, body) = get(&router, &alice, &uri, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["slug"], "deep-sky");

        // Bob can't see or delete alice's publish state.
        let (status, _, _) = get(&router, &bob, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("DELETE")
                    .uri(&uri)
                    .header("Authorization", format!("Bearer {bob}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // Owner unpublishes; status is gone.
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("DELETE")
                    .uri(&uri)
                    .header("Authorization", format!("Bearer {alice}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        let (status, _, _) = get(&router, &alice, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn targets_list_search_and_images_scoped_to_owner() {
        let (state, _tmp, alice, bob, _img) = seeded().await;
        // Two M 42 shots (one via annotations) and one M 31, all with the
        // legacy embedded thumbnail set.
        for (filename, summary, annotations) in [
            ("m42-a.png", Some("M 42"), None),
            ("m42-b.png", None, Some(r#"[{"name":"M 42","type":"neb"}]"#)),
            ("m31.png", Some("M 31"), None),
        ] {
            create_image_core(
                &state.db,
                "alice",
                CreateImageInput {
                    collection_id: None,
                    filename: filename.to_string(),
                    url: None,
                    summary: summary.map(String::from),
                    description: None,
                    content_type: None,
                    tags: None,
                    visibility: None,
                    location: None,
                    annotations: annotations.map(String::from),
                    metadata: None,
                    thumbnail: Some("data:image/jpeg;base64,legacy".to_string()),
                },
            )
            .unwrap();
        }
        let router = crate::daemon::router(state.clone());

        let (status, _, body) = get(&router, &alice, "/api/targets", &[]).await;
        assert_eq!(status, StatusCode::OK);
        let targets = json(&body);
        let m42 = targets
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "M 42")
            .unwrap();
        assert_eq!(m42["imageCount"], 2);
        assert!(m42["latestThumbnail"].is_null());

        let (status, _, body) = get(&router, &alice, "/api/targets/search?q=M%2042", &[]).await;
        assert_eq!(status, StatusCode::OK);
        let hits = json(&body);
        assert_eq!(hits.as_array().unwrap().len(), 2);
        assert!(hits[0]["thumbnail"].is_null());

        let (status, _, body) = get(&router, &alice, "/api/targets/images?name=M%2031", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body).as_array().unwrap().len(), 1);

        // Missing query param is a client error, not a 500.
        let (status, _, _) = get(&router, &alice, "/api/targets/search", &[]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Bob sees an empty universe.
        let (status, _, body) = get(&router, &bob, "/api/targets", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(json(&body).as_array().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thumbnail_bytes_with_etag_and_304() {
        let (state, _tmp, alice, bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let uri = format!("/api/images/{}/thumbnail", img.id);

        let (status, headers, body) = get(&router, &alice, &uri, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.is_empty());
        assert!(headers
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("image/"));
        assert_eq!(
            headers.get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=3600"
        );
        let etag = headers
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(etag.starts_with('"') && etag.ends_with('"'));

        // Conditional round trip: 304, no body, ETag repeated.
        let (status, headers, body) =
            get(&router, &alice, &uri, &[(header::IF_NONE_MATCH, &etag)]).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert!(body.is_empty());
        assert_eq!(headers.get(header::ETAG).unwrap().to_str().unwrap(), etag);

        // Preview resolves too (falls back to best available quality).
        let (status, _, body) = get(
            &router,
            &alice,
            &format!("/api/images/{}/preview", img.id),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.is_empty());

        // Cross-user: bytes are invisible, like the row itself.
        let (status, _, _) = get(&router, &bob, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A card gets the preview scaled to a card's size: sharper than the
    /// 256 px thumbnail, a fraction of the preview's bytes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_is_the_preview_at_a_cards_size() {
        let (state, _tmp, alice, bob, small) = seeded().await;

        // A picture larger than a card: 2400 x 1200, with detail in it
        let wide = {
            let picture = image::RgbImage::from_fn(2400, 1200, |x, y| {
                image::Rgb([
                    (x % 251) as u8,
                    (y % 241) as u8,
                    ((x * 7 + y * 13) % 239) as u8,
                ])
            });
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(picture)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let blob_id = {
                #[allow(clippy::await_holding_lock)]
                let hfs = state.hoardfs.lock().unwrap();
                hfs.put_file("user-alice", "/gallery/wide.png", &png.into_inner())
                    .await
                    .unwrap();
                hfs.get_file_info("user-alice", "/gallery/wide.png")
                    .unwrap()
                    .current_version
                    .blob_id
            };
            let image = seed_image(&state.db, "alice", "wide.png");
            let metadata = serde_json::json!({ "hoardfs": { "hfs_path": "/gallery/wide.png" } });
            use crate::db::schema::images;
            diesel::update(images::table.find(&image.id))
                .set((
                    images::blob_id.eq(Some(blob_id)),
                    images::metadata.eq(Some(metadata.to_string())),
                ))
                .execute(&mut state.db.get().unwrap())
                .unwrap();
            image
        };
        let router = crate::daemon::router(state.clone());
        let size = |bytes: &[u8]| {
            let picture = image::load_from_memory(bytes).unwrap();
            (picture.width(), picture.height())
        };

        let uri = format!("/api/images/{}/card", wide.id);
        let (status, headers, card) = get(&router, &alice, &uri, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/jpeg");
        assert_eq!(
            headers.get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=3600"
        );
        assert_eq!(
            size(&card),
            (CARD_EDGE, CARD_EDGE / 2),
            "the long edge, in proportion"
        );

        // Between the two stored sizes
        let (_, preview_headers, preview) = get(
            &router,
            &alice,
            &format!("/api/images/{}/preview", wide.id),
            &[],
        )
        .await;
        let (_, _, thumbnail) = get(
            &router,
            &alice,
            &format!("/api/images/{}/thumbnail", wide.id),
            &[],
        )
        .await;
        assert!(size(&preview).0 > CARD_EDGE, "{:?}", size(&preview));
        assert!(size(&thumbnail).0 < CARD_EDGE, "{:?}", size(&thumbnail));
        assert!(card.len() < preview.len());

        // Cached as the preview is: the same ETag, and a 304 for it
        let etag = headers
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(
            preview_headers.get(header::ETAG).unwrap().to_str().unwrap(),
            etag
        );
        let (status, _, body) = get(&router, &alice, &uri, &[(header::IF_NONE_MATCH, &etag)]).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert!(body.is_empty());

        // A picture smaller than a card is not enlarged
        let (status, _, card) = get(
            &router,
            &alice,
            &format!("/api/images/{}/card", small.id),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(size(&card), (64, 64));

        // Only the owner's, and only images there are
        let (status, _, _) = get(&router, &bob, &uri, &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = get(&router, &alice, "/api/images/nope/card", &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

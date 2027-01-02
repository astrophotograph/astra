//! The refined picture's two routes (`crate::refine` has the pass).
//!
//! `POST /api/images/{id}/refine`: queue the pass for one image now: an
//! image that was uploaded before the feature was on, whose pass failed,
//! or whose refined picture should be made again another way. The body
//! is optional: `{"gradient": "full" | "plane" | "off"}` says how much
//! gradient removal takes out (`crate::refine::Gradient`; `plane` when
//! not given), and `"protectHighlights": true` has the pass's stretch
//! keep structure in a bright core (a shoulder at
//! `crate::processing::HIGHLIGHT_SHOULDER`; the record of the pass then
//! has `shoulder`). Answers 202 with the image; its `metadata.refined.state`
//! is `queued`, and moves to `running`, then `done`, `failed` or
//! `skipped`. A pass asked for here shows its picture when it ends, also
//! over a fast picture the owner had chosen (not over one they made in
//! Process).
//!
//! `POST /api/images/{id}/look` with `{"look": "fast" | "refined"}`:
//! choose which picture the image shows. `refined` draws the Preview and
//! Thumbnail from the stored master; `fast` draws the picture an upload
//! gets. The master is kept either way. Answers 200 with the image.
//!
//! - 404: not the caller's image.
//! - 409 `refine_unavailable`: the feature is off, or not on for this
//!   user.
//! - 409 `no_refined_picture`: `look: refined` and no master of the file
//!   the image has now.
//! - 409 `processed_elsewhere`: the shown picture was attached from
//!   outside Astra, or (for `look: fast`) made by the owner in Process:
//!   those have their own ways back.
//! - 422 `not_refinable`: a composite, or not a FITS image.
//! - 422 `invalid_gradient`: the body is not JSON or names no such
//!   gradient removal.
//! - 429: another run of the caller's is in flight.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use super::api::{image_out_linked, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::images::get_image_core;
use crate::db::models::Image;
use crate::refine;

fn refusal(status: StatusCode, error: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
        .into_response()
}

async fn owned_image(state: &DaemonState, user_id: &str, id: &str) -> Result<Image, Response> {
    let (db, user_id, id) = (state.db.clone(), user_id.to_string(), id.to_string());
    match tokio::task::spawn_blocking(move || get_image_core(&db, &user_id, &id)).await {
        Ok(Ok(Some(image))) => Ok(image),
        Ok(Ok(None)) => Err(not_found()),
        Ok(Err(e)) => Err(internal("refine lookup", e)),
        Err(e) => Err(internal("refine lookup task", e.to_string())),
    }
}

fn unavailable() -> Response {
    refusal(
        StatusCode::CONFLICT,
        "refine_unavailable",
        "refined pictures are not turned on for this account",
    )
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefineBody {
    #[serde(default)]
    pub gradient: Option<String>,
    /// Stretch with highlight protection (`crate::refine::Job::shoulder`).
    #[serde(default)]
    pub protect_highlights: bool,
}

/// What a refine request asks for: the gradient removal, and the level
/// highlight protection starts at when it is wanted. No body, or one that
/// does not say, is the default: the gentle gradient removal and no
/// protection.
fn asked(body: &[u8]) -> Result<(refine::Gradient, Option<f64>), String> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok((refine::Gradient::default(), None));
    }
    let body: RefineBody = serde_json::from_slice(body)
        .map_err(|e| format!("the body is not what was expected: {e}"))?;
    let gradient = match body.gradient.as_deref() {
        None => refine::Gradient::default(),
        Some(name) => refine::Gradient::parse(name)
            .ok_or_else(|| format!("no such gradient removal: {name} (full, plane or off)"))?,
    };
    let shoulder = body
        .protect_highlights
        .then_some(crate::processing::HIGHLIGHT_SHOULDER);
    Ok((gradient, shoulder))
}

/// `POST /api/images/{id}/refine`.
pub async fn refine_image(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if !state.refine.for_user(&user.user_id) {
        return unavailable();
    }
    let (gradient, shoulder) = match asked(&body) {
        Ok(asked) => asked,
        Err(why) => return refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_gradient", &why),
    };
    let image = match owned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    if let Err(why) = refine::eligible(&image) {
        return refusal(StatusCode::UNPROCESSABLE_ENTITY, "not_refinable", why);
    }
    // Written here, not only in the task, so the answer already says so
    refine::pass::forget_chosen_look(&state, &id).await;
    if state.versions.for_user(&user.user_id) {
        crate::versions::unpin(&state, &id);
    }
    let job = refine::Job::by_hand(gradient).protecting(shoulder);
    refine::pass::mark_queued(&state, &id, &job).await;
    refine::spawn(
        &state,
        &tokio::runtime::Handle::current(),
        &user.user_id,
        &id,
        job,
    );
    match owned_image(&state, &user.user_id, &id).await {
        Ok(image) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "image": image_out_linked(&state, image).await })),
        )
            .into_response(),
        Err(response) => response,
    }
}

#[derive(Debug, Deserialize)]
pub struct LookBody {
    pub look: String,
}

/// `POST /api/images/{id}/look`.
pub async fn choose_look(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    Json(body): Json<LookBody>,
) -> Response {
    let refined = match body.look.as_str() {
        "refined" => true,
        "fast" => false,
        other => {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_look",
                &format!("no such look: {other} (fast or refined)"),
            )
        }
    };
    let image = match owned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    if let Err(why) = refine::eligible(&image) {
        // An attached picture is eligible for nothing here, but it is a
        // different answer from "not an image this is for"
        return if super::rendition::is_externally_processed(&image) {
            refusal(StatusCode::CONFLICT, "processed_elsewhere", why)
        } else {
            refusal(StatusCode::UNPROCESSABLE_ENTITY, "not_refinable", why)
        };
    }
    let shown = refine::is_shown(&image);
    if refined {
        if !refine::has_master(&image) {
            return refusal(
                StatusCode::CONFLICT,
                "no_refined_picture",
                "this image has no refined picture yet",
            );
        }
    } else if !shown && super::rendition::processing_info(&image).is_some() {
        return refusal(
            StatusCode::CONFLICT,
            "processed_elsewhere",
            "this picture was made in Process: change it there",
        );
    }

    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return super::process::busy_response(busy),
    };
    let (task_state, rt) = (state.clone(), tokio::runtime::Handle::current());
    let user_id = user.user_id.clone();
    let done = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        // Where versions are kept: the picture being left is kept first,
        // and the default follows the one chosen, pinned (the owner
        // chose it over whatever a later pass makes)
        let image = crate::versions::before_run(&task_state, &rt, &image);
        let shown = if refined {
            refine::pass::show(&task_state, &rt, &user_id, &image)
        } else {
            refine::pass::show_fast(&task_state, &rt, &user_id, &image)
        }?;
        Ok::<_, String>(crate::versions::follow(&task_state, &rt, &shown, true))
    })
    .await;
    match done {
        Ok(Ok(image)) => {
            Json(serde_json::json!({ "image": image_out_linked(&state, image).await }))
                .into_response()
        }
        Ok(Err(e)) => internal("choose look", e),
        Err(e) => internal("choose look task", e.to_string()),
    }
}

/// The refined version of `image` named, when its linear data is kept
/// and it was made from the original the image has now.
pub(crate) async fn linear_version(
    state: &Arc<DaemonState>,
    image: &Image,
    version_id: &str,
) -> Result<crate::db::models::ImageVersion, Response> {
    use crate::versions::{self, Problem};
    if !versions::kept(state, image) {
        return Err(refusal(
            StatusCode::CONFLICT,
            "versions_unavailable",
            "versions are not kept for this image",
        ));
    }
    let (task_state, image_id, version_id) =
        (state.clone(), image.id.clone(), version_id.to_string());
    let found =
        tokio::task::spawn_blocking(move || versions::get(&task_state, &image_id, &version_id))
            .await
            .map_err(|e| internal("version lookup task", e.to_string()))?;
    let version = match found {
        Ok(version) => version,
        Err(Problem::Other(e)) => return Err(internal("version lookup", e)),
        Err(_) => return Err(not_found()),
    };
    if !versions::is_current(image, &version) {
        return Err(refusal(
            StatusCode::CONFLICT,
            "stale_version",
            "the version was made from another original",
        ));
    }
    if version.linear_key.is_none() {
        return Err(refusal(
            StatusCode::CONFLICT,
            "no_linear",
            "the version has no linear data kept: refine the image again to have it",
        ));
    }
    Ok(version)
}

/// `POST /api/images/{id}/process` with `base: "linear"`: a new stretch
/// of a refined version's linear data ([`refine::Tweak`]), queued like a
/// pass. `parent` is the version (the image's default when absent);
/// `recipe` what to run, or `params` made into one when there is none.
pub(crate) async fn tweak(
    state: &Arc<DaemonState>,
    user_id: &str,
    id: &str,
    parent: Option<String>,
    recipe: Option<processinator::Recipe>,
    params: crate::python::image_process::ProcessingParams,
    denoise: refine::Denoise,
) -> Response {
    if !state.refine.for_user(user_id) {
        return unavailable();
    }
    let image = match owned_image(state, user_id, id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    if let Err(why) = refine::eligible(&image) {
        return refusal(StatusCode::UNPROCESSABLE_ENTITY, "not_refinable", why);
    }
    let Some(parent) = parent.or_else(|| image.default_version_id.clone()) else {
        return refusal(
            StatusCode::CONFLICT,
            "no_linear",
            "the image has no refined version to stretch again",
        );
    };
    let version = match linear_version(state, &image, &parent).await {
        Ok(version) => version,
        Err(response) => return response,
    };
    let recipe = recipe.unwrap_or_else(|| {
        let object_name = image
            .metadata
            .as_deref()
            .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
            .and_then(|v| {
                v.get("object_name")
                    .and_then(|n| n.as_str().map(String::from))
            })
            .or_else(|| image.summary.clone());
        crate::processing::params_recipe(&params, object_name.as_deref()).0
    });
    let tweak = refine::Tweak {
        parent: version.id,
        recipe,
        denoise,
    };
    if let Err(e) = tweak.recipe_to_run().validate() {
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
    refine::pass::forget_chosen_look(state, id).await;
    crate::versions::unpin(state, id);
    let job = refine::Job::tweak(tweak);
    refine::pass::mark_queued(state, id, &job).await;
    refine::spawn(state, &tokio::runtime::Handle::current(), user_id, id, job);
    match owned_image(state, user_id, id).await {
        Ok(image) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({
                "success": true,
                "queued": true,
                "image": image_out_linked(state, image).await,
            })),
        )
            .into_response(),
        Err(response) => response,
    }
}

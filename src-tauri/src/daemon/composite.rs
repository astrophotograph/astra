//! Composite images over HTTP (see [`crate::composite`]).
//!
//! - `POST /api/composites` makes a composite of the caller's images:
//!   `{ "components": [{ "imageId", "channel", "sourcePlane"? }], "palette"?, "prep"? }`.
//!   Answers 201 with the new image.
//! - `POST /api/composites/{id}/render` renders one again with a look the
//!   caller chose: `{ "view"? , "palette"?, "prep"? }` (a stretchinator
//!   view wins over a palette name; neither means "as stored"). The
//!   composite is marked as edited by a person. Answers 200 with the image.
//!
//! - `POST /api/composites/{id}/align` measures how its channels sit
//!   against each other again and renders it; nothing else about it
//!   changes. Answers 200 with the image.
//!
//! `prep` is what each channel is prepared with before the mix, by
//! channel id (`composite::prep`): `{ "O": [{ "op": "gradient" },
//! { "op": "denoise" }] }`. Absent, a new composite gets the default and
//! an existing one keeps what it has; `{}` means nothing.
//!
//! - `POST /api/composites/backfill` makes the automatic composites the
//!   caller's library lacks: `{ "dry_run"?, "only"?: [key] }`.
//!
//! A composite is deleted like any image (`DELETE /api/images/{id}`); its
//! components are released, not deleted.
//!
//! Rendering takes the caller's processing slot, the same one
//! `/api/images/{id}/process` takes: one run per user at a time, 429
//! otherwise.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use super::api::{image_out_linked, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::composite::auto::{self, Outcome, Planned};
use crate::composite::prep::Prep;
use crate::composite::store::{self, ComponentSpec, CompositeError, CreateOpts, Look};
use crate::composite::Palette;

fn unprocessable(error: &str, message: String) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
        .into_response()
}

fn error_response(context: &str, error: CompositeError) -> Response {
    match error {
        CompositeError::NotFound => not_found(),
        CompositeError::Invalid(message) => unprocessable("invalid_composite", message),
        CompositeError::InvalidPrep(message) => unprocessable("invalid_prep", message),
        CompositeError::SourceUnavailable(message) => unprocessable("source_unavailable", message),
        CompositeError::Internal(detail) => internal(context, detail),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateBody {
    components: Vec<ComponentSpec>,
    palette: Option<Palette>,
    /// Steps per channel id; see `composite::prep`.
    prep: Option<serde_json::Value>,
}

/// A request's `prep`, read. Its numbers are checked against the
/// composite's channels where those are known (`composite::store`).
fn read_prep(value: Option<serde_json::Value>) -> Result<Option<Prep>, Response> {
    value
        .map(|value| {
            serde_json::from_value::<Prep>(value)
                .map_err(|e| unprocessable("invalid_prep", format!("prep: {e}")))
        })
        .transpose()
}

pub async fn create_composite(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Json(body): Json<CreateBody>,
) -> Response {
    let prep = match read_prep(body.prep) {
        Ok(prep) => prep,
        Err(refusal) => return refusal,
    };
    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return super::process::busy_response(busy),
    };
    let rt = tokio::runtime::Handle::current();
    let task_state = state.clone();
    let user_id = user.user_id.clone();
    let made = tokio::task::spawn_blocking(move || {
        store::create(
            &task_state,
            &rt,
            &permit,
            &user_id,
            &body.components,
            CreateOpts {
                palette: body.palette,
                auto: false,
                prep,
            },
        )
    })
    .await;
    match made {
        Ok(Ok(image)) => {
            log::info!("composite {} created for {}", image.id, user.user_id);
            (
                StatusCode::CREATED,
                Json(image_out_linked(&state, image).await),
            )
                .into_response()
        }
        Ok(Err(e)) => error_response("create composite", e),
        Err(e) => internal("create composite task", e.to_string()),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RenderBody {
    /// A stretchinator view document.
    view: Option<serde_json::Value>,
    palette: Option<Palette>,
    /// Steps per channel id; absent keeps what is stored.
    prep: Option<serde_json::Value>,
}

pub async fn render_composite(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    // An empty body means "as stored", whatever Content-Type came with it.
    let body: RenderBody =
        if body.iter().all(u8::is_ascii_whitespace) {
            RenderBody::default()
        } else {
            match serde_json::from_slice(&body) {
                Ok(body) => body,
                Err(e) => return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": "invalid body", "message": e.to_string() })),
                )
                    .into_response(),
            }
        };
    // Refuse a bad view before taking the slot or touching storage.
    let look = match (body.view, body.palette) {
        (Some(value), _) => match serde_json::from_value::<processinator::View>(value) {
            Ok(view) => match store::check_view(&view) {
                Ok(()) => Look::View(view),
                Err(message) => return unprocessable("invalid_view", message),
            },
            Err(e) => return unprocessable("invalid_view", format!("view: {e}")),
        },
        (None, Some(palette)) => Look::Palette(palette),
        (None, None) => Look::Stored,
    };
    let prep = match read_prep(body.prep) {
        Ok(prep) => prep,
        Err(refusal) => return refusal,
    };
    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return super::process::busy_response(busy),
    };
    let rt = tokio::runtime::Handle::current();
    let task_state = state.clone();
    let user_id = user.user_id.clone();
    let rendered = tokio::task::spawn_blocking(move || {
        store::rerender(&task_state, &rt, &permit, &user_id, &id, look, prep, true)
    })
    .await;
    match rendered {
        Ok(Ok(image)) => Json(image_out_linked(&state, image).await).into_response(),
        Ok(Err(e)) => error_response("render composite", e),
        Err(e) => internal("render composite task", e.to_string()),
    }
}

/// `POST /api/composites/{id}/align` — measure the channels against each
/// other again and render. The composite keeps its components, look and
/// preparation, and is not marked as edited.
pub async fn align_composite(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return super::process::busy_response(busy),
    };
    let rt = tokio::runtime::Handle::current();
    let task_state = state.clone();
    let user_id = user.user_id.clone();
    let aligned = tokio::task::spawn_blocking(move || {
        store::realign(&task_state, &rt, &permit, &user_id, &id)
    })
    .await;
    match aligned {
        Ok(Ok(image)) => Json(image_out_linked(&state, image).await).into_response(),
        Ok(Err(e)) => error_response("align composite", e),
        Err(e) => internal("align composite task", e.to_string()),
    }
}

/// How long a backfill waits for the caller's processing slot before each
/// composite (an upload's own automatic pass may hold it for a moment).
const BACKFILL_SLOT_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Default, Deserialize)]
pub struct BackfillBody {
    /// Report what would be made without writing.
    #[serde(default)]
    dry_run: bool,
    /// Only the planned sets with these keys (as a dry run lists them).
    /// Lets a client work through a long plan one request per composite.
    only: Option<Vec<String>>,
}

/// `POST /api/composites/backfill` — make or complete the automatic
/// composites of sets that are already in the caller's library: images
/// loaded before composites existed, and sets whose automatic pass was
/// skipped. Safe to repeat: a set that has its composite is not planned.
///
/// The request holds the caller's processing slot for one composite at a
/// time, not for the run, and a set that fails is reported and does not
/// stop the others.
pub async fn backfill_composites(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    body: axum::body::Bytes,
) -> Response {
    let body: BackfillBody =
        if body.iter().all(u8::is_ascii_whitespace) {
            BackfillBody::default()
        } else {
            match serde_json::from_slice(&body) {
                Ok(body) => body,
                Err(e) => return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": "invalid body", "message": e.to_string() })),
                )
                    .into_response(),
            }
        };
    let db = state.db.clone();
    let user_id = user.user_id.clone();
    let planned = tokio::task::spawn_blocking(move || -> Result<Vec<Planned>, String> {
        let mut conn = db.get().map_err(|e| e.to_string())?;
        auto::plan(&mut conn, &user_id)
    })
    .await;
    let mut planned = match planned {
        Ok(Ok(planned)) => planned,
        Ok(Err(e)) => return internal("composite backfill plan", e),
        Err(e) => return internal("composite backfill plan task", e.to_string()),
    };
    if let Some(only) = &body.only {
        planned.retain(|p| only.contains(&p.key));
    }

    let (mut created, mut updated) = (0usize, 0usize);
    let mut done = Vec::new();
    let mut failed = Vec::new();
    if !body.dry_run {
        for item in &planned {
            let outcome =
                auto::apply_planned(&state, &user.user_id, item.set.clone(), BACKFILL_SLOT_WAIT)
                    .await;
            match outcome {
                Ok(Outcome::Created(id)) => {
                    created += 1;
                    done.push(serde_json::json!({ "key": item.key, "compositeId": id }));
                }
                Ok(Outcome::Updated(id)) => {
                    updated += 1;
                    done.push(serde_json::json!({ "key": item.key, "compositeId": id }));
                }
                // Brought up to date by an upload's own pass meanwhile, or
                // dismissed since the plan was made: nothing to report.
                Ok(Outcome::UpToDate(_) | Outcome::Dismissed | Outcome::NoSet) => {}
                Err(error) => {
                    log::warn!(
                        "composite backfill for {}: {} {}: {error}",
                        user.user_id,
                        item.set.session_date,
                        item.set.target_name
                    );
                    failed.push(serde_json::json!({
                        "key": item.key,
                        "targetKey": item.set.target_key,
                        "targetName": item.set.target_name,
                        "sessionDate": item.set.session_date,
                        "error": error,
                    }));
                }
            }
        }
    }
    Json(serde_json::json!({
        "dryRun": body.dry_run,
        "planned": planned,
        "created": created,
        "updated": updated,
        "done": done,
        "failed": failed,
    }))
    .into_response()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::composite::store::settings_of;
    use crate::composite::CONTENT_TYPE;
    use crate::daemon::upload::tests::{filter_fits, seeded, send, upload_bytes};
    use crate::db::models::Image;
    use crate::db::repository;
    use crate::db::schema::images;
    use axum::body::to_bytes;
    use diesel::prelude::*;
    use tower::ServiceExt;

    const NIGHT: &str = "2026-12-18T03:10:00";

    /// Upload one filter stack of `object` for `token`; returns its id.
    ///
    /// Each filter gets a night of its own, so these stacks are never a
    /// set and automation leaves them alone: the tests that use this are
    /// about composites made by hand. (H keeps [`NIGHT`].)
    pub(crate) async fn upload_filter(
        router: &axum::Router,
        token: &str,
        object: &str,
        filter: &str,
        size: usize,
    ) -> String {
        let seed = filter.bytes().map(u64::from).sum::<u64>() + object.len() as u64;
        let night = match filter {
            "H" => NIGHT.to_string(),
            other => format!("2026-12-{:02}T03:10:00", 20 + other.as_bytes()[0] % 8),
        };
        let bytes = filter_fits(object, Some(filter), &night, size, seed);
        upload_bytes(
            router,
            token,
            &format!("{object}-{filter}.fits"),
            bytes,
            false,
        )
        .await
        .0
    }

    /// Upload one stack with everything chosen; returns its id.
    #[allow(clippy::too_many_arguments)]
    async fn upload_stack(
        router: &axum::Router,
        token: &str,
        filename: &str,
        object: &str,
        filter: Option<&str>,
        date_obs: &str,
        size: usize,
        seed: u64,
        session_log: bool,
    ) -> String {
        let bytes = filter_fits(object, filter, date_obs, size, seed);
        upload_bytes(router, token, filename, bytes, session_log)
            .await
            .0
    }

    /// The user's composites, oldest first.
    fn composites(state: &DaemonState, user: &str) -> Vec<Image> {
        let mut all: Vec<Image> =
            repository::get_images_by_user(&mut state.db.get().unwrap(), user)
                .unwrap()
                .into_iter()
                .filter(crate::composite::is_composite)
                .collect();
        all.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        all
    }

    /// Poll until `check` holds (automation runs after the upload returns).
    async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
        for _ in 0..400 {
            if check() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("never happened: {what}");
    }

    /// Run the automatic pass for `image` here and now, once the user's
    /// slot is free. Whatever a queued background pass does before or
    /// after, it decides the same way, so this is the settled answer.
    async fn auto_now(
        state: &Arc<DaemonState>,
        user: &str,
        image: &str,
    ) -> crate::composite::auto::Outcome {
        let permit = loop {
            if let Some(permit) = state.processing.try_acquire(user) {
                break permit;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        let rt = tokio::runtime::Handle::current();
        let (state, user, image) = (state.clone(), user.to_string(), image.to_string());
        tokio::task::spawn_blocking(move || {
            crate::composite::auto::run(&state, &rt, &permit, &user, &image).unwrap()
        })
        .await
        .unwrap()
    }

    fn image_row(state: &DaemonState, id: &str) -> Option<Image> {
        repository::get_image_by_id(&mut state.db.get().unwrap(), id).unwrap()
    }

    fn image_count(state: &DaemonState, user: &str) -> usize {
        repository::get_images_by_user(&mut state.db.get().unwrap(), user)
            .unwrap()
            .len()
    }

    fn channels_of(state: &DaemonState, composite: &str) -> Vec<String> {
        repository::components_of(&mut state.db.get().unwrap(), composite)
            .unwrap()
            .into_iter()
            .map(|c| c.channel)
            .collect()
    }

    async fn get_bytes(
        router: &axum::Router,
        uri: &str,
        token: &str,
    ) -> (StatusCode, String, Vec<u8>) {
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .header("Authorization", format!("Bearer {token}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = to_bytes(resp.into_body(), 8 << 20).await.unwrap().to_vec();
        (status, content_type, bytes)
    }

    fn components(ids: &[(&str, &str)]) -> serde_json::Value {
        serde_json::Value::Array(
            ids.iter()
                .map(|(id, channel)| serde_json::json!({ "imageId": id, "channel": channel }))
                .collect(),
        )
    }

    async fn create(
        router: &axum::Router,
        token: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        send(
            router,
            "POST",
            "/api/composites",
            token,
            body.to_string().into_bytes(),
            &[],
        )
        .await
    }

    /// Three filter stacks of one target and a composite of them.
    async fn sho(router: &axum::Router, token: &str) -> ([String; 3], serde_json::Value) {
        let h = upload_filter(router, token, "IC 1848", "H", 32).await;
        let o = upload_filter(router, token, "IC 1848", "O", 32).await;
        let s = upload_filter(router, token, "IC 1848", "S", 32).await;
        let (status, made) = create(
            router,
            token,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O"), (&s, "S")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        ([h, o, s], made)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn creating_a_composite_gives_an_image_with_a_rendered_picture() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, _o, _s], made) = sho(&router, &alice).await;
        let id = made["id"].as_str().unwrap();

        assert_eq!(made["content_type"], CONTENT_TYPE);
        assert_eq!(made["summary"], "IC 1848");
        assert_eq!(made["filename"], "IC 1848 SHO.composite.json");
        assert_eq!(made["processable"], false);
        assert_eq!(image_count(&state, "alice"), 4);

        // Components in palette order, whatever order they were given in.
        assert_eq!(channels_of(&state, id), ["S", "H", "O"]);

        let row = image_row(&state, id).unwrap();
        assert!(crate::composite::is_composite(&row));
        let settings = settings_of(&row).expect("settings stored");
        assert_eq!(settings.palette, Some(Palette::Sho));
        assert_eq!(settings.channels, ["S", "H", "O"]);
        assert!(!settings.auto && !settings.edited);
        // It takes its night from the reference stack, so the observation
        // log can file it.
        let metadata: serde_json::Value =
            serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(
            crate::daemon::session_log::session_date_of(&metadata).map(|d| d.to_string()),
            Some("2026-12-17".to_string())
        );
        // ... and nothing that describes one filter.
        assert!(metadata.get("FILTER").is_none());

        for (path, long_edge) in [("preview", 32), ("thumbnail", 32)] {
            let (status, content_type, bytes) =
                get_bytes(&router, &format!("/api/images/{id}/{path}"), &alice).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert_eq!(content_type, "image/jpeg", "{path}");
            let decoded = image::load_from_memory(&bytes).unwrap();
            assert_eq!(decoded.width().max(decoded.height()), long_edge, "{path}");
        }

        // The component is still an ordinary image of its own.
        let (status, component) = send(
            &router,
            "GET",
            &format!("/api/images/{h}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(component["filename"], "IC 1848-H.fits");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_composites_of_the_same_stacks_do_not_share_a_picture() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, o, _s], sho_made) = sho(&router, &alice).await;
        let (status, hoo_made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]), "palette": "hoo" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{hoo_made}");
        // Same two stacks again, same palette: still its own file.
        let (_, again) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]), "palette": "hoo" }),
        )
        .await;
        let blobs: Vec<&str> = [&sho_made, &hoo_made, &again]
            .iter()
            .map(|m| m["blob_id"].as_str().unwrap())
            .collect();
        assert_ne!(blobs[0], blobs[1]);
        assert_ne!(blobs[1], blobs[2]);
        assert_eq!(hoo_made["filename"], "IC 1848 HOO.composite.json");

        let preview = |id: String| {
            let router = router.clone();
            let alice = alice.clone();
            async move {
                get_bytes(&router, &format!("/api/images/{id}/preview"), &alice)
                    .await
                    .2
            }
        };
        let sho_bytes = preview(sho_made["id"].as_str().unwrap().to_string()).await;
        let hoo_bytes = preview(hoo_made["id"].as_str().unwrap().to_string()).await;
        assert_ne!(sho_bytes, hoo_bytes);
        // One stack feeds all three.
        assert_eq!(
            repository::composites_of(&mut state.db.get().unwrap(), &h)
                .unwrap()
                .len(),
            3
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rendering_with_a_view_replaces_the_picture_and_marks_it_edited() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (_, made) = sho(&router, &alice).await;
        let id = made["id"].as_str().unwrap();
        let uri = format!("/api/composites/{id}/render");
        let before = get_bytes(&router, &format!("/api/images/{id}/preview"), &alice)
            .await
            .2;
        let blob_before = made["blob_id"].as_str().unwrap().to_string();

        // Swap the colours of S and O.
        let mut view = settings_of(&image_row(&state, id).unwrap()).unwrap().view;
        let (s_colour, o_colour) = (view.channels[0].color, view.channels[2].color);
        view.channels[0].color = o_colour;
        view.channels[2].color = s_colour;
        let (status, rendered) = send(
            &router,
            "POST",
            &uri,
            &alice,
            serde_json::json!({ "view": view }).to_string().into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{rendered}");
        // The manifest did not change, so neither did the file's identity.
        assert_eq!(rendered["blob_id"], blob_before.as_str());

        let after = get_bytes(&router, &format!("/api/images/{id}/preview"), &alice)
            .await
            .2;
        assert_ne!(before, after);
        let settings = settings_of(&image_row(&state, id).unwrap()).unwrap();
        assert!(settings.edited);
        assert_eq!(
            settings.palette, None,
            "hand-set colours are a custom palette"
        );
        assert_eq!(settings.view.channels[0].color, o_colour);

        // A preset by name; it stays edited.
        let (status, _) = send(
            &router,
            "POST",
            &uri,
            &alice,
            br#"{"palette":"sho"}"#.to_vec(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let settings = settings_of(&image_row(&state, id).unwrap()).unwrap();
        assert_eq!(settings.palette, Some(Palette::Sho));
        assert!(settings.edited);
        assert_eq!(
            get_bytes(&router, &format!("/api/images/{id}/preview"), &alice)
                .await
                .2,
            before
        );

        // No body: as stored.
        let (status, _) = send(&router, "POST", &uri, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::OK);

        // Not a composite, not yours, not there: all 404.
        let h = repository::components_of(&mut state.db.get().unwrap(), id).unwrap()[1]
            .component_id
            .clone();
        for (path, token) in [
            (format!("/api/composites/{h}/render"), &alice),
            (uri.clone(), &bob),
            ("/api/composites/nope/render".to_string(), &alice),
        ] {
            let (status, _) = send(&router, "POST", &path, token, vec![], &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }

        // A view the renderer would not accept is refused by name.
        let mut bad = settings.view.clone();
        bad.channels[0].color = [5.0, 0.0, 0.0];
        let (status, refused) = send(
            &router,
            "POST",
            &uri,
            &alice,
            serde_json::json!({ "view": bad }).to_string().into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused["error"], "invalid_view");
        let (status, refused) = send(
            &router,
            "POST",
            &uri,
            &alice,
            br#"{"view":{"channels":"no"}}"#.to_vec(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refused["error"], "invalid_view");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn requests_that_cannot_be_composited_are_refused_and_leave_nothing() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, o, _s], made) = sho(&router, &alice).await;
        let composite = made["id"].as_str().unwrap().to_string();
        let small = upload_filter(&router, &alice, "M 42", "O", 16).await;
        let png = {
            let img = image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            upload_bytes(&router, &alice, "snapshot.png", bytes.into_inner(), false)
                .await
                .0
        };
        let (alice_before, bob_before) = (image_count(&state, "alice"), image_count(&state, "bob"));

        let cases: Vec<(&str, &String, serde_json::Value, &str)> = vec![
            (
                "someone else's images",
                &bob,
                components(&[(&h, "H"), (&o, "O")]),
                "not found",
            ),
            (
                "one channel",
                &alice,
                components(&[(&h, "H")]),
                "at least two",
            ),
            (
                "a channel twice",
                &alice,
                components(&[(&h, "H"), (&o, "H")]),
                "twice",
            ),
            (
                "not a FITS",
                &alice,
                components(&[(&h, "H"), (&png, "O")]),
                "no FITS file",
            ),
            (
                "a composite inside",
                &alice,
                components(&[(&h, "H"), (&composite, "O")]),
                "cannot be a component",
            ),
            (
                "different sizes",
                &alice,
                components(&[(&h, "H"), (&small, "O")]),
                "same size",
            ),
            (
                "a missing image",
                &alice,
                components(&[(&h, "H"), ("nope", "O")]),
                "not found",
            ),
            (
                "a bad plane",
                &alice,
                serde_json::json!([
                    { "imageId": h, "channel": "H" },
                    { "imageId": o, "channel": "O", "sourcePlane": "X" }
                ]),
                "source plane",
            ),
            // Mono files have no R plane: found when the file is read.
            (
                "a plane the file lacks",
                &alice,
                serde_json::json!([
                    { "imageId": h, "channel": "H" },
                    { "imageId": o, "channel": "O", "sourcePlane": "R" }
                ]),
                "mono",
            ),
        ];
        for (name, token, components, expect) in cases {
            let (status, refused) = create(
                &router,
                token,
                serde_json::json!({ "components": components }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{name}: {refused}"
            );
            assert_eq!(refused["error"], "invalid_composite", "{name}");
            let message = refused["message"].as_str().unwrap();
            assert!(message.contains(expect), "{name}: {message}");
        }
        assert_eq!(image_count(&state, "alice"), alice_before);
        assert_eq!(image_count(&state, "bob"), bob_before);

        // Not signed in.
        let (status, _) = create(&router, "nope", serde_json::json!({ "components": [] })).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_render_per_user_at_a_time() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, o, _s], made) = sho(&router, &alice).await;
        let id = made["id"].as_str().unwrap();

        let held = state.processing.try_acquire("alice").unwrap();
        let (status, _) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        let (status, _) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/render"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        drop(held);

        // The slot is given back after a run, refused or not.
        let (status, _) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deleting_a_composite_releases_its_components() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, o, s], made) = sho(&router, &alice).await;
        let id = made["id"].as_str().unwrap();

        let (status, _) = send(
            &router,
            "DELETE",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert!(status.is_success(), "{status}");
        assert!(image_row(&state, id).is_none());
        for component in [&h, &o, &s] {
            assert!(image_row(&state, component).is_some());
            assert!(
                repository::composites_of(&mut state.db.get().unwrap(), component)
                    .unwrap()
                    .is_empty()
            );
        }

        // A component deleted from under a composite: it renders from what
        // is left, and says so when nothing is.
        let (_, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]) }),
        )
        .await;
        let id = made["id"].as_str().unwrap();
        let render = format!("/api/composites/{id}/render");
        send(
            &router,
            "DELETE",
            &format!("/api/images/{o}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        let (status, _) = send(&router, "POST", &render, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(channels_of(&state, id), ["H"]);
        send(
            &router,
            "DELETE",
            &format!("/api/images/{h}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        let (status, refused) = send(&router, "POST", &render, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(refused["message"]
            .as_str()
            .unwrap()
            .contains("no components left"));
    }

    // ---- automatic composites (composite::auto) ----

    use crate::composite::auto::{self, Outcome};

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_filter_makes_a_composite_and_a_third_extends_it() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let up = |name: &'static str, filter: &'static str, seed: u64| {
            let (router, alice) = (router.clone(), alice.clone());
            async move {
                upload_stack(
                    &router,
                    &alice,
                    name,
                    "IC 1848",
                    Some(filter),
                    NIGHT,
                    32,
                    seed,
                    true,
                )
                .await
            }
        };

        let h = up("IC 1848-H.fits", "H", 1).await;
        assert_eq!(auto_now(&state, "alice", &h).await, Outcome::NoSet);
        assert!(composites(&state, "alice").is_empty());

        let o = up("IC 1848-O.fits", "O", 2).await;
        eventually("a composite of H and O", || {
            composites(&state, "alice").len() == 1
        })
        .await;
        let made = composites(&state, "alice").remove(0);
        let settings = settings_of(&made).unwrap();
        assert!(settings.auto && !settings.edited);
        assert_eq!(settings.palette, Some(Palette::Hoo));
        assert_eq!(channels_of(&state, &made.id), ["H", "O"]);
        assert_eq!(made.filename, "IC 1848 HOO.composite.json");
        assert_eq!(
            auto_now(&state, "alice", &o).await,
            Outcome::UpToDate(made.id.clone())
        );

        // Filed in the night's session beside its stacks.
        let session_of = |image: &str| {
            let mut conn = state.db.get().unwrap();
            repository::get_image_collection_ids(&mut conn, image).unwrap()
        };
        assert_eq!(session_of(&h).len(), 1);
        assert_eq!(session_of(&made.id), session_of(&h));

        let blob_before = made.blob_id.clone();
        up("IC 1848-S.fits", "S", 3).await;
        eventually("S joins the composite", || {
            channels_of(&state, &made.id).len() == 3
        })
        .await;
        assert_eq!(
            composites(&state, "alice").len(),
            1,
            "extended, not a second one"
        );
        let extended = image_row(&state, &made.id).unwrap();
        assert_eq!(channels_of(&state, &made.id), ["S", "H", "O"]);
        assert_eq!(settings_of(&extended).unwrap().palette, Some(Palette::Sho));
        assert_eq!(extended.filename, "IC 1848 SHO.composite.json");
        assert_eq!(
            extended.description.as_deref(),
            Some("SHO composite of S, H, O")
        );
        assert_ne!(extended.blob_id, blob_before, "the manifest changed");
        assert_eq!(session_of(&made.id).len(), 1);
        let (status, _, bytes) =
            get_bytes(&router, &format!("/api/images/{}/preview", made.id), &alice).await;
        assert_eq!(status, StatusCode::OK);
        assert!(image::load_from_memory(&bytes).is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_upload_is_answered_before_its_composite_is_rendered() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        // Someone is processing: the slot is taken for the whole upload.
        let held = state.processing.try_acquire("alice").unwrap();
        upload_stack(
            &router,
            &alice,
            "M 42-H.fits",
            "M 42",
            Some("H"),
            NIGHT,
            32,
            1,
            false,
        )
        .await;
        upload_stack(
            &router,
            &alice,
            "M 42-O.fits",
            "M 42",
            Some("O"),
            NIGHT,
            32,
            2,
            false,
        )
        .await;
        // Both puts returned (upload_stack asserts 200) and nothing was rendered.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(composites(&state, "alice").is_empty());
        drop(held);
        eventually("the queued composite", || {
            composites(&state, "alice").len() == 1
        })
        .await;
        // Uploaded without the session log: the composite is in no collection either.
        let made = composites(&state, "alice").remove(0);
        assert!(
            repository::get_image_collection_ids(&mut state.db.get().unwrap(), &made.id)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_edited_composite_keeps_its_look_when_a_channel_arrives() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        upload_stack(
            &router,
            &alice,
            "X-H.fits",
            "X",
            Some("H"),
            NIGHT,
            32,
            1,
            false,
        )
        .await;
        upload_stack(
            &router,
            &alice,
            "X-O.fits",
            "X",
            Some("O"),
            NIGHT,
            32,
            2,
            false,
        )
        .await;
        eventually("the composite", || composites(&state, "alice").len() == 1).await;
        let id = composites(&state, "alice").remove(0).id;

        // The owner sets the look by hand.
        let mut view = settings_of(&image_row(&state, &id).unwrap()).unwrap().view;
        view.channels[0].auto = false;
        view.channels[0].mid = 0.2;
        view.channels[1].color = [0.1, 0.9, 1.0];
        view.saturation = 1.3;
        let body = serde_json::json!({ "view": view }).to_string().into_bytes();
        let uri = format!("/api/composites/{id}/render");
        for _ in 0..200 {
            let (status, _) = send(&router, "POST", &uri, &alice, body.clone(), &[]).await;
            if status == StatusCode::OK {
                break;
            }
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let edited = settings_of(&image_row(&state, &id).unwrap()).unwrap();
        assert!(edited.edited);

        upload_stack(
            &router,
            &alice,
            "X-S.fits",
            "X",
            Some("S"),
            NIGHT,
            32,
            3,
            false,
        )
        .await;
        eventually("S joins", || channels_of(&state, &id).len() == 3).await;
        let after = settings_of(&image_row(&state, &id).unwrap()).unwrap();
        assert!(after.edited && after.auto);
        // What was set is untouched; S is added after it, in its default colour.
        assert_eq!(after.view.channels[..2], edited.view.channels[..]);
        assert_eq!(after.view.saturation, 1.3);
        assert_eq!(after.view.channels[2].id, "S");
        assert_eq!(after.view.channels[2].color, [1.0, 0.0, 0.0]);
        assert!(after.view.channels[2].enabled);
        assert_eq!(channels_of(&state, &id), ["H", "O", "S"]);
        assert_eq!(after.palette, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_deleted_automatic_composite_is_not_made_again() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let h = upload_stack(
            &router,
            &alice,
            "Y-H.fits",
            "Y",
            Some("H"),
            NIGHT,
            32,
            1,
            false,
        )
        .await;
        upload_stack(
            &router,
            &alice,
            "Y-O.fits",
            "Y",
            Some("O"),
            NIGHT,
            32,
            2,
            false,
        )
        .await;
        eventually("the composite", || composites(&state, "alice").len() == 1).await;
        let id = composites(&state, "alice").remove(0).id;

        let (status, _) = send(
            &router,
            "DELETE",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert!(status.is_success());
        assert_eq!(auto_now(&state, "alice", &h).await, Outcome::Dismissed);

        let s = upload_stack(
            &router,
            &alice,
            "Y-S.fits",
            "Y",
            Some("S"),
            NIGHT,
            32,
            3,
            false,
        )
        .await;
        assert_eq!(auto_now(&state, "alice", &s).await, Outcome::Dismissed);
        assert!(composites(&state, "alice").is_empty());

        // Making one by hand is still the owner's to do, and deleting that
        // one marks nothing.
        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&s, "S")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(
            settings_of(&image_row(&state, made["id"].as_str().unwrap()).unwrap())
                .unwrap()
                .auto,
            false
        );

        // Another target is unaffected by the dismissal.
        upload_stack(
            &router,
            &alice,
            "Z-H.fits",
            "Z",
            Some("H"),
            NIGHT,
            32,
            4,
            false,
        )
        .await;
        let z = upload_stack(
            &router,
            &alice,
            "Z-O.fits",
            "Z",
            Some("O"),
            NIGHT,
            32,
            5,
            false,
        )
        .await;
        assert!(matches!(
            auto_now(&state, "alice", &z).await,
            Outcome::Created(_) | Outcome::UpToDate(_)
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_stacks_of_one_target_night_and_size_are_combined() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let h = upload_stack(
            &router,
            &alice,
            "T-H.fits",
            "T",
            Some("H"),
            NIGHT,
            32,
            1,
            false,
        )
        .await;
        // Next night (after local noon), another size, another target,
        // no filter role, someone else's library: none of them joins H.
        let others = [
            (
                "T-O.fits",
                "T",
                Some("O"),
                "2026-12-19T03:10:00",
                32,
                &alice,
            ),
            ("T-S.fits", "T", Some("S"), NIGHT, 16, &alice),
            ("U-O.fits", "U", Some("O"), NIGHT, 32, &alice),
            (
                "Stacked_30_T_10.0s_IRCUT.fit",
                "T",
                Some("IRCUT"),
                NIGHT,
                32,
                &alice,
            ),
            ("T-L.fits", "T", Some("L"), NIGHT, 32, &alice),
            ("T-nofilter.fits", "T", None, NIGHT, 32, &alice),
            ("T-O.fits", "T", Some("O"), NIGHT, 32, &bob),
        ];
        for (i, (name, object, filter, date, size, token)) in others.into_iter().enumerate() {
            upload_stack(
                &router,
                token,
                name,
                object,
                filter,
                date,
                size,
                10 + i as u64,
                false,
            )
            .await;
        }
        assert_eq!(auto_now(&state, "alice", &h).await, Outcome::NoSet);
        assert!(auto::sets(&mut state.db.get().unwrap(), "alice")
            .unwrap()
            .is_empty());
        assert!(composites(&state, "alice").is_empty());
        assert!(composites(&state, "bob").is_empty());

        // A hidden stack is out of it too.
        let o = upload_stack(
            &router,
            &alice,
            "T-O2.fits",
            "T",
            Some("O"),
            NIGHT,
            32,
            30,
            false,
        )
        .await;
        eventually("H and O combine", || composites(&state, "alice").len() == 1).await;
        let id = composites(&state, "alice").remove(0).id;
        send(
            &router,
            "DELETE",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        {
            use crate::db::schema::images;
            use diesel::prelude::*;
            let mut conn = state.db.get().unwrap();
            // Clear the dismissal to isolate what hiding does.
            for image in [&h, &o] {
                let row = repository::get_image_by_id(&mut conn, image)
                    .unwrap()
                    .unwrap();
                let mut metadata: serde_json::Value =
                    serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
                metadata
                    .as_object_mut()
                    .unwrap()
                    .remove(auto::DISMISSED_KEY);
                diesel::update(images::table.find(image))
                    .set(images::metadata.eq(Some(metadata.to_string())))
                    .execute(&mut conn)
                    .unwrap();
            }
            diesel::update(images::table.find(&o))
                .set(images::hidden.eq(true))
                .execute(&mut conn)
                .unwrap();
        }
        assert_eq!(auto_now(&state, "alice", &h).await, Outcome::NoSet);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_newer_stack_of_a_filter_replaces_the_older_one() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let h1 = upload_stack(
            &router,
            &alice,
            "V-H.fits",
            "V",
            Some("H"),
            NIGHT,
            32,
            1,
            false,
        )
        .await;
        upload_stack(
            &router,
            &alice,
            "V-O.fits",
            "V",
            Some("O"),
            NIGHT,
            32,
            2,
            false,
        )
        .await;
        eventually("the composite", || composites(&state, "alice").len() == 1).await;
        let id = composites(&state, "alice").remove(0).id;
        let h_of = |state: &DaemonState| {
            repository::components_of(&mut state.db.get().unwrap(), &id)
                .unwrap()
                .into_iter()
                .find(|c| c.channel == "H")
                .unwrap()
                .component_id
        };
        assert_eq!(h_of(&state), h1);

        // The live stack grew and was uploaded again: new content, new row.
        // created_at has one-second resolution, so step past it.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let h2 = upload_stack(
            &router,
            &alice,
            "V-H.fits",
            "V",
            Some("H"),
            NIGHT,
            32,
            9,
            false,
        )
        .await;
        assert_ne!(h1, h2);
        eventually("the newer H is used", || h_of(&state) == h2).await;
        assert_eq!(composites(&state, "alice").len(), 1);
        assert_eq!(channels_of(&state, &id), ["H", "O"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn osc_plane_files_combine_only_as_a_full_triple() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        // No FILTER card on these: the role is in the name.
        let r = upload_stack(
            &router,
            &alice,
            "SH2-240-R_OSC.fits",
            "SH2-240",
            None,
            NIGHT,
            32,
            1,
            false,
        )
        .await;
        let g = upload_stack(
            &router,
            &alice,
            "SH2-240-G_OSC.fits",
            "SH2-240",
            None,
            NIGHT,
            32,
            2,
            false,
        )
        .await;
        assert_eq!(auto_now(&state, "alice", &g).await, Outcome::NoSet);
        upload_stack(
            &router,
            &alice,
            "SH2-240-B_OSC.fits",
            "SH2-240",
            None,
            NIGHT,
            32,
            3,
            false,
        )
        .await;
        eventually("the RGB composite", || {
            composites(&state, "alice").len() == 1
        })
        .await;
        let made = composites(&state, "alice").remove(0);
        let settings = settings_of(&made).unwrap();
        assert_eq!(settings.palette, Some(Palette::Rgb));
        assert!(settings.view.linked);
        assert_eq!(channels_of(&state, &made.id), ["R", "G", "B"]);
        assert_eq!(made.filename, "SH2-240 RGB.composite.json");

        // A narrowband stack of the same target and night is another family.
        let h = upload_stack(
            &router,
            &alice,
            "SH2-240-H.fits",
            "SH2-240",
            Some("H"),
            NIGHT,
            32,
            4,
            false,
        )
        .await;
        assert_eq!(auto_now(&state, "alice", &h).await, Outcome::NoSet);
        assert_eq!(
            auto_now(&state, "alice", &r).await,
            Outcome::UpToDate(made.id.clone())
        );
    }

    // ---- components in lists (api::ComponentLinks) ----

    #[tokio::test(flavor = "multi_thread")]
    async fn image_json_says_what_a_composite_is_made_of_and_what_a_stack_feeds() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, o, s], made) = sho(&router, &alice).await;
        let id = made["id"].as_str().unwrap().to_string();

        // The create response already carries the components, in order.
        let listed = |value: &serde_json::Value| -> Vec<(String, String)> {
            value["components"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    (
                        c["channel"].as_str().unwrap().to_string(),
                        c["image_id"].as_str().unwrap().to_string(),
                    )
                })
                .collect()
        };
        let expected = vec![
            ("S".to_string(), s.clone()),
            ("H".to_string(), h.clone()),
            ("O".to_string(), o.clone()),
        ];
        assert_eq!(listed(&made), expected);
        assert_eq!(made["components"][0]["source_plane"], "L");
        assert_eq!(made["components"][2]["position"], 2);
        assert_eq!(made["component_of"], serde_json::json!([]));

        let (status, list) =
            send(&router, "GET", "/api/images?limit=50", &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::OK);
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        for item in items {
            let item_id = item["id"].as_str().unwrap();
            if item_id == id {
                assert_eq!(listed(item), expected);
                assert_eq!(item["component_of"], serde_json::json!([]));
            } else {
                assert_eq!(item["component_of"], serde_json::json!([id]), "{item_id}");
                assert_eq!(item["components"], serde_json::json!([]));
            }
        }

        // One image, by id.
        let (_, one) = send(
            &router,
            "GET",
            &format!("/api/images/{h}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(one["component_of"], serde_json::json!([id]));
        let (_, one) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(listed(&one), expected);

        // A composite carries the exposure behind it: 3 stacks of 17 x 90 s.
        let row = image_row(&state, &id).unwrap();
        let metadata: serde_json::Value =
            serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["total_integration_time"], 3.0 * 17.0 * 90.0);

        // Deleted: its stacks are plain images again.
        send(
            &router,
            "DELETE",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        let (_, list) = send(&router, "GET", "/api/images?limit=50", &alice, vec![], &[]).await;
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert!(items
            .iter()
            .all(|i| i["component_of"] == serde_json::json!([])));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_shows_the_composite_in_place_of_its_stacks() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        // Uploaded into the observation log: automation composites them
        // and files the composite beside them.
        upload_stack(
            &router,
            &alice,
            "W-H.fits",
            "W",
            Some("H"),
            NIGHT,
            32,
            1,
            true,
        )
        .await;
        let o = upload_stack(
            &router,
            &alice,
            "W-O.fits",
            "W",
            Some("O"),
            NIGHT,
            32,
            2,
            true,
        )
        .await;
        eventually("the composite", || composites(&state, "alice").len() == 1).await;
        let id = composites(&state, "alice").remove(0).id;
        let session = repository::get_image_collection_ids(&mut state.db.get().unwrap(), &o)
            .unwrap()
            .remove(0);
        eventually("the composite is filed", || {
            repository::is_image_in_collection(&mut state.db.get().unwrap(), &session, &id).unwrap()
        })
        .await;

        let (status, detail) = send(
            &router,
            "GET",
            &format!("/api/collections/{session}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        let images = detail["images"].as_array().unwrap();
        assert_eq!(images.len(), 1, "{detail}");
        assert_eq!(images[0]["id"], id.as_str());
        assert_eq!(images[0]["components"].as_array().unwrap().len(), 2);
    }

    /// A composite has no pixels to solve: its page's Plate Solve solves
    /// the reference stack, and the composite takes that solution in place
    /// of whatever it had, with its old object annotations dropped.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_composite_is_solved_through_its_reference_stack() {
        let (state, tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        // O first, so "the H stack" and "the first stack" are two answers
        let o = upload_filter(&router, &alice, "IC 1848", "O", 32).await;
        let h = upload_filter(&router, &alice, "IC 1848", "H", 32).await;
        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&o, "O"), (&h, "H")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().unwrap().to_string();

        let reference =
            crate::composite::store::reference_component(&mut state.db.get().unwrap(), &id)
                .unwrap()
                .unwrap();
        assert_eq!(reference.id, h, "the H stack, not the first one");
        // Without H, the first component
        let s = upload_filter(&router, &alice, "IC 1848", "S", 32).await;
        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&o, "O"), (&s, "S")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let no_h = made["id"].as_str().unwrap().to_string();
        assert_eq!(
            crate::composite::store::reference_component(&mut state.db.get().unwrap(), &no_h)
                .unwrap()
                .unwrap()
                .id,
            o
        );
        assert!(crate::composite::store::reference_component(
            &mut state.db.get().unwrap(),
            "nothing"
        )
        .unwrap()
        .is_none());

        // The flag behind the web's Plate Solve button: a composite with
        // components, on a server that has a solver database
        let (_, row) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(row["solvable"], false, "no solver database on this server");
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
        let solving = crate::daemon::router(with_db);
        let (_, row) = send(
            &solving,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(row["solvable"], true);
        assert_eq!(row["processable"], false, "it still has no FITS of its own");
        let (_, listed) = send(&solving, "GET", "/api/images", &alice, vec![], &[]).await;
        let in_list = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id.as_str())
            .unwrap();
        assert_eq!(in_list["solvable"], true);

        // The route gets past "no FITS asset" for a composite: without a
        // database it stops at the solver, as it does for a stack
        let (status, body) = send(
            &router,
            "POST",
            &format!("/api/images/{id}/plate-solve"),
            &alice,
            b"{}".to_vec(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

        // The composite has an older solution and objects placed by it
        let stored = |id: &str| -> serde_json::Value {
            serde_json::from_str(image_row(&state, id).unwrap().metadata.as_deref().unwrap())
                .unwrap()
        };
        let mut metadata = stored(&id);
        metadata["plate_solve"] = serde_json::json!({ "center_ra": 1.0, "center_dec": 2.0 });
        diesel::update(images::table.find(&id))
            .set((
                images::metadata.eq(Some(metadata.to_string())),
                images::annotations.eq(Some("[{\"name\":\"M 1\"}]")),
            ))
            .execute(&mut state.db.get().unwrap())
            .unwrap();

        // The stack is solved (the solver itself needs a star database;
        // what it stores is this)
        let mut metadata = stored(&h);
        metadata["plate_solve"] = serde_json::json!({
            "center_ra": 43.0, "center_dec": 60.0, "width_deg": 1.0, "height_deg": 1.0,
        });
        diesel::update(images::table.find(&h))
            .set((
                images::metadata.eq(Some(metadata.to_string())),
                images::location.eq(Some("RA: 43".to_string())),
            ))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
        let h_row = image_row(&state, &h).unwrap();

        let taken =
            crate::composite::store::take_plate_solve(&mut state.db.get().unwrap(), &id, &h_row)
                .unwrap()
                .unwrap();
        assert_eq!(taken.id, id);
        assert_eq!(stored(&id)["plate_solve"]["center_ra"], 43.0, "replaced");
        assert_eq!(taken.location.as_deref(), Some("RA: 43"));
        assert_eq!(taken.annotations, None, "placed by the old solution");
        // What else the composite's metadata held is still there
        assert!(stored(&id).get("composite").is_some());

        // A stack without a solution gives nothing and changes nothing
        let o_row = image_row(&state, &o).unwrap();
        assert!(crate::composite::store::take_plate_solve(
            &mut state.db.get().unwrap(),
            &id,
            &o_row
        )
        .unwrap()
        .is_none());
        assert_eq!(stored(&id)["plate_solve"]["center_ra"], 43.0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_composite_takes_the_plate_solution_of_its_components() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let solved = |id: &str| -> Option<serde_json::Value> {
            let row = image_row(&state, id)?;
            let metadata: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref()?).ok()?;
            metadata.get("plate_solve").cloned()
        };
        let solve = |id: &str, ra: f64| {
            let row = image_row(&state, id).unwrap();
            let mut metadata: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
            metadata["plate_solve"] = serde_json::json!({ "center_ra": ra, "center_dec": 60.0 });
            let mut conn = state.db.get().unwrap();
            diesel::update(images::table.find(id))
                .set((
                    images::metadata.eq(Some(metadata.to_string())),
                    images::location.eq(Some(format!("RA: {ra}"))),
                ))
                .execute(&mut conn)
                .unwrap();
            images::table.find(id).first::<Image>(&mut conn).unwrap()
        };

        // Solved before the composite exists: inherited at creation, from
        // whichever component has it (here O, not the H reference).
        let h = upload_filter(&router, &alice, "IC 1848", "H", 32).await;
        let o = upload_filter(&router, &alice, "IC 1848", "O", 32).await;
        solve(&o, 43.0);
        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let first = made["id"].as_str().unwrap().to_string();
        assert_eq!(solved(&first).unwrap()["center_ra"], 43.0);
        assert_eq!(
            image_row(&state, &first).unwrap().location.as_deref(),
            Some("RA: 43")
        );

        // Solved afterwards: shared with the composites that have none,
        // and never over a solution a composite already has.
        let s = upload_filter(&router, &alice, "IC 1848", "S", 32).await;
        let (_, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&s, "S")]) }),
        )
        .await;
        let second = made["id"].as_str().unwrap().to_string();
        assert!(solved(&second).is_none());
        let h_row = solve(&h, 44.0);
        let shared =
            crate::composite::store::share_plate_solve(&mut state.db.get().unwrap(), &h_row)
                .unwrap();
        assert_eq!(shared, 1);
        assert_eq!(solved(&second).unwrap()["center_ra"], 44.0);
        assert_eq!(solved(&first).unwrap()["center_ra"], 43.0);
        assert_eq!(
            image_row(&state, &second).unwrap().location.as_deref(),
            Some("RA: 44")
        );
    }

    // ---- backfill ----

    /// A stack that was in the library before composites existed: stored
    /// without a filter (so nothing was combined when it arrived), then
    /// given one.
    async fn old_stack(
        state: &Arc<DaemonState>,
        router: &axum::Router,
        token: &str,
        object: &str,
        filter: &str,
        date_obs: &str,
        seed: u64,
    ) -> String {
        let id = upload_stack(
            router,
            token,
            &format!("{object} {filter}.fits"),
            object,
            None,
            date_obs,
            32,
            seed,
            true,
        )
        .await;
        // The upload's own pass reads the row some time after the upload
        // is answered: let it see the stack as it arrived, without a
        // filter, before the filter is written.
        eventually("the upload's pass is over", || {
            state.processing.background_passes() == 0
        })
        .await;
        let row = image_row(state, &id).unwrap();
        let mut metadata: serde_json::Value =
            serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        metadata["FILTER"] = serde_json::json!(filter);
        diesel::update(images::table.find(&id))
            .set(images::metadata.eq(Some(metadata.to_string())))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
        id
    }

    async fn backfill(
        router: &axum::Router,
        token: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
        let (status, report) = send(
            router,
            "POST",
            "/api/composites/backfill",
            token,
            body.to_string().into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{report}");
        report
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backfill_makes_the_composites_a_library_lacks() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        const LATER: &str = "2026-12-19T03:10:00";
        // Two sets from before the feature, on two nights…
        let h = old_stack(&state, &router, &alice, "IC 1848", "H", NIGHT, 1).await;
        let o = old_stack(&state, &router, &alice, "IC 1848", "O", NIGHT, 2).await;
        let s = old_stack(&state, &router, &alice, "IC 1848", "S", NIGHT, 3).await;
        old_stack(&state, &router, &alice, "M 42", "H", LATER, 4).await;
        old_stack(&state, &router, &alice, "M 42", "O", LATER, 5).await;
        // …a lone stack, and a set that got its composite as it arrived.
        old_stack(&state, &router, &alice, "NGC 1499", "H", LATER, 6).await;
        upload_stack(
            &router,
            &alice,
            "R-H.fits",
            "Rosette",
            Some("H"),
            LATER,
            32,
            7,
            true,
        )
        .await;
        let last = upload_stack(
            &router,
            &alice,
            "R-O.fits",
            "Rosette",
            Some("O"),
            LATER,
            32,
            8,
            true,
        )
        .await;
        auto_now(&state, "alice", &last).await;
        assert_eq!(composites(&state, "alice").len(), 1);

        // A dry run lists the two and writes nothing.
        let dry = backfill(&router, &alice, serde_json::json!({ "dry_run": true })).await;
        assert_eq!(dry["dryRun"], true);
        let planned = dry["planned"].as_array().unwrap();
        assert_eq!(planned.len(), 2, "{dry}");
        assert_eq!(planned[0]["targetName"], "IC 1848");
        assert_eq!(planned[0]["sessionDate"], "2026-12-17");
        assert_eq!(planned[0]["channels"], serde_json::json!(["H", "O", "S"]));
        assert_eq!(planned[0]["palette"], "sho");
        assert_eq!(planned[0]["action"], "create");
        assert_eq!(planned[0]["components"].as_array().unwrap().len(), 3);
        assert_eq!(planned[1]["targetName"], "M 42");
        assert_eq!(planned[1]["palette"], "hoo");
        assert_eq!(dry["created"], 0);
        assert_eq!(composites(&state, "alice").len(), 1);

        // Someone else's library has nothing to do.
        let other = backfill(&router, &bob, serde_json::json!({})).await;
        assert_eq!(other["planned"], serde_json::json!([]));

        // One set by key, as the CLI works through a plan.
        let key = planned[1]["key"].as_str().unwrap();
        let one = backfill(&router, &alice, serde_json::json!({ "only": [key] })).await;
        assert_eq!(one["created"], 1, "{one}");
        assert_eq!(one["planned"].as_array().unwrap().len(), 1);
        assert_eq!(composites(&state, "alice").len(), 2);

        // The rest, with an empty body.
        let (status, rest) = send(
            &router,
            "POST",
            "/api/composites/backfill",
            &alice,
            vec![],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{rest}");
        assert_eq!(rest["created"], 1, "{rest}");
        assert_eq!(rest["failed"], serde_json::json!([]));
        let made = rest["done"][0]["compositeId"].as_str().unwrap();
        assert_eq!(channels_of(&state, made), ["S", "H", "O"]);
        let row = image_row(&state, made).unwrap();
        assert!(settings_of(&row).unwrap().auto);
        // Filed into the night's session beside its stacks.
        let mut conn = state.db.get().unwrap();
        let session = repository::get_image_collection_ids(&mut conn, &h)
            .unwrap()
            .remove(0);
        assert!(repository::is_image_in_collection(&mut conn, &session, made).unwrap());
        drop(conn);
        let _ = (&o, &s);

        // Again: nothing left.
        let again = backfill(&router, &alice, serde_json::json!({})).await;
        assert_eq!(again["planned"], serde_json::json!([]));
        assert_eq!(again["created"], 0);
        assert_eq!(composites(&state, "alice").len(), 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backfill_reports_a_set_that_fails_and_makes_the_others() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        const LATER: &str = "2026-12-19T03:10:00";
        let broken = old_stack(&state, &router, &alice, "IC 1848", "H", NIGHT, 1).await;
        old_stack(&state, &router, &alice, "IC 1848", "O", NIGHT, 2).await;
        old_stack(&state, &router, &alice, "M 42", "H", LATER, 4).await;
        old_stack(&state, &router, &alice, "M 42", "O", LATER, 5).await;
        // The first set's H stack points at bytes that are not there.
        let row = image_row(&state, &broken).unwrap();
        let mut metadata: serde_json::Value =
            serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        metadata["hoardfs"]["hfs_path"] = serde_json::json!("/2026-12/gone.fits");
        diesel::update(images::table.find(&broken))
            .set(images::metadata.eq(Some(metadata.to_string())))
            .execute(&mut state.db.get().unwrap())
            .unwrap();

        let report = backfill(&router, &alice, serde_json::json!({})).await;
        assert_eq!(report["planned"].as_array().unwrap().len(), 2, "{report}");
        assert_eq!(report["created"], 1, "{report}");
        let failed = report["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 1, "{report}");
        assert_eq!(failed[0]["targetName"], "IC 1848");
        assert_eq!(failed[0]["sessionDate"], "2026-12-17");
        assert!(!failed[0]["error"].as_str().unwrap().is_empty());
        let made = composites(&state, "alice");
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].summary.as_deref(), Some("M 42"));
        // The slot is free again after a failure.
        assert!(state.processing.try_acquire("alice").is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backfill_completes_a_composite_that_is_behind_and_respects_a_dismissal() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        const LATER: &str = "2026-12-19T03:10:00";
        // H+O composited as they arrived; S was in the library unlabelled.
        upload_stack(
            &router,
            &alice,
            "W-H.fits",
            "W",
            Some("H"),
            NIGHT,
            32,
            1,
            true,
        )
        .await;
        let o = upload_stack(
            &router,
            &alice,
            "W-O.fits",
            "W",
            Some("O"),
            NIGHT,
            32,
            2,
            true,
        )
        .await;
        auto_now(&state, "alice", &o).await;
        let id = composites(&state, "alice").remove(0).id;
        assert_eq!(channels_of(&state, &id), ["H", "O"]);
        old_stack(&state, &router, &alice, "W", "S", NIGHT, 3).await;
        // A set whose automatic composite its owner deleted.
        upload_stack(
            &router,
            &alice,
            "X-H.fits",
            "X",
            Some("H"),
            LATER,
            32,
            4,
            true,
        )
        .await;
        let x = upload_stack(
            &router,
            &alice,
            "X-O.fits",
            "X",
            Some("O"),
            LATER,
            32,
            5,
            true,
        )
        .await;
        auto_now(&state, "alice", &x).await;
        let unwanted = composites(&state, "alice")
            .into_iter()
            .find(|c| c.summary.as_deref() == Some("X"))
            .unwrap()
            .id;
        let (status, _) = send(
            &router,
            "DELETE",
            &format!("/api/images/{unwanted}"),
            &alice,
            vec![],
            &[],
        )
        .await;
        assert!(status.is_success());

        let dry = backfill(&router, &alice, serde_json::json!({ "dry_run": true })).await;
        let planned = dry["planned"].as_array().unwrap();
        assert_eq!(planned.len(), 1, "{dry}");
        assert_eq!(planned[0]["action"], "update");
        assert_eq!(planned[0]["targetName"], "W");

        let report = backfill(&router, &alice, serde_json::json!({})).await;
        assert_eq!(report["updated"], 1, "{report}");
        assert_eq!(report["created"], 0);
        assert_eq!(report["done"][0]["compositeId"], id.as_str());
        assert_eq!(channels_of(&state, &id), ["S", "H", "O"]);
        assert_eq!(composites(&state, "alice").len(), 1);
    }

    // ---- channel alignment (composite::align) ----
    use crate::composite::align::tests::{centroid, centroid_at, star_field};
    use crate::composite::manifest::{Manifest, Transform};

    const STARS: usize = 160;

    /// A stack of one star field, its stars `shift` pixels from where the
    /// field has them: the same sky through another filter, registered a
    /// little off.
    fn star_stack(filter: &str, night: &str, shift: (f64, f64), seed: u64) -> Vec<u8> {
        let pixels: Vec<f32> = star_field(STARS, STARS, 7, seed, shift, 40)
            .into_iter()
            .map(|v| (v * 20000.0) as f32)
            .collect();
        crate::daemon::upload::tests::stack_fits(
            "IC 1848",
            Some(filter),
            night,
            STARS,
            STARS,
            &pixels,
        )
    }

    /// The composite's stored manifest.
    async fn manifest_of(state: &Arc<DaemonState>, user: &str, composite: &str) -> Manifest {
        let image = image_row(state, composite).unwrap();
        let path = crate::commands::hoardfs::resolve_hfs_path(&image).unwrap();
        let rt = tokio::runtime::Handle::current();
        let (state, user) = (state.clone(), user.to_string());
        tokio::task::spawn_blocking(move || {
            crate::composite::store::read_manifest(&state, &rt, &user, &path).unwrap()
        })
        .await
        .unwrap()
    }

    /// The transform recorded for `image` in `manifest`.
    fn transform_of(manifest: &Manifest, image: &str) -> Transform {
        manifest
            .sources
            .iter()
            .find(|s| s.image_id == image)
            .unwrap_or_else(|| panic!("{image} is not a source"))
            .transform
    }

    fn assert_translate(transform: Transform, (dx, dy): (f64, f64), what: &str) {
        match transform {
            Transform::Translate { dx: x, dy: y } => assert!(
                (x - dx).abs() < 0.3 && (y - dy).abs() < 0.3,
                "{what}: ({x}, {y}), wanted ({dx}, {dy})"
            ),
            Transform::Identity => panic!("{what}: left where it was"),
        }
    }

    /// The planes the live editor is sent for a composite, by channel id,
    /// with their ETag.
    async fn editor_planes(
        router: &axum::Router,
        token: &str,
        composite: &str,
    ) -> (String, Vec<(String, Vec<f64>)>) {
        editor_planes_with(router, token, composite, "").await
    }

    /// The same with a query string (`?prep=…`).
    async fn editor_planes_with(
        router: &axum::Router,
        token: &str,
        composite: &str,
        query: &str,
    ) -> (String, Vec<(String, Vec<f64>)>) {
        let (etag, size, planes) = editor_payload(router, token, composite, query).await;
        assert_eq!(size, (STARS, STARS), "sent at full size");
        (etag, planes)
    }

    /// The live editor's payload read: its ETag, the size of its planes
    /// and the planes by channel id.
    async fn editor_payload(
        router: &axum::Router,
        token: &str,
        composite: &str,
        query: &str,
    ) -> (String, (usize, usize), Vec<(String, Vec<f64>)>) {
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/api/images/{composite}/stretch-data{query}"))
                    .header("Authorization", format!("Bearer {token}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let etag = resp.headers()["etag"].to_str().unwrap().to_string();
        let payload = to_bytes(resp.into_body(), 8 << 20).await.unwrap().to_vec();
        let (header, rest) = payload_header(&payload);
        assert_eq!(header["pixelFormat"], "f32");
        let ids: Vec<String> = serde_json::from_value(header["channelIds"].clone()).unwrap();
        let (width, height) = (
            header["width"].as_u64().unwrap() as usize,
            header["height"].as_u64().unwrap() as usize,
        );
        assert_eq!(
            (header["fullWidth"].as_u64(), header["fullHeight"].as_u64()),
            (Some(width as u64), Some(height as u64)),
            "small enough to be sent whole"
        );
        let bins = header["histBins"].as_u64().unwrap() as usize;
        let pixels = &payload[payload.len() - rest + ids.len() * bins * 4..];
        let planes = ids
            .into_iter()
            .enumerate()
            .map(|(index, id)| {
                let plane: Vec<f64> = pixels[index * width * height * 4..][..width * height * 4]
                    .chunks_exact(4)
                    .map(|b| f64::from(f32::from_le_bytes(b.try_into().unwrap())))
                    .collect();
                (id, plane)
            })
            .collect();
        (etag, (width, height), planes)
    }

    /// Where the star in the middle of the field sits in each plane the
    /// live editor is sent, by channel id. A composite cropped to what
    /// its channels share has the star that much nearer its corner.
    async fn star_in_planes(
        state: &DaemonState,
        router: &axum::Router,
        token: &str,
        composite: &str,
    ) -> Vec<(String, (f64, f64))> {
        let crop = settings_of(&image_row(state, composite).unwrap())
            .unwrap()
            .crop;
        let (_, (width, height), planes) = editor_payload(router, token, composite, "").await;
        let (x, y) = match crop {
            Some(crop) => {
                assert_eq!((width, height), (crop.width as usize, crop.height as usize));
                (crop.x as usize, crop.y as usize)
            }
            None => {
                assert_eq!((width, height), (STARS, STARS), "sent at full size");
                (0, 0)
            }
        };
        planes
            .into_iter()
            .map(|(id, plane)| {
                let at = centroid_at(&plane, width, (STARS / 2 - x, STARS / 2 - y), 8);
                (id, at)
            })
            .collect()
    }

    fn assert_together(stars: &[(String, (f64, f64))], what: &str) {
        let (_, first) = &stars[0];
        for (id, at) in stars {
            assert!(
                (at.0 - first.0).abs() < 0.3 && (at.1 - first.1).abs() < 0.3,
                "{what}: {id} at {at:?}, {} at {first:?}",
                stars[0].0
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn channels_are_lined_up_when_a_composite_is_made_and_stay_so() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        // A night each, so automation leaves these alone
        let up = |filter: &'static str, night: &'static str, shift, seed| {
            let (router, alice) = (router.clone(), alice.clone());
            async move {
                let bytes = star_stack(filter, night, shift, seed);
                upload_bytes(
                    &router,
                    &alice,
                    &format!("IC 1848-{filter}.fits"),
                    bytes,
                    false,
                )
                .await
                .0
            }
        };
        let h = up("H", NIGHT, (0.0, 0.0), 1).await;
        let o = up("O", "2026-12-21T03:10:00", (2.0, 1.0), 2).await;
        let s = up("S", "2026-12-22T03:10:00", (-3.0, 2.0), 3).await;

        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O"), (&s, "S")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().unwrap().to_string();

        // Measured against hydrogen and written down
        let manifest = manifest_of(&state, "alice", &id).await;
        assert_eq!(transform_of(&manifest, &h), Transform::Identity);
        assert_translate(transform_of(&manifest, &o), (2.0, 1.0), "O");
        assert_translate(transform_of(&manifest, &s), (-3.0, 2.0), "S");
        // A few pixels are not worth a size of its own: the whole frame
        assert_eq!(manifest.crop, None);
        let row = image_row(&state, &id).unwrap();
        assert_eq!(settings_of(&row).unwrap().crop, None);
        assert!(!row.metadata.unwrap().contains("\"crop\""));

        // The planes the live editor gets are in place…
        let stars = star_in_planes(&state, &router, &alice, &id).await;
        assert_eq!(
            stars.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            ["S", "H", "O"]
        );
        assert_together(&stars, "stretch-data");

        // …and so is the picture: in HOO hydrogen is red, oxygen green.
        let (status, rendered) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/render"),
            &alice,
            serde_json::json!({ "palette": "hoo" })
                .to_string()
                .into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{rendered}");
        let (status, _, bytes) =
            get_bytes(&router, &format!("/api/images/{id}/preview"), &alice).await;
        assert_eq!(status, StatusCode::OK);
        let picture = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(picture.width() as usize, STARS, "the preview is not scaled");
        let colour = |c: usize| -> Vec<f64> {
            picture
                .pixels()
                .map(|p| f64::from(p.0[c]) / 255.0)
                .collect()
        };
        let (red, green) = (
            centroid(&colour(0), STARS, 8),
            centroid(&colour(1), STARS, 8),
        );
        assert!(
            (red.0 - green.0).abs() < 0.5 && (red.1 - green.1).abs() < 0.5,
            "red at {red:?}, green at {green:?}"
        );

        // Rendering again measured nothing and moved nothing.
        assert_eq!(manifest_of(&state, "alice", &id).await, manifest);
        assert_together(
            &star_in_planes(&state, &router, &alice, &id).await,
            "after a render",
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stacks_on_different_frames_are_lined_up_and_can_be_measured_again() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        // Large enough for the coarse pass; a night each.
        const WIDE: usize = 720;
        const TALL: usize = 600;
        let stack = |filter: &str, night: &str, shift, seed| {
            let pixels: Vec<f32> = star_field(WIDE, TALL, 7, seed, shift, 300)
                .into_iter()
                .map(|v| (v * 20000.0) as f32)
                .collect();
            crate::daemon::upload::tests::stack_fits(
                "NGC 1499",
                Some(filter),
                night,
                WIDE,
                TALL,
                &pixels,
            )
        };
        let h = upload_bytes(
            &router,
            &alice,
            "NGC 1499-H.fits",
            stack("H", NIGHT, (0.0, 0.0), 1),
            false,
        )
        .await
        .0;
        let s = upload_bytes(
            &router,
            &alice,
            "NGC 1499-S.fits",
            stack("S", "2026-12-22T03:10:00", (-58.0, 10.0), 2),
            false,
        )
        .await
        .0;
        // Hydrogen is plate solved, over its whole frame.
        let solution = serde_json::json!({
            "center_ra": 60.0, "center_dec": 36.0, "pixel_scale": 3.6, "rotation": 0.0,
            "width_deg": WIDE as f64 * 0.001, "height_deg": TALL as f64 * 0.001,
            "image_width": WIDE, "image_height": TALL,
            "wcs": {
                "crpix": [WIDE as f64 / 2.0, TALL as f64 / 2.0], "crval": [60.0, 36.0],
                "cd": [[-0.001, 0.0], [0.0, -0.001]], "pixel_origin": "top-left"
            }
        });
        let h_row = {
            let row = image_row(&state, &h).unwrap();
            let mut metadata: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
            metadata["plate_solve"] = solution.clone();
            let mut conn = state.db.get().unwrap();
            diesel::update(images::table.find(&h))
                .set(images::metadata.eq(Some(metadata.to_string())))
                .execute(&mut conn)
                .unwrap();
            images::table.find(&h).first::<Image>(&mut conn).unwrap()
        };
        let solution_of = |id: &str| -> serde_json::Value {
            let row = image_row(&state, id).unwrap();
            let metadata: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
            metadata["plate_solve"].clone()
        };

        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&s, "S")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().unwrap().to_string();
        let manifest = manifest_of(&state, "alice", &id).await;
        assert_eq!(transform_of(&manifest, &h), Transform::Identity);
        assert_translate(transform_of(&manifest, &s), (-58.0, 10.0), "S");

        // S has nothing for the left 58 columns or the bottom 10 rows:
        // the composite is the rest, and says so wherever its size is.
        let crop = manifest.crop.expect("cropped to what both cover");
        assert!((58..=59).contains(&crop.x) && crop.y == 0, "{crop:?}");
        assert_eq!(crop.width, WIDE as u32 - crop.x);
        assert!((589..=590).contains(&crop.height), "{crop:?}");
        let size = (crop.width as usize, crop.height as usize);
        let row = image_row(&state, &id).unwrap();
        let metadata: serde_json::Value =
            serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["NAXIS1"], crop.width);
        assert_eq!(metadata["NAXIS2"], crop.height);
        assert_eq!(settings_of(&row).unwrap().crop, Some(crop));
        // Its plate solution is hydrogen's, fitted to the smaller picture:
        // the same sky at the same scale, the reference pixel nearer the
        // left edge by what was cut off.
        let fitted = solution_of(&id);
        assert_eq!(fitted["image_width"], crop.width);
        assert_eq!(fitted["image_height"], crop.height);
        assert_eq!(
            fitted["wcs"]["crpix"],
            serde_json::json!([WIDE as f64 / 2.0 - f64::from(crop.x), TALL as f64 / 2.0])
        );
        assert_eq!(fitted["wcs"]["crval"], solution["wcs"]["crval"]);
        assert!(
            fitted["center_ra"].as_f64().unwrap() < 60.0,
            "the middle moved west"
        );
        assert_eq!(solution_of(&h), solution, "hydrogen's own is untouched");
        let (_, sent, planes) = editor_payload(&router, &alice, &id, "").await;
        assert_eq!(sent, size, "the editor gets the cropped planes");
        // No edge of either plane is a band of fill, and the star in the
        // middle of the field is in the same place in both.
        let flat = |values: Vec<f64>| values.iter().all(|v| *v == values[0]);
        for (channel, plane) in &planes {
            for x in [0, size.0 - 1] {
                let column = (0..size.1).map(|y| plane[y * size.0 + x]).collect();
                assert!(!flat(column), "{channel} column {x}");
            }
            for y in [0, size.1 - 1] {
                let row = plane[y * size.0..(y + 1) * size.0].to_vec();
                assert!(!flat(row), "{channel} row {y}");
            }
        }
        let star = (WIDE / 2 - crop.x as usize, TALL / 2 - crop.y as usize);
        let stars: Vec<(f64, f64)> = planes
            .iter()
            .map(|(_, plane)| centroid_at(plane, size.0, star, 8))
            .collect();
        assert!(
            (stars[0].0 - stars[1].0).abs() < 0.3 && (stars[0].1 - stars[1].1).abs() < 0.3,
            "{stars:?}"
        );
        // Measuring again gives the same, and is not an edit.
        let uri = format!("/api/composites/{id}/align");
        let before = image_row(&state, &id).unwrap();
        let (status, aligned) = send(&router, "POST", &uri, &alice, vec![], &[]).await;
        assert_eq!(status, StatusCode::OK, "{aligned}");
        assert_eq!(aligned["id"], id.as_str());
        assert_eq!(manifest_of(&state, "alice", &id).await, manifest);
        let after = image_row(&state, &id).unwrap();
        assert_eq!(after.blob_id, before.blob_id, "the same manifest");
        let (was, is) = (settings_of(&before).unwrap(), settings_of(&after).unwrap());
        assert!(!is.edited);
        assert_eq!(
            (is.palette, &is.view, &is.prep),
            (was.palette, &was.view, &was.prep)
        );
        assert_eq!(channels_of(&state, &id), ["H", "S"]);

        // Only the owner's composites, and only composites.
        for (uri, token) in [
            (uri.clone(), &bob),
            (format!("/api/composites/{h}/align"), &alice),
            ("/api/composites/nope/align".to_string(), &alice),
        ] {
            let (status, _) = send(&router, "POST", &uri, token, vec![], &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        assert!(state.processing.try_acquire("alice").is_some());

        // A render that changes only the look keeps the crop, and the
        // objects placed on that frame.
        diesel::update(images::table.find(&id))
            .set(images::annotations.eq(Some("[{\"name\":\"NGC 1499\"}]")))
            .execute(&mut state.db.get().unwrap())
            .unwrap();
        let render = format!("/api/composites/{id}/render");
        let (status, _) = send(
            &router,
            "POST",
            &render,
            &alice,
            br#"{"palette":"bicolour"}"#.to_vec(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(manifest_of(&state, "alice", &id).await, manifest);
        assert_eq!(
            settings_of(&image_row(&state, &id).unwrap()).unwrap().crop,
            Some(crop)
        );
        assert_eq!(editor_payload(&router, &alice, &id, "").await.1, size);
        assert_eq!(solution_of(&id), fitted, "and its plate solution");
        assert_eq!(
            image_row(&state, &id).unwrap().annotations.as_deref(),
            Some("[{\"name\":\"NGC 1499\"}]")
        );

        // A solution that arrives after the composite was made is fitted
        // the same way.
        {
            let row = image_row(&state, &id).unwrap();
            let mut metadata: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
            metadata.as_object_mut().unwrap().remove("plate_solve");
            diesel::update(images::table.find(&id))
                .set(images::metadata.eq(Some(metadata.to_string())))
                .execute(&mut state.db.get().unwrap())
                .unwrap();
        }
        let shared =
            crate::composite::store::share_plate_solve(&mut state.db.get().unwrap(), &h_row)
                .unwrap();
        assert_eq!(shared, 1);
        assert_eq!(solution_of(&id), fitted);

        // And one the composite takes over a solution it has (solved from
        // its own page): fitted too, the objects of the old one gone.
        {
            let row = image_row(&state, &id).unwrap();
            let mut metadata: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
            metadata["plate_solve"] = serde_json::json!({ "center_ra": 1.0 });
            diesel::update(images::table.find(&id))
                .set(images::metadata.eq(Some(metadata.to_string())))
                .execute(&mut state.db.get().unwrap())
                .unwrap();
        }
        let taken =
            crate::composite::store::take_plate_solve(&mut state.db.get().unwrap(), &id, &h_row)
                .unwrap()
                .unwrap();
        assert_eq!(solution_of(&id), fitted);
        assert_eq!(taken.annotations, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_automatic_composite_lines_up_each_channel_as_it_arrives() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let up = |filter: &'static str, shift, seed| {
            let (router, alice) = (router.clone(), alice.clone());
            async move {
                let bytes = star_stack(filter, NIGHT, shift, seed);
                upload_bytes(
                    &router,
                    &alice,
                    &format!("IC 1848-{filter}.fits"),
                    bytes,
                    true,
                )
                .await
                .0
            }
        };

        // Oxygen and sulphur first: with no hydrogen, the first channel
        // of the display order is what the other is measured against.
        let o = up("O", (2.0, 1.0), 2).await;
        let s = up("S", (-3.0, 2.0), 3).await;
        eventually("a composite of O and S", || {
            composites(&state, "alice").len() == 1
        })
        .await;
        auto_now(&state, "alice", &s).await;
        let id = composites(&state, "alice").remove(0).id;
        let manifest = manifest_of(&state, "alice", &id).await;
        let anchor = manifest.sources[0].image_id.clone();
        assert_eq!(transform_of(&manifest, &anchor), Transform::Identity);
        let (moved, by) = if anchor == o {
            (&s, (-5.0, 1.0))
        } else {
            (&o, (5.0, -1.0))
        };
        assert_translate(transform_of(&manifest, moved), by, "the other channel");
        // Five pixels apart: cropped to what the two share
        let crop = manifest.crop.expect("five pixels is worth a crop");
        assert_eq!(
            (crop.width, crop.height),
            (STARS as u32 - 5, STARS as u32 - 1)
        );
        assert_together(
            &star_in_planes(&state, &router, &alice, &id).await,
            "two channels",
        );

        // Objects were placed on this frame
        diesel::update(images::table.find(&id))
            .set(images::annotations.eq(Some("[{\"name\":\"M 1\",\"pixelX\":40}]")))
            .execute(&mut state.db.get().unwrap())
            .unwrap();

        // Hydrogen arrives: it becomes the reference, and both are
        // measured against it.
        let h = up("H", (0.0, 0.0), 1).await;
        eventually("H joins the composite", || {
            channels_of(&state, &id).len() == 3
        })
        .await;
        auto_now(&state, "alice", &h).await;
        let manifest = manifest_of(&state, "alice", &id).await;
        assert_eq!(transform_of(&manifest, &h), Transform::Identity);
        assert_translate(transform_of(&manifest, &o), (2.0, 1.0), "O");
        assert_translate(transform_of(&manifest, &s), (-3.0, 2.0), "S");
        // Against hydrogen neither is four pixels off: the whole frame
        // again, and the size on the row says so.
        assert_eq!(manifest.crop, None);
        let row = image_row(&state, &id).unwrap();
        assert_eq!(settings_of(&row).unwrap().crop, None);
        // The objects were placed on a frame five columns narrower: they
        // go, for the web app to place again
        assert_eq!(row.annotations, None);
        let metadata: serde_json::Value =
            serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["NAXIS1"], STARS);
        assert_eq!(metadata["NAXIS2"], STARS);
        assert_together(
            &star_in_planes(&state, &router, &alice, &id).await,
            "three channels",
        );
    }

    // ---- preparing channels before the mix (composite::prep) ----

    use crate::composite::prep;

    /// A star stack whose sky brightens to the right by `tilt` (in units
    /// of the brightest star) across the frame.
    fn tilted_stack(filter: &str, night: &str, tilt: f64, seed: u64) -> Vec<u8> {
        let pixels: Vec<f32> = star_field(STARS, STARS, 7, seed, (0.0, 0.0), 40)
            .into_iter()
            .enumerate()
            .map(|(i, v)| ((v + tilt * (i % STARS) as f64 / STARS as f64) * 20000.0) as f32)
            .collect();
        crate::daemon::upload::tests::stack_fits(
            "IC 1848",
            Some(filter),
            night,
            STARS,
            STARS,
            &pixels,
        )
    }

    /// How much brighter the right fifth of a plane's sky is than the left.
    fn tilt_of(plane: &[f64]) -> f64 {
        let median = |columns: std::ops::Range<usize>| {
            let mut values: Vec<f64> = (0..STARS)
                .flat_map(|y| columns.clone().map(move |x| plane[y * STARS + x]))
                .collect();
            values.sort_by(|a, b| a.total_cmp(b));
            values[values.len() / 2]
        };
        median(STARS - STARS / 5..STARS) - median(0..STARS / 5)
    }

    fn tilt_in(planes: &[(String, Vec<f64>)], channel: &str) -> f64 {
        tilt_of(&planes.iter().find(|(id, _)| id == channel).unwrap().1)
    }

    /// Two tilted stacks on nights of their own (automation leaves them).
    async fn tilted_pair(router: &axum::Router, token: &str) -> (String, String) {
        let h = upload_bytes(
            router,
            token,
            "IC 1848-H.fits",
            tilted_stack("H", NIGHT, 0.3, 1),
            false,
        )
        .await
        .0;
        let o = upload_bytes(
            router,
            token,
            "IC 1848-O.fits",
            tilted_stack("O", "2026-12-21T03:10:00", 0.3, 2),
            false,
        )
        .await
        .0;
        (h, o)
    }

    fn prep_of(state: &DaemonState, composite: &str) -> serde_json::Value {
        let settings = settings_of(&image_row(state, composite).unwrap()).unwrap();
        serde_json::to_value(settings.prep).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_composite_has_the_tilt_of_each_channel_taken_out() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (h, o) = tilted_pair(&router, &alice).await;

        // As loaded, when asked for nothing: the tilt is in the planes.
        let (status, plain) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]), "prep": {} }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{plain}");
        let plain = plain["id"].as_str().unwrap().to_string();
        assert_eq!(prep_of(&state, &plain), serde_json::json!({}));
        let (_, planes) = editor_planes(&router, &alice, &plain).await;
        assert!(tilt_in(&planes, "H") > 0.15, "{}", tilt_in(&planes, "H"));
        assert!(tilt_in(&planes, "O") > 0.15);

        // By default every channel gets gradient removal, and nothing else.
        let (status, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().unwrap().to_string();
        let step = serde_json::json!([{ "op": "gradient", "order": 1, "sigma": 2.5 }]);
        assert_eq!(
            prep_of(&state, &id),
            serde_json::json!({ "H": step, "O": step })
        );
        // It is in the image's JSON, where the editor reads it
        let metadata: serde_json::Value =
            serde_json::from_str(made["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(metadata["composite"]["prep"]["O"], step);
        let (_, planes) = editor_planes(&router, &alice, &id).await;
        for channel in ["H", "O"] {
            let tilt = tilt_in(&planes, channel);
            assert!(tilt.abs() < 0.03, "{channel} still tilted by {tilt}");
        }
    }

    /// `?prep=` with `value` percent-encoded.
    fn prep_query(value: &serde_json::Value) -> String {
        let encoded: String = value
            .to_string()
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    (b as char).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect();
        format!("?prep={encoded}")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_editor_can_try_a_preparation_without_storing_it() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (h, o) = tilted_pair(&router, &alice).await;
        // Made with nothing prepared: both planes keep their tilt.
        let (_, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]), "prep": {} }),
        )
        .await;
        let id = made["id"].as_str().unwrap().to_string();
        let before = image_row(&state, &id).unwrap();
        let (etag_stored, stored) = editor_planes(&router, &alice, &id).await;
        assert!(tilt_in(&stored, "O") > 0.15 && tilt_in(&stored, "H") > 0.15);

        // Oxygen with its gradient out, for this payload only.
        let trial = serde_json::json!({ "O": [{ "op": "gradient", "order": 1, "sigma": 2.5 }] });
        let (etag_trial, tried) =
            editor_planes_with(&router, &alice, &id, &prep_query(&trial)).await;
        assert_ne!(etag_trial, etag_stored);
        assert!(
            tilt_in(&tried, "O").abs() < 0.03,
            "{}",
            tilt_in(&tried, "O")
        );
        assert!(tilt_in(&tried, "H") > 0.15, "hydrogen was not asked for");

        // Nothing was stored, and the plain payload is what it was.
        let after = image_row(&state, &id).unwrap();
        assert_eq!(after.metadata, before.metadata);
        assert_eq!(after.updated_at, before.updated_at);
        assert_eq!(prep_of(&state, &id), serde_json::json!({}));
        let (etag_again, again) = editor_planes(&router, &alice, &id).await;
        assert_eq!(etag_again, etag_stored);
        assert_eq!(again, stored);

        // A trial of what is stored is the stored payload: the same key.
        let (etag_same, _) =
            editor_planes_with(&router, &alice, &id, &prep_query(&serde_json::json!({}))).await;
        assert_eq!(etag_same, etag_stored);

        // What cannot be run is refused by name, before anything is loaded.
        for (trial, part) in [
            (serde_json::json!({ "S": [] }).to_string(), "channel S"),
            (
                serde_json::json!({ "O": [{ "op": "gradient", "order": 7 }] }).to_string(),
                "order must be 1, 2 or 3",
            ),
            (
                serde_json::json!({ "O": [{ "op": "saturation", "amount": 2.0 }] }).to_string(),
                "saturation is not a step",
            ),
            ("not json".to_string(), "prep:"),
        ] {
            let query = format!(
                "?prep={}",
                trial
                    .bytes()
                    .map(|b| format!("%{b:02X}"))
                    .collect::<String>()
            );
            let uri = format!("/api/images/{id}/stretch-data{query}");
            let (status, body) = send(&router, "GET", &uri, &alice, vec![], &[]).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{trial}");
            assert_eq!(body["error"], "invalid_prep", "{trial}");
            assert!(
                body["message"].as_str().unwrap().contains(part),
                "{trial}: {body}"
            );
        }
        assert!(state.processing.try_acquire("alice").is_some());

        // On an image that is not a composite the parameter means nothing.
        let resp = router
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/api/images/{h}/stretch-data?prep=nonsense"))
                    .header("Authorization", format!("Bearer {alice}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rendering_with_prep_stores_it_and_changes_the_planes() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (h, o) = tilted_pair(&router, &alice).await;
        let (_, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]), "prep": {} }),
        )
        .await;
        let id = made["id"].as_str().unwrap().to_string();
        let uri = format!("/api/composites/{id}/render");
        let (etag_plain, _) = editor_planes(&router, &alice, &id).await;
        let blob = image_row(&state, &id).unwrap().blob_id;

        // Oxygen alone: gradient out, then denoise.
        let wanted = serde_json::json!({
            "O": [
                { "op": "gradient", "order": 1, "sigma": 2.5 },
                { "op": "denoise", "scales": 3, "threshold": 3.0, "mode": "hard" }
            ]
        });
        let (status, rendered) = send(
            &router,
            "POST",
            &uri,
            &alice,
            serde_json::json!({ "prep": wanted })
                .to_string()
                .into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{rendered}");
        assert_eq!(prep_of(&state, &id), wanted);
        let settings = settings_of(&image_row(&state, &id).unwrap()).unwrap();
        assert!(settings.edited, "a person set it");
        assert_eq!(
            settings.palette,
            Some(Palette::Hoo),
            "the look is as it was"
        );
        // The planes changed and the manifest did not: the cache key follows.
        assert_eq!(image_row(&state, &id).unwrap().blob_id, blob);
        let (etag_prepared, planes) = editor_planes(&router, &alice, &id).await;
        assert_ne!(etag_prepared, etag_plain);
        assert!(
            tilt_in(&planes, "O").abs() < 0.03,
            "{}",
            tilt_in(&planes, "O")
        );
        assert!(tilt_in(&planes, "H") > 0.15, "hydrogen was not asked for");

        // A render that says nothing about prep keeps it.
        let (status, _) = send(
            &router,
            "POST",
            &uri,
            &alice,
            br#"{"palette":"bicolour"}"#.to_vec(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(prep_of(&state, &id), wanted);
        assert_eq!(editor_planes(&router, &alice, &id).await.0, etag_prepared);

        // What cannot be run is refused, by name, and changes nothing.
        for (body, part) in [
            (serde_json::json!({ "prep": { "S": [] } }), "channel S"),
            (
                serde_json::json!({ "prep": { "O": [{ "op": "gradient", "order": 7 }] } }),
                "order must be 1, 2 or 3",
            ),
            (
                serde_json::json!({ "prep": { "O": [{ "op": "saturation", "amount": 2.0 }] } }),
                "saturation is not a step",
            ),
            (
                serde_json::json!({ "prep": { "O": [{ "op": "sharpen" }] } }),
                "prep:",
            ),
            (serde_json::json!({ "prep": [1, 2] }), "prep:"),
        ] {
            let (status, refusal) = send(
                &router,
                "POST",
                &uri,
                &alice,
                body.to_string().into_bytes(),
                &[],
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(refusal["error"], "invalid_prep", "{body}");
            let message = refusal["message"].as_str().unwrap();
            assert!(message.contains(part), "{body}: {message}");
        }
        assert_eq!(prep_of(&state, &id), wanted);
        assert!(state.processing.try_acquire("alice").is_some());

        // The same holds when making one.
        let (status, refusal) = create(
            &router,
            &alice,
            serde_json::json!({
                "components": components(&[(&h, "H"), (&o, "O")]),
                "prep": { "O": [{ "op": "denoise", "scales": 0 }] }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(refusal["error"], "invalid_prep");
        assert_eq!(composites(&state, "alice").len(), 1, "nothing was made");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn automation_prepares_by_default_and_keeps_what_the_owner_set() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let up = |filter: &'static str, seed| {
            let (router, alice) = (router.clone(), alice.clone());
            async move {
                upload_bytes(
                    &router,
                    &alice,
                    &format!("IC 1848-{filter}.fits"),
                    tilted_stack(filter, NIGHT, 0.3, seed),
                    true,
                )
                .await
                .0
            }
        };
        let step = serde_json::json!([{ "op": "gradient", "order": 1, "sigma": 2.5 }]);

        up("H", 1).await;
        let o = up("O", 2).await;
        eventually("a composite of H and O", || {
            composites(&state, "alice").len() == 1
        })
        .await;
        auto_now(&state, "alice", &o).await;
        let id = composites(&state, "alice").remove(0).id;
        assert_eq!(
            prep_of(&state, &id),
            serde_json::json!({ "H": step, "O": step })
        );

        // The owner leaves hydrogen as loaded and denoises oxygen.
        let theirs = serde_json::json!({
            "H": [],
            "O": [{ "op": "denoise", "scales": 2, "threshold": 2.0, "mode": "hard" }]
        });
        let (status, _) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/render"),
            &alice,
            serde_json::json!({ "prep": theirs })
                .to_string()
                .into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Sulphur arrives: theirs is kept, the new channel gets the default.
        let s = up("S", 3).await;
        eventually("S joins the composite", || {
            channels_of(&state, &id).len() == 3
        })
        .await;
        auto_now(&state, "alice", &s).await;
        assert_eq!(
            prep_of(&state, &id),
            serde_json::json!({ "H": [], "O": theirs["O"], "S": step })
        );
        let (_, planes) = editor_planes(&router, &alice, &id).await;
        assert!(tilt_in(&planes, "H") > 0.15, "left as loaded");
        assert!(tilt_in(&planes, "S").abs() < 0.03);
        // The check the editor's preparation goes through is the stored one
        let stored: prep::Prep = serde_json::from_value(prep_of(&state, &id)).unwrap();
        assert_eq!(
            prep::check(
                &stored,
                &["S".to_string(), "H".to_string(), "O".to_string()]
            ),
            Ok(())
        );
    }

    // ---- stretch-data: the planes of a composite, named ----

    /// Header of a stretch-data payload, and the number of bytes after it.
    fn payload_header(payload: &[u8]) -> (serde_json::Value, usize) {
        let len = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
        let header = serde_json::from_slice(&payload[4..4 + len]).unwrap();
        (header, payload.len() - 4 - len)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_of_a_composite_names_its_planes() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, _o, _s], made) = sho(&router, &alice).await;
        let id = made["id"].as_str().unwrap();
        let uri = format!("/api/images/{id}/stretch-data");

        let (status, content_type, payload) = get_bytes(&router, &uri, &alice).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type, "application/octet-stream");
        let (header, rest) = payload_header(&payload);
        assert_eq!(header["version"], 2);
        assert_eq!(header["channels"], 3);
        // In the composite's display order.
        assert_eq!(header["channelIds"], serde_json::json!(["S", "H", "O"]));
        assert_eq!(
            (header["width"].clone(), header["height"].clone()),
            (32.into(), 32.into())
        );
        assert_eq!(header["stats"].as_array().unwrap().len(), 3);
        // The look it was rendered with: SHO starts with green removal.
        assert_eq!(header["greenRemoval"], 0.5);
        assert_eq!(header["saturation"], 1.0);
        let bins = header["histBins"].as_u64().unwrap() as usize;
        assert_eq!(rest, 3 * bins * 4 + 3 * 32 * 32 * 4);

        // A stack's own payload is an image's: no names.
        let (status, _, payload) =
            get_bytes(&router, &format!("/api/images/{h}/stretch-data"), &alice).await;
        assert_eq!(status, StatusCode::OK);
        let (header, _) = payload_header(&payload);
        assert_eq!(header["channels"], 1);
        assert!(header.get("channelIds").is_none());

        // Someone else's composite is not there.
        let (status, _, _) = get_bytes(&router, &uri, &bob).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // The slot is released afterwards.
        assert!(state.processing.try_acquire("alice").is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stretch_data_of_a_composite_is_cached_until_its_planes_change() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let h = upload_filter(&router, &alice, "IC 1848", "H", 32).await;
        let o = upload_filter(&router, &alice, "IC 1848", "O", 32).await;
        let s = upload_filter(&router, &alice, "IC 1848", "S", 32).await;
        let (_, made) = create(
            &router,
            &alice,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]) }),
        )
        .await;
        let id = made["id"].as_str().unwrap().to_string();
        let uri = format!("/api/images/{id}/stretch-data");
        let fetch = |etag: Option<String>| {
            let (router, uri, alice) = (router.clone(), uri.clone(), alice.clone());
            async move {
                let mut req = axum::http::Request::builder()
                    .uri(&uri)
                    .header("Authorization", format!("Bearer {alice}"));
                if let Some(etag) = etag {
                    req = req.header("If-None-Match", etag);
                }
                let resp = router
                    .oneshot(req.body(axum::body::Body::empty()).unwrap())
                    .await
                    .unwrap();
                let etag = resp
                    .headers()
                    .get("etag")
                    .map(|v| v.to_str().unwrap().to_string());
                (resp.status(), etag)
            }
        };

        let (status, etag) = fetch(None).await;
        assert_eq!(status, StatusCode::OK);
        let etag = etag.expect("a composite's payload has an ETag");
        let (status, _) = fetch(Some(etag.clone())).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);

        // Rendering with another look changes the picture, not the planes.
        let (status, _) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/render"),
            &alice,
            br#"{"palette":"bicolour"}"#.to_vec(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = fetch(Some(etag.clone())).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);

        // A third channel does.
        let permit = state.processing.try_acquire("alice").unwrap();
        let rt = tokio::runtime::Handle::current();
        let (task_state, task_id) = (state.clone(), id.clone());
        let specs: Vec<ComponentSpec> =
            serde_json::from_value(components(&[(&h, "H"), (&o, "O"), (&s, "S")])).unwrap();
        tokio::task::spawn_blocking(move || {
            store::set_components(&task_state, &rt, &permit, "alice", &task_id, &specs).unwrap()
        })
        .await
        .unwrap();
        let (status, fresh) = fetch(Some(etag.clone())).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(fresh.unwrap(), etag);
    }

    // ---- the owner's crop of a composite (`crate::crop`) ----

    /// An H+O composite of 96 px stacks; returns ([h, o], composite id).
    async fn hoo_96(router: &axum::Router, token: &str) -> ([String; 2], String) {
        let h = upload_filter(router, token, "IC 1848", "H", 96).await;
        let o = upload_filter(router, token, "IC 1848", "O", 96).await;
        let (status, made) = create(
            router,
            token,
            serde_json::json!({ "components": components(&[(&h, "H"), (&o, "O")]), "palette": "hoo" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        ([h, o], made["id"].as_str().unwrap().to_string())
    }

    async fn set_crop(
        router: &axum::Router,
        token: &str,
        id: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        send(
            router,
            "POST",
            &format!("/api/images/{id}/crop"),
            token,
            body.to_string().into_bytes(),
            &[],
        )
        .await
    }

    async fn preview_size(router: &axum::Router, token: &str, id: &str) -> (u32, u32) {
        let (status, _, bytes) =
            get_bytes(router, &format!("/api/images/{id}/preview"), token).await;
        assert_eq!(status, StatusCode::OK);
        let picture = image::load_from_memory(&bytes).unwrap();
        (picture.width(), picture.height())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_can_crop_a_composite_and_take_the_crop_off_again() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (_, id) = hoo_96(&router, &alice).await;
        let (whole_etag, whole_size, whole_planes) = editor_payload(&router, &alice, &id, "").await;
        assert_eq!(whole_size, (96, 96));
        assert_eq!(preview_size(&router, &alice, &id).await, (96, 96));

        let (status, image) = set_crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 8, "y": 4, "w": 80, "h": 70 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert_eq!(image["crop_rect"], r#"{"x":8,"y":4,"w":80,"h":70}"#);
        assert_eq!(preview_size(&router, &alice, &id).await, (80, 70));
        let (etag, size, planes) = editor_payload(&router, &alice, &id, "").await;
        assert_eq!(size, (80, 70));
        assert!(etag.ends_with("-c8.4.80.70\""), "{etag}");
        assert_ne!(etag, whole_etag);
        assert_eq!(planes.len(), whole_planes.len());

        let row = image_row(&state, &id).unwrap();
        // Its frame is what it was: the crop is beside it
        assert_eq!(crate::crop::frame_of(&row), Some((96, 96)));
        // Cropping is not a choice of look
        let settings = settings_of(&row).unwrap();
        assert!(!settings.edited);
        assert_eq!(settings.crop, None, "no automatic crop was made of it");

        // A render with a view keeps the crop
        let view = serde_json::to_value(&settings.view).unwrap();
        let (status, rendered) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/render"),
            &alice,
            serde_json::json!({ "view": view }).to_string().into_bytes(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{rendered}");
        assert_eq!(rendered["crop_rect"], r#"{"x":8,"y":4,"w":80,"h":70}"#);
        assert_eq!(preview_size(&router, &alice, &id).await, (80, 70));

        // A rectangle of the stacks' frame that is not inside the
        // composite's is refused
        let (status, answer) = set_crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 40, "y": 0, "w": 80, "h": 70 }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer["error"], "invalid_crop");

        let (status, image) = set_crop(&router, &alice, &id, serde_json::Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert!(image["crop_rect"].is_null());
        assert_eq!(preview_size(&router, &alice, &id).await, (96, 96));
        let (etag, size, planes) = editor_payload(&router, &alice, &id, "").await;
        assert_eq!(size, (96, 96));
        assert_eq!(etag, whole_etag);
        assert_eq!(planes, whole_planes);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stacks_own_crop_is_not_its_composites() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let ([h, _o], id) = hoo_96(&router, &alice).await;
        let (_, size, before) = editor_payload(&router, &alice, &id, "").await;

        // The H stack cropped as a picture of its own
        let (status, image) = set_crop(
            &router,
            &alice,
            &h,
            serde_json::json!({ "x": 10, "y": 10, "w": 64, "h": 64 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert!(image_row(&state, &h).unwrap().crop_rect.is_some());

        // The composite reads it whole: same size, same planes, and it can
        // still be measured and drawn again
        let (_, after_size, after) = editor_payload(&router, &alice, &id, "").await;
        assert_eq!(after_size, size);
        assert_eq!(after, before);
        let (status, aligned) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/align"),
            &alice,
            Vec::new(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{aligned}");
        assert_eq!(preview_size(&router, &alice, &id).await, (96, 96));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_composites_crop_lasts_as_long_as_its_frame() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let (_, id) = hoo_96(&router, &alice).await;
        let (status, _) = set_crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 8, "y": 4, "w": 80, "h": 70 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Measured again: the same stacks, the same frame, the crop stays
        let (status, aligned) = send(
            &router,
            "POST",
            &format!("/api/composites/{id}/align"),
            &alice,
            Vec::new(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{aligned}");
        assert_eq!(aligned["crop_rect"], r#"{"x":8,"y":4,"w":80,"h":70}"#);
        assert_eq!(preview_size(&router, &alice, &id).await, (80, 70));
        assert_eq!(editor_payload(&router, &alice, &id, "").await.1, (80, 70));

        // Given stacks of another size, its frame is another one: the
        // rectangle was chosen on pixels that are gone
        let h = upload_filter(&router, &alice, "M 1", "H", 80).await;
        let o = upload_filter(&router, &alice, "M 1", "O", 80).await;
        let permit = loop {
            if let Some(permit) = state.processing.try_acquire("alice") {
                break permit;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        let rt = tokio::runtime::Handle::current();
        let (task_state, task_id) = (state.clone(), id.clone());
        let updated = tokio::task::spawn_blocking(move || {
            let specs = [(h, "H"), (o, "O")].map(|(image_id, channel)| ComponentSpec {
                image_id,
                channel: channel.to_string(),
                source_plane: "L".to_string(),
            });
            store::set_components(&task_state, &rt, &permit, "alice", &task_id, &specs)
        })
        .await
        .unwrap()
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(updated.crop_rect, None);
        assert_eq!(preview_size(&router, &alice, &id).await, (80, 80));
        assert_eq!(editor_payload(&router, &alice, &id, "").await.1, (80, 80));
    }
}

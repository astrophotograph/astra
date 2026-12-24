//! Composite images over HTTP (see [`crate::composite`]).
//!
//! - `POST /api/composites` makes a composite of the caller's images:
//!   `{ "components": [{ "imageId", "channel", "sourcePlane"? }], "palette"? }`.
//!   Answers 201 with the new image.
//! - `POST /api/composites/{id}/render` renders one again with a look the
//!   caller chose: `{ "view"? , "palette"? }` (a stretchinator view wins
//!   over a palette name; neither means "as stored"). The composite is
//!   marked as edited by a person. Answers 200 with the image.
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

use super::api::{image_out, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::composite::store::{self, ComponentSpec, CompositeError, CreateOpts, Look};
use crate::composite::Palette;

fn unprocessable(error: &str, message: String) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
        .into_response()
}

fn busy() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({ "error": "processing already in progress" })),
    )
        .into_response()
}

fn error_response(context: &str, error: CompositeError) -> Response {
    match error {
        CompositeError::NotFound => not_found(),
        CompositeError::Invalid(message) => unprocessable("invalid_composite", message),
        CompositeError::SourceUnavailable(message) => unprocessable("source_unavailable", message),
        CompositeError::Internal(detail) => internal(context, detail),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateBody {
    components: Vec<ComponentSpec>,
    palette: Option<Palette>,
}

pub async fn create_composite(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Json(body): Json<CreateBody>,
) -> Response {
    let Some(permit) = state.processing.try_acquire(&user.user_id) else {
        return busy();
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
            },
        )
    })
    .await;
    match made {
        Ok(Ok(image)) => {
            log::info!("composite {} created for {}", image.id, user.user_id);
            (
                StatusCode::CREATED,
                Json(image_out(image, super::solve::solver_available_for(&state))),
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
    let Some(permit) = state.processing.try_acquire(&user.user_id) else {
        return busy();
    };
    let rt = tokio::runtime::Handle::current();
    let task_state = state.clone();
    let user_id = user.user_id.clone();
    let rendered = tokio::task::spawn_blocking(move || {
        store::rerender(&task_state, &rt, &permit, &user_id, &id, look, true)
    })
    .await;
    match rendered {
        Ok(Ok(image)) => {
            Json(image_out(image, super::solve::solver_available_for(&state))).into_response()
        }
        Ok(Err(e)) => error_response("render composite", e),
        Err(e) => internal("render composite task", e.to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::composite::store::settings_of;
    use crate::composite::CONTENT_TYPE;
    use crate::daemon::upload::tests::{filter_fits, seeded, send, upload_bytes};
    use crate::db::models::Image;
    use crate::db::repository;
    use axum::body::to_bytes;
    use tower::ServiceExt;

    const NIGHT: &str = "2026-12-18T03:10:00";

    /// Upload one filter stack of `object` for `token`; returns its id.
    pub(crate) async fn upload_filter(
        router: &axum::Router,
        token: &str,
        object: &str,
        filter: &str,
        size: usize,
    ) -> String {
        let seed = filter.bytes().map(u64::from).sum::<u64>() + object.len() as u64;
        let bytes = filter_fits(object, Some(filter), NIGHT, size, seed);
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
}

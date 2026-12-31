//! The routes over an image's versions (`crate::versions` keeps them).
//!
//! - `GET /api/images/{id}/versions`: the versions, newest first, and
//!   which is the default. An image from before versions gets its
//!   versions here, from what is stored, when no run of the caller's is
//!   in flight.
//! - `GET /api/images/{id}/versions/{vid}`: one version.
//! - `GET /api/images/{id}/versions/{vid}/{preview|thumbnail|full}`: its
//!   picture at that size. A version never changes, so the answer may be
//!   kept for good. Looking at a version changes nothing.
//! - `POST /api/images/{id}/versions/{vid}/default`: make it the image's
//!   picture. Chosen by hand, so a later automatic pass leaves it.
//! - `PATCH /api/images/{id}/versions/{vid}` with `{"name", "description"}`:
//!   the only two things about a version that change. An absent key is
//!   left alone; an empty string clears.
//! - `DELETE /api/images/{id}/versions/{vid}`: take it off the list.
//!
//! - 404: not the caller's image, no such version of it, or (for a
//!   picture) the version has none at that size.
//! - 409 `versions_unavailable`: versions are not kept for this user, or
//!   not for this image (a composite).
//! - 409 `stale_version`: the version was made from an original the image
//!   no longer has; it is listed, and cannot be shown.
//! - 409 `default_version`: the default version cannot be deleted.
//! - 422 `invalid_version`: a name or description that is too long.
//! - 429: another run of the caller's is in flight.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::api::{image_out_linked, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::images::get_image_core;
use crate::db::models::{Image, ImageVersion};
use crate::versions::{self, Problem, Size};

fn refusal(status: StatusCode, error: &str, message: &str) -> Response {
    (status, Json(json!({ "error": error, "message": message }))).into_response()
}

fn problem(context: &str, problem: Problem) -> Response {
    match problem {
        Problem::NotFound => not_found(),
        Problem::Stale => refusal(StatusCode::CONFLICT, "stale_version", &problem.to_string()),
        Problem::IsDefault => refusal(
            StatusCode::CONFLICT,
            "default_version",
            &problem.to_string(),
        ),
        Problem::Other(e) => internal(context, e),
    }
}

/// The caller's image, when versions are kept for it.
async fn versioned_image(state: &DaemonState, user_id: &str, id: &str) -> Result<Image, Response> {
    let (db, user, id) = (state.db.clone(), user_id.to_string(), id.to_string());
    let image = match tokio::task::spawn_blocking(move || get_image_core(&db, &user, &id)).await {
        Ok(Ok(Some(image))) => image,
        Ok(Ok(None)) => return Err(not_found()),
        Ok(Err(e)) => return Err(internal("version lookup", e)),
        Err(e) => return Err(internal("version lookup task", e.to_string())),
    };
    if !versions::kept(state, &image) {
        return Err(refusal(
            StatusCode::CONFLICT,
            "versions_unavailable",
            "versions are not kept for this image",
        ));
    }
    Ok(image)
}

/// A version as the API gives it.
fn version_out(image: &Image, version: &ImageVersion) -> Value {
    let parse = |text: &Option<String>| -> Value {
        text.as_deref()
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or(Value::Null)
    };
    let base = format!("/api/images/{}/versions/{}", image.id, version.id);
    let current = versions::is_current(image, version);
    json!({
        "id": version.id,
        "seq": version.seq,
        "kind": version.kind,
        "name": version.name,
        "description": version.description,
        "recipe": parse(&version.recipe),
        "crop": parse(&version.crop_rect),
        "parent_id": version.parent_id,
        "width": version.width,
        "height": version.height,
        "created_at": version.created_at.and_utc().to_rfc3339(),
        "is_default": image.default_version_id.as_deref() == Some(version.id.as_str()),
        // Made from an original the image no longer has: listed, not shown
        "stale": !current,
        "preview_url": current.then(|| format!("{base}/preview")),
        "thumbnail_url": current.then(|| format!("{base}/thumbnail")),
        "full_url": (current && version.has_full).then(|| format!("{base}/full")),
        // The linear data of its refined pass is kept: it can be given
        // another stretch without the pass running again
        "has_linear": current && version.linear_key.is_some(),
    })
}

/// Run blocking work over the state, off the async threads.
async fn blocking<T: Send + 'static>(
    state: &Arc<DaemonState>,
    work: impl FnOnce(&DaemonState, &tokio::runtime::Handle) -> T + Send + 'static,
) -> Result<T, Response> {
    let (state, rt) = (state.clone(), tokio::runtime::Handle::current());
    tokio::task::spawn_blocking(move || work(&state, &rt))
        .await
        .map_err(|e| internal("versions task", e.to_string()))
}

/// `GET /api/images/{id}/versions`.
pub async fn list_versions(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
) -> Response {
    let image = match versioned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    // First touch needs the caller's slot (it must not run beside a run
    // that is writing the pictures); without it the list is what it is
    let permit = match image.default_version_id {
        None => state.processing.try_acquire(&user.user_id),
        Some(_) => None,
    };
    let listed = blocking(&state, move |state, rt| {
        let image = match permit {
            Some(_permit) => versions::before_run(state, rt, &image),
            None => image,
        };
        versions::list(state, &image.id).map(|all| (image, all))
    })
    .await;
    match listed {
        Ok(Ok((image, all))) => Json(json!({
            "default_version_id": image.default_version_id,
            "pinned": image.default_pinned,
            "versions": all.iter().map(|v| version_out(&image, v)).collect::<Vec<_>>(),
        }))
        .into_response(),
        Ok(Err(e)) => internal("list versions", e),
        Err(response) => response,
    }
}

/// `GET /api/images/{id}/versions/{vid}`.
pub async fn get_version(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path((id, vid)): Path<(String, String)>,
) -> Response {
    let image = match versioned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    match blocking(&state, move |state, _| {
        versions::get(state, &image.id, &vid).map(|v| version_out(&image, &v))
    })
    .await
    {
        Ok(Ok(version)) => Json(version).into_response(),
        Ok(Err(e)) => problem("get version", e),
        Err(response) => response,
    }
}

/// `GET /api/images/{id}/versions/{vid}/{size}`.
pub async fn version_picture(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path((id, vid, size)): Path<(String, String, String)>,
) -> Response {
    let size = match size.as_str() {
        "preview" => Size::Preview,
        "thumbnail" => Size::Thumbnail,
        "full" => Size::Full,
        _ => return not_found(),
    };
    let image = match versioned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    let read = blocking(&state, move |state, rt| {
        let version = versions::get(state, &image.id, &vid)?;
        versions::picture(state, rt, &image, &version, size)
    })
    .await;
    match read {
        Ok(Ok((bytes, content_type))) => (
            [
                (header::CONTENT_TYPE, content_type),
                // A version's pictures are written once. Private: the
                // route answers only to the image's owner
                (
                    header::CACHE_CONTROL,
                    "private, max-age=31536000, immutable".to_string(),
                ),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(e)) => problem("version picture", e),
        Err(response) => response,
    }
}

/// `POST /api/images/{id}/versions/{vid}/default`.
pub async fn make_default(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path((id, vid)): Path<(String, String)>,
) -> Response {
    // The image's pictures are written: one writer per user at a time
    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return super::process::busy_response(busy),
    };
    let image = match versioned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    let made = blocking(&state, move |state, rt| {
        let _permit = permit;
        if image.default_version_id.as_deref() == Some(vid.as_str()) && image.default_pinned {
            return Ok(image);
        }
        versions::make_default(state, rt, &image, &vid, true)
    })
    .await;
    match made {
        Ok(Ok(image)) => {
            Json(json!({ "image": image_out_linked(&state, image).await })).into_response()
        }
        Ok(Err(e)) => problem("make default", e),
        Err(response) => response,
    }
}

#[derive(Debug, Deserialize)]
pub struct RenameBody {
    name: Option<String>,
    description: Option<String>,
}

/// `PATCH /api/images/{id}/versions/{vid}`.
pub async fn rename_version(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path((id, vid)): Path<(String, String)>,
    Json(body): Json<RenameBody>,
) -> Response {
    let image = match versioned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    let renamed = blocking(&state, move |state, _| {
        versions::rename(
            state,
            &image.id,
            &vid,
            body.name.as_deref(),
            body.description.as_deref(),
        )
        .map(|v| version_out(&image, &v))
    })
    .await;
    match renamed {
        Ok(Ok(version)) => Json(version).into_response(),
        // The only thing `rename` itself refuses is a text that is too long
        Ok(Err(Problem::Other(why))) if why.contains("at most") => {
            refusal(StatusCode::UNPROCESSABLE_ENTITY, "invalid_version", &why)
        }
        Ok(Err(e)) => problem("rename version", e),
        Err(response) => response,
    }
}

/// `DELETE /api/images/{id}/versions/{vid}`.
pub async fn delete_version(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path((id, vid)): Path<(String, String)>,
) -> Response {
    let image = match versioned_image(&state, &user.user_id, &id).await {
        Ok(image) => image,
        Err(response) => return response,
    };
    match blocking(&state, move |state, _| {
        versions::delete(state, &image, &vid)
    })
    .await
    {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => problem("delete version", e),
        Err(response) => response,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::process::tests::{json, request, seeded};
    use axum::body::to_bytes;
    use tower::ServiceExt;

    async fn call(
        router: &axum::Router,
        method: &str,
        token: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, _, bytes) = request(router, method, token, uri, body).await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn listed(router: &axum::Router, token: &str, id: &str) -> Value {
        let (status, body) = call(
            router,
            "GET",
            token,
            &format!("/api/images/{id}/versions"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    fn kinds(list: &Value) -> Vec<(i64, String)> {
        list["versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                (
                    v["seq"].as_i64().unwrap(),
                    v["kind"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    async fn bytes_of(router: &axum::Router, token: &str, uri: &str) -> Vec<u8> {
        let (status, _, bytes) = request(router, "GET", token, uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        bytes
    }

    fn metadata(image: &Value) -> Value {
        serde_json::from_str(image["metadata"].as_str().unwrap_or("{}")).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_run_is_kept_and_any_version_can_be_the_picture_again() {
        let (state, _tmp, alice, bob, img) = seeded().await;
        state.versions.set_users(&["alice"]);
        let router = crate::daemon::router(state.clone());
        let id = img.id.as_str();
        let process = format!("/api/images/{id}/process");

        // The look the upload got is the first version, made on first touch
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &process,
            Some(json!({ "stretchMethod": "arcsinh" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["version"]["seq"], 2);
        assert_eq!(body["version"]["kind"], "processed");
        assert_eq!(body["image"]["versioned"], true);
        let first_run = body["version"]["id"].as_str().unwrap().to_string();
        assert_eq!(body["image"]["default_version_id"], first_run.as_str());
        let first_recipe = body["recipe"].clone();
        let first_preview = bytes_of(&router, &alice, &format!("/api/images/{id}/preview")).await;

        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &process,
            Some(json!({ "stretchMethod": "arcsinh", "contrast": 1.8, "stretchFactor": 0.4 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let second_run = body["version"]["id"].as_str().unwrap().to_string();

        let list = listed(&router, &alice, id).await;
        assert_eq!(
            kinds(&list),
            vec![
                (3, "processed".to_string()),
                (2, "processed".to_string()),
                (1, "fast".to_string())
            ]
        );
        assert_eq!(list["default_version_id"], second_run.as_str());
        assert_eq!(list["pinned"], false);
        let (newest, older, fast) = (
            &list["versions"][0],
            &list["versions"][1],
            &list["versions"][2],
        );
        assert_eq!(newest["is_default"], true);
        assert_eq!(
            newest["parent_id"],
            first_run.as_str(),
            "tweaked from the one showing"
        );
        assert_eq!(older["recipe"], first_recipe);
        assert_eq!(older["parent_id"], fast["id"]);
        assert_eq!(
            fast["full_url"],
            Value::Null,
            "an upload's look has no full-size picture"
        );
        assert_eq!(fast["recipe"], Value::Null);

        // Looking at a version changes nothing, and its pictures are for keeps
        let uri = older["preview_url"].as_str().unwrap();
        let (status, headers, kept_preview) = request(&router, "GET", &alice, uri, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kept_preview, first_preview);
        assert!(headers[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("immutable"));
        let full = bytes_of(&router, &alice, newest["full_url"].as_str().unwrap()).await;
        let full = image::load_from_memory(&full).unwrap();
        assert_eq!(
            (full.width() as i64, full.height() as i64),
            (
                newest["width"].as_i64().unwrap(),
                newest["height"].as_i64().unwrap()
            )
        );
        assert_eq!(
            listed(&router, &alice, id).await["default_version_id"],
            second_run.as_str()
        );

        // The first run is the picture again: its bytes, its recipe
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/versions/{first_run}/default"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["image"]["default_version_id"], first_run.as_str());
        assert_eq!(body["image"]["default_pinned"], true);
        assert_eq!(
            metadata(&body["image"])["processing"]["recipe"],
            first_recipe
        );
        assert_eq!(
            bytes_of(&router, &alice, &format!("/api/images/{id}/preview")).await,
            first_preview
        );

        // And the look the upload got: no record of a run
        let fast_id = fast["id"].as_str().unwrap();
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/versions/{fast_id}/default"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(metadata(&body["image"]).get("processing"), None);
        assert_eq!(
            bytes_of(&router, &alice, &format!("/api/images/{id}/preview")).await,
            bytes_of(&router, &alice, fast["preview_url"].as_str().unwrap()).await
        );
        assert_eq!(
            listed(&router, &alice, id).await["versions"]
                .as_array()
                .unwrap()
                .len(),
            3,
            "nothing new was made"
        );

        // Names; the default stays on the list; the others can go
        let one = format!("/api/images/{id}/versions/{second_run}");
        let (status, body) = call(
            &router,
            "PATCH",
            &alice,
            &one,
            Some(json!({ "name": "Punchy", "description": "more contrast" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["name"].as_str(), body["description"].as_str()),
            (Some("Punchy"), Some("more contrast"))
        );
        let (status, body) = call(
            &router,
            "PATCH",
            &alice,
            &one,
            Some(json!({ "name": "x".repeat(200) })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "invalid_version");
        let (status, body) = call(
            &router,
            "DELETE",
            &alice,
            &format!("/api/images/{id}/versions/{fast_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "default_version");
        let (status, _) = call(&router, "DELETE", &alice, &one, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _) = call(&router, "GET", &alice, &one, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            listed(&router, &alice, id).await["versions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // Not another user's to see
        let (status, _) = call(
            &router,
            "GET",
            &bob,
            &format!("/api/images/{id}/versions"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = request(&router, "GET", &bob, uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_is_kept_for_a_user_versions_are_not_on_for() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let id = img.id.as_str();
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/process"),
            Some(json!({ "stretchMethod": "arcsinh" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["version"], Value::Null);
        assert_eq!(body["image"]["versioned"], false);
        assert_eq!(body["image"]["default_version_id"], Value::Null);
        let (status, body) = call(
            &router,
            "GET",
            &alice,
            &format!("/api/images/{id}/versions"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "versions_unavailable");
        assert!(versions::list(&state, id).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_list_of_an_image_from_before_versions_starts_with_what_it_shows() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let id = img.id.as_str();
        // Processed before versions were on
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/process"),
            Some(json!({ "stretchMethod": "arcsinh" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = bytes_of(&router, &alice, &format!("/api/images/{id}/preview")).await;

        state.versions.set_users(&["*"]);
        let list = listed(&router, &alice, id).await;
        assert_eq!(kinds(&list), vec![(1, "processed".to_string())]);
        let only = &list["versions"][0];
        assert_eq!(only["is_default"], true);
        assert_eq!(only["recipe"], body["recipe"]);
        assert_eq!(
            only["full_url"],
            Value::Null,
            "only the preview was kept back then"
        );
        assert_eq!(
            bytes_of(&router, &alice, only["preview_url"].as_str().unwrap()).await,
            shown
        );
        // Asking again makes nothing more
        assert_eq!(kinds(&listed(&router, &alice, id).await).len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_attached_file_is_a_version_and_going_back_to_it_makes_no_new_one() {
        let (state, _tmp, alice, _bob, img) = seeded().await;
        state.versions.set_users(&["alice"]);
        let router = crate::daemon::router(state.clone());
        let id = img.id.as_str();

        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            320,
            200,
            image::Rgb([200, 40, 40]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        let png = png.into_inner();
        let attach = axum::http::Request::builder()
            .method("PUT")
            .uri(format!("/api/images/{id}/rendition"))
            .header("Authorization", format!("Bearer {alice}"))
            .header(header::CONTENT_TYPE, "image/png")
            .body(axum::body::Body::from(png.clone()))
            .unwrap();
        let resp = router.clone().oneshot(attach).await.unwrap();
        let status = resp.status();
        let body = json(&to_bytes(resp.into_body(), 1 << 20).await.unwrap());
        assert_eq!(status, StatusCode::OK, "{body}");

        let list = listed(&router, &alice, id).await;
        assert_eq!(
            kinds(&list),
            vec![(2, "external".to_string()), (1, "fast".to_string())]
        );
        let attached = list["versions"][0].clone();
        assert_eq!(attached["is_default"], true);
        assert_eq!(
            (attached["width"].as_i64(), attached["height"].as_i64()),
            (Some(320), Some(200))
        );
        assert_eq!(
            bytes_of(&router, &alice, attached["full_url"].as_str().unwrap()).await,
            png,
            "the file as it was sent"
        );

        // Processed here over it, then back to the attached file
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/process?force=true"),
            Some(json!({ "stretchMethod": "arcsinh" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["version"]["seq"], 3);
        let (status, body) = call(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/rendition/revert"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["image"]["default_version_id"], attached["id"]);
        assert_eq!(body["image"]["default_pinned"], true);
        let list = listed(&router, &alice, id).await;
        assert_eq!(
            kinds(&list).len(),
            3,
            "the attached file's version, not a copy of it"
        );
    }
}

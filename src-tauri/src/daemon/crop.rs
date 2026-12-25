//! `POST /api/images/{id}/crop`: set or clear the owner's crop of an
//! image (`crate::crop`).
//!
//! Body: `{"x", "y", "w", "h"}` in pixels of the image's frame, origin
//! top left, or `null` to clear. Answers 200 with the image.
//!
//! - 404: not the caller's image.
//! - 422 `not_croppable`: the image has nothing to draw again from (it is
//!   neither a FITS image the server can process nor a composite).
//! - 422 `invalid_crop`: the rectangle is not one, is under 32 pixels a
//!   side, does not lie inside the frame, or the frame's size is unknown.
//!
//! A rectangle that is the whole frame is no crop, and is stored as none.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use diesel::prelude::*;

use super::api::{image_out_linked, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::images::fetch_owned_image;
use crate::crop::{frame_of, CropRect};
use crate::db::models::Image;

fn refused(error: &str, message: String) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
        .into_response()
}

/// Why a crop request was not carried out.
enum Refusal {
    NotFound,
    NotCroppable,
    Invalid(String),
    Internal(String),
}

/// Check `wanted` against the image and store it. `None` clears.
fn store_crop(
    state: &DaemonState,
    user_id: &str,
    id: &str,
    wanted: Option<CropRect>,
) -> Result<Image, Refusal> {
    use crate::db::schema::images;
    let internal = |e: &dyn std::fmt::Display| Refusal::Internal(e.to_string());
    let mut conn = state.db.get().map_err(|e| internal(&e))?;
    let image = fetch_owned_image(&mut conn, user_id, id)
        .map_err(|e| internal(&e))?
        .ok_or(Refusal::NotFound)?;
    if !crate::composite::is_composite(&image) && !super::process::processable(&image) {
        return Err(Refusal::NotCroppable);
    }
    let stored = match wanted {
        None => None,
        Some(crop) => {
            let frame = frame_of(&image).ok_or_else(|| {
                Refusal::Invalid("the size of this image's frame is not known".to_string())
            })?;
            crop.check(frame).map_err(Refusal::Invalid)?;
            (!crop.is_whole(frame)).then(|| crop.to_stored())
        }
    };
    diesel::update(images::table.find(id))
        .set((
            images::crop_rect.eq(stored),
            images::updated_at.eq(chrono::Utc::now().naive_utc()),
        ))
        .execute(&mut conn)
        .map_err(|e| internal(&e))?;
    images::table
        .find(id)
        .first::<Image>(&mut conn)
        .map_err(|e| internal(&e))
}

pub async fn set_crop(
    State(state): State<Arc<DaemonState>>,
    user: AuthedUser,
    Path(id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let wanted = match CropRect::from_request(&body) {
        Ok(wanted) => wanted,
        Err(problem) => return refused("invalid_crop", problem),
    };
    let task_state = state.clone();
    let user_id = user.user_id.clone();
    let stored =
        tokio::task::spawn_blocking(move || store_crop(&task_state, &user_id, &id, wanted)).await;
    match stored {
        Ok(Ok(image)) => Json(image_out_linked(&state, image).await).into_response(),
        Ok(Err(Refusal::NotFound)) => not_found(),
        Ok(Err(Refusal::NotCroppable)) => refused(
            "not_croppable",
            "this image has no FITS file to draw again from".to_string(),
        ),
        Ok(Err(Refusal::Invalid(problem))) => refused("invalid_crop", problem),
        Ok(Err(Refusal::Internal(e))) => internal("set crop", e),
        Err(e) => internal("set crop task", e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::composite::tests::upload_filter;
    use crate::daemon::upload::tests::{seeded, send};
    use crate::db::schema::images;

    fn row(state: &DaemonState, id: &str) -> Image {
        let mut conn = state.db.get().unwrap();
        images::table.find(id).first(&mut conn).unwrap()
    }

    async fn crop(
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
            serde_json::to_vec(&body).unwrap(),
            &[],
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_owner_sets_and_clears_a_crop() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_filter(&router, &alice, "IC 1848", "H", 96).await;
        let before = row(&state, &id);
        assert_eq!(frame_of(&before), Some((96, 96)));
        assert_eq!(before.crop_rect, None);

        // So the two timestamps cannot be the same instant
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let wanted = serde_json::json!({ "x": 8, "y": 0, "w": 80, "h": 90 });
        let (status, image) = crop(&router, &alice, &id, wanted).await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert_eq!(image["id"], id.as_str());
        assert_eq!(image["crop_rect"], r#"{"x":8,"y":0,"w":80,"h":90}"#);
        let cropped = row(&state, &id);
        assert_eq!(
            CropRect::of(&cropped),
            Some(CropRect {
                x: 8,
                y: 0,
                w: 80,
                h: 90
            })
        );
        assert!(cropped.updated_at > before.updated_at);
        // The frame is still the file's: the crop is beside it, not in it
        assert_eq!(frame_of(&cropped), Some((96, 96)));

        // The image as read afterwards carries it too
        let (status, read) = send(
            &router,
            "GET",
            &format!("/api/images/{id}"),
            &alice,
            Vec::new(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(read["crop_rect"], r#"{"x":8,"y":0,"w":80,"h":90}"#);

        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let (status, image) = crop(&router, &alice, &id, serde_json::Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert!(image["crop_rect"].is_null());
        let cleared = row(&state, &id);
        assert_eq!(cleared.crop_rect, None);
        assert!(cleared.updated_at > cropped.updated_at);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_whole_frame_is_no_crop() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_filter(&router, &alice, "IC 1848", "H", 96).await;
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 1, "y": 1, "w": 64, "h": 64 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, image) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 0, "y": 0, "w": 96, "h": 96 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert!(image["crop_rect"].is_null());
        assert_eq!(row(&state, &id).crop_rect, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_rectangle_is_refused_and_nothing_changes() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_filter(&router, &alice, "IC 1848", "H", 96).await;
        let good = serde_json::json!({ "x": 4, "y": 4, "w": 64, "h": 64 });
        assert_eq!(crop(&router, &alice, &id, good).await.0, StatusCode::OK);
        let before = row(&state, &id);

        for (body, part) in [
            (
                serde_json::json!({ "x": -1, "y": 0, "w": 64, "h": 64 }),
                "x cannot be negative",
            ),
            (
                serde_json::json!({ "x": 0, "y": 0, "w": 31, "h": 64 }),
                "at least 32",
            ),
            (
                serde_json::json!({ "x": 40, "y": 0, "w": 64, "h": 64 }),
                "does not lie inside the 96 x 96 frame",
            ),
            (serde_json::json!({ "x": 0, "y": 0, "w": 64 }), "needs h"),
            (serde_json::json!([0, 0, 64, 64]), "or null"),
        ] {
            let (status, answer) = crop(&router, &alice, &id, body.clone()).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_eq!(answer["error"], "invalid_crop", "{body}");
            let message = answer["message"].as_str().unwrap();
            assert!(message.contains(part), "{body}: {message}");
        }
        let after = row(&state, &id);
        assert_eq!(after.crop_rect, before.crop_rect);
        assert_eq!(after.updated_at, before.updated_at);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_owner_can_crop_and_only_what_can_be_drawn_again() {
        let (state, _tmp, alice, bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_filter(&router, &alice, "IC 1848", "H", 96).await;
        let wanted = serde_json::json!({ "x": 4, "y": 4, "w": 64, "h": 64 });

        let (status, _) = crop(&router, &bob, &id, wanted.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = crop(&router, &bob, &id, serde_json::Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = crop(&router, &alice, "no-such-image", wanted.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(row(&state, &id).crop_rect, None);

        // A picture with no FITS behind it: nothing to cut and draw again
        let (status, registered) = send(
            &router,
            "POST",
            "/api/upload/images",
            &alice,
            serde_json::to_vec(&serde_json::json!({
                "filename": "phone-snapshot.jpg",
                "content_hash": "0".repeat(64),
            }))
            .unwrap(),
            &[],
        )
        .await;
        assert!(status.is_success(), "{registered}");
        let jpeg = registered["id"].as_str().unwrap();
        let (status, answer) = crop(&router, &alice, jpeg, wanted).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["error"], "not_croppable");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_composite_takes_a_crop_in_its_own_frame() {
        let (state, _tmp, alice, _bob) = seeded().await;
        let router = crate::daemon::router(state.clone());
        let h = upload_filter(&router, &alice, "IC 1848", "H", 96).await;
        let o = upload_filter(&router, &alice, "IC 1848", "O", 96).await;
        let (status, made) = send(
            &router,
            "POST",
            "/api/composites",
            &alice,
            serde_json::to_vec(&serde_json::json!({
                "components": [
                    { "imageId": h, "channel": "H" },
                    { "imageId": o, "channel": "O" },
                ],
                "palette": "hoo",
            }))
            .unwrap(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let id = made["id"].as_str().unwrap();
        let frame = frame_of(&row(&state, id)).expect("a composite knows its frame");

        let (status, image) = crop(
            &router,
            &alice,
            id,
            serde_json::json!({ "x": 2, "y": 2, "w": frame.0 - 4, "h": frame.1 - 4 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert!(image["crop_rect"].is_string());
        let (status, answer) = crop(
            &router,
            &alice,
            id,
            serde_json::json!({ "x": 2, "y": 2, "w": frame.0, "h": frame.1 }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer["error"], "invalid_crop");
    }
}

//! `POST /api/images/{id}/crop`: set or clear the owner's crop of an
//! image (`crate::crop`), and draw its picture again.
//!
//! Body: `{"x", "y", "w", "h"}` in pixels of the image's frame, origin
//! top left, or `null` to clear. Answers 200 with the image.
//!
//! - 404: not the caller's image.
//! - 422 `not_croppable`: the image has nothing to draw again from (it is
//!   neither a FITS image the server can process nor a composite).
//! - 422 `invalid_crop`: the rectangle is not one, is under 32 pixels a
//!   side, does not lie inside the frame, or the frame's size is unknown.
//! - 422 (the process route's answer): the original FITS is not reachable
//!   from this server.
//! - 429: another run of the caller's is in flight. Nothing is stored.
//!
//! A rectangle that is the whole frame is no crop, and is stored as none.
//! A request for the crop the image already has changes nothing.
//!
//! The picture is drawn before the crop is stored, so a crop that is on
//! the row is a crop the preview shows:
//!
//! - with the image's own recipe (`metadata.processing.recipe`) when it
//!   has been processed here, so its look stays;
//! - from the refined master when the refined picture is the one shown
//!   (`crate::refine`): the pass that made it is not run again;
//! - otherwise with the look an upload gets (`fits_variant`);
//! - not at all when the preview was attached from outside Astra
//!   (`rendition`): that picture is the owner's own file. The crop is
//!   stored and applies to what is run here later.
//!
//! A composite is drawn from its components with the look it has
//! (`composite::store::set_crop`); its rectangle is in its own frame,
//! which is its components' after the automatic crop.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use diesel::prelude::*;
use hoardfs_core::Quality;

use super::api::{image_out_linked, internal, not_found};
use super::auth::AuthedUser;
use super::DaemonState;
use crate::commands::hoardfs::resolve_hfs_path;
use crate::commands::images::fetch_owned_image;
use crate::crop::{frame_of, CropRect};
use crate::db::models::Image;
use crate::db::tenancy;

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
    /// The original FITS is elsewhere; only its cached preview is here.
    SourceUnavailable,
    Internal(String),
}

impl From<String> for Refusal {
    fn from(e: String) -> Self {
        Refusal::Internal(e)
    }
}

/// The crop `wanted` comes to on `image`: checked against its frame, and
/// none when it is all of it.
fn checked(image: &Image, wanted: Option<CropRect>) -> Result<Option<CropRect>, Refusal> {
    if !crate::composite::is_composite(image) && !super::process::processable(image) {
        return Err(Refusal::NotCroppable);
    }
    let Some(crop) = wanted else {
        return Ok(None);
    };
    let frame = frame_of(image).ok_or_else(|| {
        Refusal::Invalid("the size of this image's frame is not known".to_string())
    })?;
    crop.check(frame).map_err(Refusal::Invalid)?;
    Ok((!crop.is_whole(frame)).then_some(crop))
}

/// The recipe the image was last drawn with here, if it was.
fn stored_recipe(image: &Image) -> Option<processinator::Recipe> {
    let recipe = super::rendition::processing_info(image)?
        .get("recipe")?
        .clone();
    processinator::Recipe::from_value(recipe).ok()
}

/// Store the preview and thumbnail of `path`.
fn store_renditions(
    rt: &tokio::runtime::Handle,
    hfs: &hoardfs_volume::HoardFs,
    volume: &str,
    path: &str,
    preview: &[u8],
    thumbnail: &[u8],
) -> Result<(), String> {
    for (quality, bytes) in [(Quality::Preview, preview), (Quality::Thumbnail, thumbnail)] {
        rt.block_on(hfs.add_variant(volume, path, quality.clone(), bytes, "image/jpeg"))
            .map_err(|e| format!("store {quality:?} variant: {e}"))?;
    }
    Ok(())
}

/// Draw the preview and thumbnail of the FITS file `source` with the look
/// an upload gets, cut to `crop`, and store them.
pub(crate) fn store_default_renditions(
    rt: &tokio::runtime::Handle,
    hfs: &hoardfs_volume::HoardFs,
    volume: &str,
    path: &str,
    source: &[u8],
    crop: Option<CropRect>,
) -> Result<(), String> {
    let (preview, thumbnail) = crate::fits_variant::render_default(source, crop)?;
    store_renditions(rt, hfs, volume, path, &preview.data, &thumbnail.data)
}

/// Draw `image`'s picture again, cut to `crop`, and store it. The storage
/// lock is held to read the file and to write the pictures, not while
/// they are drawn. Answers with the pictures, for the version kept of
/// them (`crate::versions`).
fn redraw(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    user_id: &str,
    image: &Image,
    crop: Option<CropRect>,
) -> Result<crate::versions::NewVersion, Refusal> {
    use crate::versions::{Kind, NewVersion, Pictures};
    let keep = state.versions.for_user(user_id);
    let path = resolve_hfs_path(image).ok_or(Refusal::NotCroppable)?;
    let volume = tenancy::volume_name(user_id);
    let lock = || {
        state
            .hoardfs
            .lock()
            .map_err(|_| "HoardFS lock poisoned".to_string())
    };
    let bytes = rt
        .block_on(lock()?.get_file(&volume, &path))
        .map_err(|e| format!("FITS fetch {path}: {e}"))?;
    // Every FITS file begins with a "SIMPLE" card; anything else is the
    // cached preview standing in for an original that is not here
    if !bytes.starts_with(b"SIMPLE") {
        return Err(Refusal::SourceUnavailable);
    }
    let new = match stored_recipe(image) {
        // The refined picture is cut from its master: it has no recipe
        // to run again, and the chain that made it is minutes long
        _ if crate::refine::is_shown(image) => {
            let drawn =
                crate::refine::pass::draw_master_whole(state, rt, user_id, image, crop, keep)?;
            let mut new = NewVersion::new(
                Kind::Refined,
                Pictures {
                    full: keep.then(|| (drawn.full, "image/jpeg".to_string())),
                    preview: drawn.preview,
                    thumbnail: drawn.thumbnail,
                    size: drawn.size,
                },
            );
            new.master = keep.then_some(drawn.master);
            new
        }
        Some(recipe) => {
            let drawn = crate::processing::recipe_fits_bytes(bytes, recipe, crop)?;
            NewVersion::new(
                Kind::Processed,
                Pictures {
                    full: match keep {
                        true => Some(crate::versions::full_jpeg(&drawn.full)?),
                        false => None,
                    },
                    preview: drawn.preview_jpeg,
                    thumbnail: drawn.thumbnail_jpeg,
                    size: (drawn.full.width(), drawn.full.height()),
                },
            )
        }
        None => {
            let (preview, thumbnail) = crate::fits_variant::render_default(&bytes, crop)?;
            NewVersion::new(
                Kind::Fast,
                Pictures {
                    full: None,
                    preview: preview.data,
                    thumbnail: thumbnail.data,
                    size: (0, 0),
                },
            )
        }
    };
    let hfs = lock()?;
    store_renditions(
        rt,
        &hfs,
        &volume,
        &path,
        &new.pictures.preview,
        &new.pictures.thumbnail,
    )?;
    Ok(new)
}

/// Check `wanted` against the image, draw the picture with it, store it.
/// `None` clears.
fn apply(
    state: &DaemonState,
    rt: &tokio::runtime::Handle,
    permit: &super::process::ProcessingPermit,
    user_id: &str,
    id: &str,
    wanted: Option<CropRect>,
) -> Result<Image, Refusal> {
    use crate::db::schema::images;
    let image = {
        let mut conn = state.db.get().map_err(|e| e.to_string())?;
        fetch_owned_image(&mut conn, user_id, id)?.ok_or(Refusal::NotFound)?
    };
    let crop = checked(&image, wanted)?;
    if crop == CropRect::of(&image) {
        return Ok(image);
    }

    // A composite is drawn from its components, by the code that draws
    // it every other time; it stores the crop with the picture.
    if crate::composite::is_composite(&image) {
        use crate::composite::store::CompositeError;
        let image = crate::composite::store::set_crop(state, rt, permit, user_id, id, crop)
            .map_err(|e| match e {
                CompositeError::NotFound => Refusal::NotFound,
                CompositeError::SourceUnavailable(_) => Refusal::SourceUnavailable,
                CompositeError::Invalid(m) | CompositeError::InvalidPrep(m) => Refusal::Invalid(m),
                CompositeError::Internal(m) => Refusal::Internal(m),
            })?;
        log::info!(
            "crop of composite {id} for {user_id}: {}",
            crop.map_or("cleared".to_string(), |c| format!(
                "{} x {} at ({}, {})",
                c.w, c.h, c.x, c.y
            ))
        );
        return Ok(image);
    }

    // An attached rendition is the owner's own picture: not redrawn.
    let redrawn = !super::rendition::is_externally_processed(&image);
    // The picture about to be replaced is kept first, where versions are
    // kept and the image has none yet
    let image = match redrawn {
        true => crate::versions::before_run(state, rt, &image),
        false => image,
    };
    let parent = image.default_version_id.clone();
    let version = match redrawn {
        true => Some(redraw(state, rt, user_id, &image, crop)?),
        false => None,
    };

    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    // The row as it is now: the picture took a while, and other routes
    // write metadata too
    let current = images::table
        .find(id)
        .first::<Image>(&mut conn)
        .map_err(|e| e.to_string())?;
    let mut metadata = current.metadata.clone();
    if redrawn {
        // The record of the last run says what the frame was cut to
        if let Some(mut root) = metadata
            .as_deref()
            .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        {
            if let Some(processing) = root.get_mut("processing").and_then(|p| p.as_object_mut()) {
                processing.insert("crop".to_string(), serde_json::json!(crop));
                metadata = Some(root.to_string());
            }
        }
    }
    diesel::update(images::table.find(id))
        .set((
            images::crop_rect.eq(crop.map(CropRect::to_stored)),
            images::metadata.eq(metadata),
            images::updated_at.eq(chrono::Utc::now().naive_utc()),
        ))
        .execute(&mut conn)
        .map_err(|e| e.to_string())?;
    let image = images::table
        .find(id)
        .first::<Image>(&mut conn)
        .map_err(|e| e.to_string())?;
    drop(conn);

    // The renditions were rewritten: their cached digests are stale and
    // any signed record that names them must follow the bytes
    if redrawn {
        if let Some(blob_id) = image.blob_id.as_deref() {
            if let Err(e) = crate::share::records::on_variant_written(
                &state.db,
                &state.hoardfs,
                state.signer.as_deref(),
                blob_id,
                &crate::share::records::PUBLIC_RENDITIONS,
            ) {
                log::warn!("crop {id}: digest invalidation after variant rewrite failed: {e}");
            }
        }
    }
    log::info!(
        "crop of image {id} for {user_id}: {}{}",
        crop.map_or("cleared".to_string(), |c| format!(
            "{} x {} at ({}, {})",
            c.w, c.h, c.x, c.y
        )),
        if redrawn { ", picture redrawn" } else { "" }
    );
    // The picture with this crop is a version of its own, made from the
    // one that was showing
    let image = match version {
        Some(mut new) => {
            new.parent = parent;
            match crate::versions::after_run(state, rt, &image, new) {
                Some(_) => crate::versions::current(state, &image),
                None => image,
            }
        }
        None => image,
    };
    Ok(image)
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
    // Drawing the picture again is a pipeline run: one per user at a
    // time, as for /process
    let permit = match state.processing.acquire(&user.user_id).await {
        Ok(permit) => permit,
        Err(busy) => return super::process::busy_response(busy),
    };
    let rt = tokio::runtime::Handle::current();
    let task_state = state.clone();
    let user_id = user.user_id.clone();
    let done = tokio::task::spawn_blocking(move || {
        // The slot is held until the picture is stored
        let permit = permit;
        apply(&task_state, &rt, &permit, &user_id, &id, wanted)
    })
    .await;
    match done {
        Ok(Ok(image)) => Json(image_out_linked(&state, image).await).into_response(),
        Ok(Err(Refusal::NotFound)) => not_found(),
        Ok(Err(Refusal::NotCroppable)) => refused(
            "not_croppable",
            "this image has no FITS file to draw again from".to_string(),
        ),
        Ok(Err(Refusal::Invalid(problem))) => refused("invalid_crop", problem),
        Ok(Err(Refusal::SourceUnavailable)) => super::process::source_unavailable(),
        Ok(Err(Refusal::Internal(e))) => internal("set crop", e),
        Err(e) => internal("set crop task", e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::composite::tests::upload_filter;
    use crate::daemon::process::tests::request;
    use crate::daemon::upload::tests::{seeded, send, stack_fits, upload_bytes};
    use crate::db::schema::images;

    /// A 120 x 100 stack whose left 20 columns are a bright band (what a
    /// stack's ragged border looks like to the stretch), with one star in
    /// the good part. `level` is the sky.
    fn bordered_fits(level: f32) -> Vec<u8> {
        let (width, height) = (120usize, 100usize);
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let star = (70..74).contains(&x) && (40..44).contains(&y);
                pixels.push(if x < 20 {
                    3000.0
                } else if star {
                    5000.0
                } else {
                    // A little texture, so the sky is not one flat number
                    level + ((x * 7 + y * 13) % 11) as f32
                });
            }
        }
        stack_fits(
            "NGC 1499",
            Some("H"),
            "2026-12-14T03:10:00",
            width,
            height,
            &pixels,
        )
    }

    /// The test daemon with the FITS rendition generator the real one
    /// registers (`daemon::run`), so an upload has a preview from the
    /// start.
    async fn seeded_with_renditions() -> (Arc<DaemonState>, tempfile::TempDir, String, String) {
        let seeded = seeded().await;
        seeded.0.hoardfs.lock().unwrap().set_variant_pipeline(
            hoardfs_variant::VariantPipeline::new()
                .with_image_generator()
                .register(Box::new(crate::fits_variant::FitsVariantGenerator::new())),
        );
        seeded
    }

    async fn upload_bordered(router: &axum::Router, token: &str) -> String {
        upload_bytes(router, token, "NGC1499-H.fits", bordered_fits(100.0), false)
            .await
            .0
    }

    /// (width, height) of the rendition `kind` ("preview" / "thumbnail")
    /// as the owner is served it, and its bytes.
    async fn picture(
        router: &axum::Router,
        token: &str,
        id: &str,
        kind: &str,
    ) -> ((u32, u32), Vec<u8>) {
        let (status, _, bytes) = request(
            router,
            "GET",
            token,
            &format!("/api/images/{id}/{kind}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{kind} of {id}");
        let decoded = image::load_from_memory(&bytes).expect("a picture");
        ((decoded.width(), decoded.height()), bytes)
    }

    /// The stretch-data answer for `id`: its ETag and the payload header.
    async fn editor_data(
        router: &axum::Router,
        token: &str,
        id: &str,
    ) -> (String, serde_json::Value, Vec<u8>) {
        let (status, headers, payload) = request(
            router,
            "GET",
            token,
            &format!("/api/images/{id}/stretch-data"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let etag = headers
            .get(axum::http::header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let header_len = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
        let header = serde_json::from_slice(&payload[4..4 + header_len]).unwrap();
        (etag, header, payload)
    }

    fn metadata_of(state: &DaemonState, id: &str) -> serde_json::Value {
        serde_json::from_str(row(state, id).metadata.as_deref().unwrap()).unwrap()
    }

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
    async fn a_crop_is_a_version_of_its_own_and_the_uncropped_one_comes_back_whole() {
        let (state, _tmp, alice, _bob) = seeded().await;
        state.versions.set_users(&["*"]);
        let router = crate::daemon::router(state.clone());
        let id = upload_filter(&router, &alice, "IC 1848", "H", 96).await;

        let wanted = serde_json::json!({ "x": 8, "y": 0, "w": 80, "h": 90 });
        let (status, image) = crop(&router, &alice, &id, wanted).await;
        assert_eq!(status, StatusCode::OK, "{image}");

        let versions = crate::versions::list(&state, &id).unwrap();
        assert_eq!(versions.len(), 2, "the whole picture, then the cropped one");
        let (cropped, whole) = (&versions[0], &versions[1]);
        assert_eq!(
            (cropped.kind.as_str(), whole.kind.as_str()),
            ("fast", "fast")
        );
        assert_eq!(
            cropped.crop_rect.as_deref(),
            Some(r#"{"x":8,"y":0,"w":80,"h":90}"#)
        );
        assert_eq!(whole.crop_rect, None);
        assert_eq!(cropped.parent_id.as_deref(), Some(whole.id.as_str()));
        assert_eq!(image["default_version_id"], cropped.id.as_str());
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (80, 90));

        // The whole one again: its picture, and no crop on the image
        let (status, body) = send(
            &router,
            "POST",
            &format!("/api/images/{id}/versions/{}/default", whole.id),
            &alice,
            Vec::new(),
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(row(&state, &id).crop_rect, None);
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (96, 96));
        assert_eq!(crate::versions::list(&state, &id).unwrap().len(), 2);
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

    #[tokio::test(flavor = "multi_thread")]
    async fn a_crop_redraws_the_picture_and_clearing_it_brings_the_frame_back() {
        let (state, _tmp, alice, _bob) = seeded_with_renditions().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_bordered(&router, &alice).await;
        assert_eq!(frame_of(&row(&state, &id)), Some((120, 100)));
        let (whole, whole_bytes) = picture(&router, &alice, &id, "preview").await;
        assert_eq!(whole, (120, 100));

        let (status, image) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{image}");
        let (cropped, cropped_bytes) = picture(&router, &alice, &id, "preview").await;
        assert_eq!(cropped, (100, 80));
        assert_eq!(
            picture(&router, &alice, &id, "thumbnail").await.0,
            (100, 80)
        );
        // The bright band is out of the picture, and out of the stretch:
        // the left edge is sky now, not white
        let left_edge = |bytes: &[u8]| {
            let rgb = image::load_from_memory(bytes).unwrap().to_rgb8();
            let rows = rgb.height();
            (0..rows)
                .map(|y| u32::from(rgb.get_pixel(1, y)[0]))
                .sum::<u32>()
                / rows
        };
        assert!(left_edge(&whole_bytes) > 200, "the band is white at first");
        assert!(
            left_edge(&cropped_bytes) < 150,
            "{}",
            left_edge(&cropped_bytes)
        );
        // Never processed here: drawn with the look an upload gets, and no
        // processing record is invented for it
        assert!(metadata_of(&state, &id).get("processing").is_none());

        // The same crop again does nothing at all
        let before = row(&state, &id);
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(row(&state, &id).updated_at, before.updated_at);

        let (status, _) = crop(&router, &alice, &id, serde_json::Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let (again, again_bytes) = picture(&router, &alice, &id, "preview").await;
        assert_eq!(again, (120, 100));
        assert_eq!(again_bytes, whole_bytes, "the picture it had before");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_editor_gets_the_cropped_frame_under_another_cache_key() {
        let (state, _tmp, alice, _bob) = seeded_with_renditions().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_bordered(&router, &alice).await;
        let (whole_etag, whole_header, whole_payload) = editor_data(&router, &alice, &id).await;
        assert_eq!(whole_header["fullWidth"], 120);
        assert_eq!(whole_header["fullHeight"], 100);
        assert!(!whole_etag.contains("-c"), "{whole_etag}");

        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (etag, header, payload) = editor_data(&router, &alice, &id).await;
        assert_eq!(header["fullWidth"], 100);
        assert_eq!(header["fullHeight"], 80);
        assert_eq!(header["width"], 100);
        assert_eq!(header["height"], 80);
        assert!(etag.ends_with("-c20.10.100.80\""), "{etag}");
        assert_ne!(etag, whole_etag);
        assert_ne!(payload, whole_payload);
        // The old key is no longer current: a browser holding the whole
        // frame is sent the cropped one
        let (status, _, _) = crate::daemon::process::tests::get_with_headers(
            &router,
            &alice,
            &format!("/api/images/{id}/stretch-data"),
            &[(axum::http::header::IF_NONE_MATCH, whole_etag.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Another rectangle is another key; no crop is the first key again
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 24, "y": 10, "w": 96, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(editor_data(&router, &alice, &id)
            .await
            .0
            .ends_with("-c24.10.96.80\""));
        let (status, _) = crop(&router, &alice, &id, serde_json::Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let (etag, header, payload) = editor_data(&router, &alice, &id).await;
        assert_eq!(etag, whole_etag);
        assert_eq!(header["fullWidth"], 120);
        assert_eq!(payload, whole_payload);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn apply_cuts_to_the_crop_and_a_later_crop_keeps_the_look() {
        let (state, _tmp, alice, _bob) = seeded_with_renditions().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_bordered(&router, &alice).await;
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // The live stretch's Apply, on a cropped image
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/process"),
            Some(serde_json::json!({ "stretchMethod": "mtf", "bgPercent": 0.3, "sigma": 2.0 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let (applied, applied_bytes) = picture(&router, &alice, &id, "preview").await;
        assert_eq!(applied, (100, 80));
        let processing = metadata_of(&state, &id)["processing"].clone();
        assert_eq!(
            processing["crop"],
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 })
        );
        let recipe = processing["recipe"].clone();
        assert!(recipe["steps"].is_array());

        // The processing dialog's run is cut too
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/process"),
            Some(serde_json::json!({ "targetType": "nebula" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (100, 80));
        // ... and so is a recipe sent back
        let (status, _, body) = request(
            &router,
            "POST",
            &alice,
            &format!("/api/images/{id}/process"),
            Some(serde_json::json!({ "recipe": recipe })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let (again, again_bytes) = picture(&router, &alice, &id, "preview").await;
        assert_eq!(again, (100, 80));
        assert_eq!(
            again_bytes, applied_bytes,
            "same recipe, same crop, same bytes"
        );

        // Another crop: drawn with that recipe, which stays the record
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 30, "y": 0, "w": 90, "h": 100 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (90, 100));
        let processing = metadata_of(&state, &id)["processing"].clone();
        assert_eq!(processing["recipe"], recipe);
        assert_eq!(
            processing["crop"],
            serde_json::json!({ "x": 30, "y": 0, "w": 90, "h": 100 })
        );

        // Cleared: the whole frame with the same look, and the record
        // says so
        let (status, _) = crop(&router, &alice, &id, serde_json::Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (120, 100));
        let processing = metadata_of(&state, &id)["processing"].clone();
        assert_eq!(processing["recipe"], recipe);
        assert!(processing["crop"].is_null());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_crop_waits_for_the_users_other_run_and_stores_nothing() {
        let (state, _tmp, alice, _bob) = seeded_with_renditions().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_bordered(&router, &alice).await;
        let before = row(&state, &id);
        let held = state.processing.try_acquire("alice").unwrap();
        let (status, answer) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
        let after = row(&state, &id);
        assert_eq!(after.crop_rect, None);
        assert_eq!(after.updated_at, before.updated_at);
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (120, 100));

        drop(held);
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_attached_rendition_is_left_alone() {
        let (state, _tmp, alice, _bob) = seeded_with_renditions().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_bordered(&router, &alice).await;
        // As after attaching a picture made elsewhere
        {
            let mut root = metadata_of(&state, &id);
            root["processing"] =
                serde_json::json!({ "engine": crate::daemon::rendition::ENGINE_EXTERNAL });
            let mut conn = state.db.get().unwrap();
            diesel::update(images::table.find(&id))
                .set(images::metadata.eq(Some(root.to_string())))
                .execute(&mut conn)
                .unwrap();
        }
        let (_, before) = picture(&router, &alice, &id, "preview").await;
        let (status, image) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{image}");
        assert!(image["crop_rect"].is_string(), "the crop is kept");
        let (dims, after) = picture(&router, &alice, &id, "preview").await;
        assert_eq!(dims, (120, 100));
        assert_eq!(after, before, "the owner's own picture is not redrawn");
        assert!(metadata_of(&state, &id)["processing"].get("crop").is_none());
        // What is run here later does use it
        assert_eq!(editor_data(&router, &alice, &id).await.1["fullWidth"], 100);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn renditions_made_late_for_a_cropped_image_are_cropped() {
        // An asset stored without renditions (as before uploads made
        // them), on a row that has a crop
        let (state, _tmp, alice, _bob, img) = crate::daemon::process::tests::seeded().await;
        let router = crate::daemon::router(state.clone());
        {
            let mut conn = state.db.get().unwrap();
            diesel::update(images::table.find(&img.id))
                .set(
                    images::crop_rect.eq(Some(
                        CropRect {
                            x: 16,
                            y: 32,
                            w: 200,
                            h: 100,
                        }
                        .to_stored(),
                    )),
                )
                .execute(&mut conn)
                .unwrap();
        }
        assert_eq!(
            picture(&router, &alice, &img.id, "preview").await.0,
            (200, 100)
        );
        assert_eq!(
            picture(&router, &alice, &img.id, "thumbnail").await.0,
            (200, 100)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn other_content_on_the_same_image_drops_the_crop() {
        let (state, _tmp, alice, _bob) = seeded_with_renditions().await;
        let router = crate::daemon::router(state.clone());
        let id = upload_bordered(&router, &alice).await;
        let (status, _) = crop(
            &router,
            &alice,
            &id,
            serde_json::json!({ "x": 20, "y": 10, "w": 100, "h": 80 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // The stack again, with other pixels, pushed onto the same row
        let other = bordered_fits(140.0);
        let hash = hoardfs_core::BlobId::from_hash(blake3::hash(&other)).to_hex();
        let (status, stored) = send(
            &router,
            "PUT",
            &format!("/api/push/images/{id}/asset"),
            &alice,
            other,
            &[(crate::daemon::ingest::CONTENT_HASH_HEADER, hash.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{stored}");
        assert_eq!(row(&state, &id).crop_rect, None);
        assert_eq!(picture(&router, &alice, &id, "preview").await.0, (120, 100));
    }
}

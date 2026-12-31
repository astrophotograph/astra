//! Image processing commands for astrophotography
//!
//! Provides commands for processing FITS images with stretching and enhancements.

use base64::prelude::*;
use image::imageops::FilterType;
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::Path;
use std::sync::mpsc;
use tauri::{AppHandle, Emitter, Manager, State, Window};

use crate::db::{
    models::{NewCollection, NewCollectionImage, NewImage, UpdateImage},
    repository,
};
use crate::python::image_process::{
    self, ProcessingParams, ProcessingProgress, ProcessingResult, TargetInfo,
};
use crate::state::AppState;

/// Name of the collection for processed images
const PROCESSED_COLLECTION_NAME: &str = "Processed";

/// Maximum thumbnail dimension (width or height)
const THUMBNAIL_SIZE: u32 = 300;
/// JPEG quality for thumbnails (0-100)
const THUMBNAIL_QUALITY: u8 = 80;

/// Generate a base64-encoded JPEG thumbnail from an image file
fn generate_thumbnail(image_path: &Path) -> Result<String, String> {
    // Load the image
    let img = image::open(image_path).map_err(|e| format!("Failed to open image: {}", e))?;

    // Resize to thumbnail, maintaining aspect ratio
    let thumbnail = img.resize(THUMBNAIL_SIZE, THUMBNAIL_SIZE, FilterType::Lanczos3);

    // Convert to RGB8 (in case it's RGBA or other format)
    let rgb_image = thumbnail.to_rgb8();

    // Encode as JPEG to a buffer
    let mut buffer = Cursor::new(Vec::new());
    let mut encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, THUMBNAIL_QUALITY);
    encoder
        .encode(
            rgb_image.as_raw(),
            rgb_image.width(),
            rgb_image.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("Failed to encode thumbnail: {}", e))?;

    // Encode as base64
    let base64_data = BASE64_STANDARD.encode(buffer.into_inner());

    // Return as data URL
    Ok(format!("data:image/jpeg;base64,{}", base64_data))
}

/// Get or create the "Processed" collection
fn get_or_create_processed_collection(
    conn: &mut diesel::SqliteConnection,
    user_id: &str,
) -> Result<String, String> {
    // Try to find existing collection
    if let Some(collection) =
        repository::get_collection_by_name(conn, user_id, PROCESSED_COLLECTION_NAME)
            .map_err(|e| format!("Failed to query collection: {}", e))?
    {
        return Ok(collection.id);
    }

    // Create new collection
    let collection_id = uuid::Uuid::new_v4().to_string();
    let new_collection = NewCollection {
        id: collection_id.clone(),
        user_id: user_id.to_string(),
        name: PROCESSED_COLLECTION_NAME.to_string(),
        description: Some("Automatically processed images".to_string()),
        visibility: "private".to_string(),
        template: None,
        favorite: false,
        tags: Some("processed,auto".to_string()),
        metadata: None,
        archived: false,
    };

    repository::create_collection(conn, &new_collection)
        .map_err(|e| format!("Failed to create collection: {}", e))?;

    log::info!(
        "Created '{}' collection with ID: {}",
        PROCESSED_COLLECTION_NAME,
        collection_id
    );
    Ok(collection_id)
}

/// Input for processing an image
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessImageInput {
    /// Image ID to process
    pub id: String,
    /// Target type override (optional, defaults to "auto")
    pub target_type: Option<String>,
    /// Stretch method (optional, defaults to "statistical")
    pub stretch_method: Option<String>,
    /// Stretch factor (optional, default based on target type)
    pub stretch_factor: Option<f64>,
    /// Whether to remove background (optional, defaults to true)
    pub background_removal: Option<bool>,
    /// Whether to reduce star brightness (optional, defaults to false)
    pub star_reduction: Option<bool>,
    /// Whether to apply color calibration (optional, defaults to true)
    pub color_calibration: Option<bool>,
    /// Noise reduction strength 0-1 (optional, defaults to 0)
    pub noise_reduction: Option<f64>,
    /// Contrast adjustment (optional, defaults to 1.3 for Seestar-like output)
    pub contrast: Option<f64>,
}

/// Response from image processing
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessImageResponse {
    /// Processing result
    #[serde(flatten)]
    pub result: ProcessingResult,
}

/// Find companion FITS file for a given image URL (same logic as in images.rs)
fn find_fits_companion(url: &str) -> Option<String> {
    let path = Path::new(url);

    // Only process image files (jpg, jpeg, png)
    let ext = path.extension()?.to_str()?.to_lowercase();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "png") {
        return None;
    }

    // Try .fit extension first, then .fits
    let stem = path.file_stem()?.to_str()?;
    let parent = path.parent()?;

    for fits_ext in &["fit", "fits"] {
        let fits_path = parent.join(format!("{}.{}", stem, fits_ext));
        if fits_path.exists() {
            return Some(fits_path.to_string_lossy().to_string());
        }
    }

    None
}

/// Process a FITS image with stretch and enhancements
#[tauri::command]
pub async fn process_fits_image(
    state: State<'_, AppState>,
    window: Window,
    input: ProcessImageInput,
) -> Result<ProcessImageResponse, String> {
    // Get the image from the database
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    let mut image = repository::get_image_by_id(&mut conn, &input.id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {}", input.id))?;

    // Lazy populate fits_url if missing
    if image.fits_url.is_none() {
        if let Some(url) = &image.url {
            if let Some(fits_path) = find_fits_companion(url) {
                // Update database with the discovered fits_url
                let update = UpdateImage {
                    fits_url: Some(fits_path.clone()),
                    ..Default::default()
                };
                if let Err(e) = repository::update_image(&mut conn, &input.id, &update) {
                    log::warn!("Failed to update fits_url for image {}: {}", input.id, e);
                } else {
                    log::info!(
                        "Lazily populated fits_url for image {}: {}",
                        input.id,
                        fits_path
                    );
                    image.fits_url = Some(fits_path);
                }
            }
        }
    }

    // Get the FITS file path (prefer fits_url, fallback to url if it's a FITS file)
    let file_path = image
        .fits_url
        .as_ref()
        .or_else(|| {
            // Fallback to url if it's a FITS file
            image.url.as_ref().filter(|u| {
                let lower = u.to_lowercase();
                lower.ends_with(".fit") || lower.ends_with(".fits")
            })
        })
        .ok_or_else(|| "Image has no FITS file path".to_string())?
        .clone();

    // Verify the file exists
    let path = Path::new(&file_path);
    if !path.exists() {
        return Err(format!("FITS file not found: {}", file_path));
    }

    // Determine output directory (create 'processed' subdirectory alongside original)
    let output_dir = path
        .parent()
        .unwrap_or(Path::new("."))
        .join("processed")
        .to_string_lossy()
        .to_string();

    // Get object name from existing metadata for auto-classification
    let object_name: Option<String> = image
        .metadata
        .as_ref()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .and_then(|v| {
            v.get("object_name")
                .and_then(|n| n.as_str().map(String::from))
        });

    // Also check summary/filename for object name
    let object_name = object_name.or_else(|| image.summary.clone());

    // Build processing parameters
    let params = ProcessingParams {
        target_type: input.target_type.unwrap_or_else(|| "auto".to_string()),
        stretch_method: input
            .stretch_method
            .unwrap_or_else(|| "statistical".to_string()),
        stretch_factor: input.stretch_factor.unwrap_or(0.15),
        background_removal: input.background_removal.unwrap_or(true),
        star_reduction: input.star_reduction.unwrap_or(false),
        color_calibration: input.color_calibration.unwrap_or(true),
        noise_reduction: input.noise_reduction.unwrap_or(0.0),
        contrast: input.contrast.unwrap_or(1.3),
        // The desktop command's Python path has no highlight protection
        protect_highlights: false,
    };

    // Create progress channel
    let (progress_tx, progress_rx) = mpsc::channel::<ProcessingProgress>();

    // Spawn a task to forward progress events to the frontend
    let window_clone = window.clone();
    let image_id = input.id.clone();
    std::thread::spawn(move || {
        while let Ok(progress) = progress_rx.recv() {
            let payload = serde_json::json!({
                "imageId": image_id,
                "step": progress.step,
                "progress": progress.progress,
                "message": progress.message,
            });
            if let Err(e) = window_clone.emit("image-processing-progress", payload) {
                log::warn!("Failed to emit progress event: {}", e);
            }
        }
    });

    // Process the image with progress reporting
    let result = image_process::process_image_with_progress(
        &file_path,
        &output_dir,
        &params,
        object_name.as_deref(),
        progress_tx,
    )?;

    // Update image metadata and import processed image
    if result.success {
        let processing_metadata = serde_json::json!({
            "processing": {
                "processed_at": chrono::Utc::now().to_rfc3339(),
                "target_type": result.target_type,
                "target_confidence": 0.85,
                "stretch_method": params.stretch_method,
                "stretch_factor": params.stretch_factor,
                "background_removal": params.background_removal,
                "star_reduction": params.star_reduction,
                "output_fits": result.output_fits_path,
                "output_preview": result.output_preview_path,
                "processing_time": result.processing_time,
            }
        });

        // Merge with existing metadata
        let new_metadata = if let Some(existing) = &image.metadata {
            if let Ok(mut existing_json) = serde_json::from_str::<serde_json::Value>(existing) {
                if let Some(obj) = existing_json.as_object_mut() {
                    obj.insert(
                        "processing".to_string(),
                        processing_metadata["processing"].clone(),
                    );
                }
                serde_json::to_string(&existing_json).ok()
            } else {
                Some(processing_metadata.to_string())
            }
        } else {
            Some(processing_metadata.to_string())
        };

        // Update the original image in database
        let update = UpdateImage {
            metadata: new_metadata,
            ..Default::default()
        };

        if let Err(e) = repository::update_image(&mut conn, &input.id, &update) {
            log::error!("Failed to update image after processing: {}", e);
        }

        // Import processed image into the "Processed" collection
        let processed_fits_path = Path::new(&result.output_fits_path);
        let preview_path = Path::new(&result.output_preview_path);

        // Get or create the "Processed" collection
        match get_or_create_processed_collection(&mut conn, &image.user_id) {
            Ok(collection_id) => {
                // Generate thumbnail from the PNG preview
                let thumbnail = match generate_thumbnail(preview_path) {
                    Ok(thumb) => Some(thumb),
                    Err(e) => {
                        log::warn!("Failed to generate thumbnail for processed image: {}", e);
                        None
                    }
                };

                // Build filename for the processed image
                let filename = processed_fits_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("processed.fits")
                    .to_string();

                // Build summary (use original summary with " (Processed)" suffix)
                let summary = image
                    .summary
                    .as_ref()
                    .map(|s| format!("{} (Processed)", s))
                    .or_else(|| {
                        Some(format!(
                            "{} (Processed)",
                            filename.replace("_processed.fits", "")
                        ))
                    });

                // Build metadata for processed image
                let processed_metadata = serde_json::json!({
                    "source_image_id": image.id,
                    "processing": processing_metadata["processing"],
                });

                // Create new image entry for the processed file
                // Use PNG preview as url for display, FITS as fits_url for processing
                let new_image_id = uuid::Uuid::new_v4().to_string();
                let new_image = NewImage {
                    id: new_image_id.clone(),
                    user_id: image.user_id.clone(),
                    collection_id: Some(collection_id.clone()),
                    filename,
                    url: Some(result.output_preview_path.clone()),
                    summary,
                    description: Some(format!(
                        "Processed from original image using {} stretch (factor: {:.0}%)",
                        params.stretch_method,
                        params.stretch_factor * 100.0
                    )),
                    content_type: Some("image/png".to_string()),
                    favorite: false,
                    tags: Some("processed".to_string()),
                    visibility: Some("private".to_string()),
                    location: image.location.clone(),
                    annotations: None,
                    metadata: Some(processed_metadata.to_string()),
                    thumbnail,
                    fits_url: Some(result.output_fits_path.clone()),
                    blob_id: None,
                };

                match repository::create_image(&mut conn, &new_image) {
                    Ok(created_image) => {
                        // Also add to collection_images junction table
                        let collection_image = NewCollectionImage {
                            id: uuid::Uuid::new_v4().to_string(),
                            collection_id: collection_id.clone(),
                            image_id: created_image.id.clone(),
                        };
                        if let Err(e) =
                            repository::add_image_to_collection(&mut conn, &collection_image)
                        {
                            log::error!("Failed to add image to collection_images: {}", e);
                        }
                        log::info!(
                            "Imported processed image {} into 'Processed' collection",
                            created_image.id
                        );
                    }
                    Err(e) => {
                        log::error!("Failed to import processed image: {}", e);
                    }
                }
            }
            Err(e) => {
                log::error!("Failed to get/create 'Processed' collection: {}", e);
            }
        }
    }

    Ok(ProcessImageResponse { result })
}

/// Get target type classification for an object
#[tauri::command]
pub fn classify_target_type(object_name: String) -> Result<TargetInfo, String> {
    image_process::classify_target(&object_name)
}

/// Get default processing parameters for a target type
#[tauri::command]
pub fn get_processing_defaults(target_type: String) -> Result<ProcessingParams, String> {
    Ok(crate::processing::processing_defaults(&target_type))
}

/// Regenerate preview JPEG and thumbnail for a FITS image
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateResult {
    pub preview_path: String,
    pub thumbnail: String,
}

#[tauri::command]
pub async fn regenerate_preview(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    bg_percent: Option<f64>,
    sigma: Option<f64>,
    green_removal: Option<f64>,
    saturation: Option<f64>,
    // The live stretch editor's view (stretchinator's document), sent when
    // it holds curves or a stretch per channel; see `processing::view_recipe`
    view: Option<serde_json::Value>,
    // The editor's gradient switch; on when absent. Must match what
    // `get_stretch_data` was asked for
    background_removal: Option<bool>,
    contrast: Option<f64>,
) -> Result<RegenerateResult, String> {
    let gradient = background_removal.unwrap_or(true);
    let contrast = contrast.filter(|c| *c > 1.0);
    let view = view
        .map(serde_json::from_value::<processinator::View>)
        .transpose()
        .map_err(|e| format!("Invalid view: {e}"))?;
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    let image = repository::get_image_by_id(&mut conn, &id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {}", id))?;

    // Find the FITS file
    let fits_path = image
        .fits_url
        .as_ref()
        .or_else(|| {
            image.url.as_ref().filter(|u| {
                let lower = u.to_lowercase();
                lower.ends_with(".fit") || lower.ends_with(".fits")
            })
        })
        .ok_or("No FITS file available for this image")?
        .clone();

    let fits_file = Path::new(&fits_path);
    if !fits_file.exists() {
        return Err(format!("FITS file not found: {}", fits_path));
    }

    // Generate preview in local app data dir (survives unmounting remote volumes)
    let preview_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("previews"))
        .unwrap_or_else(|_| std::path::PathBuf::from("/tmp/astra-previews"));
    let _ = std::fs::create_dir_all(&preview_dir);
    let preview_path = preview_dir.join(format!("{}.jpg", id));
    let preview_path_str = preview_path.to_string_lossy().to_string();

    // Use native Rust stretching pipeline (no Python/PyO3 overhead)
    let app_handle = app.clone();
    let image_id = id.clone();
    let output = tokio::task::spawn_blocking({
        let fits = fits_path.clone();
        let out = preview_path_str.clone();
        move || {
            let defaults = crate::stretch::StretchParams::default();
            let params = crate::stretch::StretchParams {
                bg_percent: bg_percent.unwrap_or(0.15),
                sigma: sigma.unwrap_or(3.0),
                green_removal: green_removal.unwrap_or(defaults.green_removal),
                saturation: saturation.unwrap_or(defaults.saturation),
                gradient_removal: gradient,
                ..defaults
            };
            let result = match view {
                Some(view) => crate::stretch::generate_preview_from_recipe(
                    std::path::Path::new(&fits),
                    std::path::Path::new(&out),
                    &crate::processing::view_recipe(
                        params.bg_percent,
                        params.sigma,
                        view,
                        gradient,
                        contrast,
                    )
                    .map_err(|e| e.to_string())?,
                )?,
                // Contrast is a step the flat parameters cannot say, so
                // with it on the plain stretch goes through its recipe too
                None if contrast.is_some() => crate::stretch::generate_preview_from_recipe(
                    std::path::Path::new(&fits),
                    std::path::Path::new(&out),
                    &crate::processing::stretch_recipe(
                        params.bg_percent,
                        params.sigma,
                        Some(params.green_removal),
                        Some(params.saturation),
                        gradient,
                        contrast,
                    ),
                )?,
                None => crate::stretch::generate_preview(
                    std::path::Path::new(&fits),
                    std::path::Path::new(&out),
                    &params,
                )?,
            };

            // Emit event immediately so frontend can show the preview
            let _ = app_handle.emit(
                "preview-ready",
                serde_json::json!({
                    "imageId": image_id,
                    "previewPath": result,
                }),
            );

            Ok::<String, String>(result)
        }
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))?
    .map_err(|e| format!("Preview generation failed: {}", e))?;

    // Generate thumbnail and update DB (can happen after preview is shown)
    let thumb = tokio::task::spawn_blocking({
        let path = output.clone();
        move || generate_thumbnail(Path::new(&path))
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))?
    .map_err(|e| format!("Thumbnail generation failed: {}", e))?;

    // Update the image record
    let update = UpdateImage {
        url: Some(output.clone()),
        thumbnail: Some(thumb.clone()),
        ..Default::default()
    };
    repository::update_image(&mut conn, &id, &update)
        .map_err(|e| format!("Failed to update image: {}", e))?;

    Ok(RegenerateResult {
        preview_path: output,
        thumbnail: thumb,
    })
}

/// Pre-stretch float data + statistics for the WebGL live-stretch preview.
///
/// Returns the raw binary payload built by `stretch::display` (JSON header,
/// reference-channel histogram, planar f32 pixels) as an ArrayBuffer —
/// no JSON serialization of pixel data. The frontend uploads the pixels to
/// a GL texture once and recomputes the stretch per slider change; only
/// Apply (`regenerate_preview`) runs the Rust pipeline again.
#[tauri::command]
pub async fn get_stretch_data(
    state: State<'_, AppState>,
    id: String,
    max_dim: Option<u32>,
    // The editor's gradient switch; on when absent
    gradient: Option<bool>,
) -> Result<tauri::ipc::Response, String> {
    let mut conn = state.db.get().map_err(|e| e.to_string())?;
    let image = repository::get_image_by_id(&mut conn, &id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {}", id))?;

    let fits_path = image
        .fits_url
        .as_ref()
        .or_else(|| {
            image.url.as_ref().filter(|u| {
                let lower = u.to_lowercase();
                lower.ends_with(".fit") || lower.ends_with(".fits")
            })
        })
        .ok_or("No FITS file available for this image")?
        .clone();

    if !Path::new(&fits_path).exists() {
        return Err(format!("FITS file not found: {}", fits_path));
    }

    let payload = tokio::task::spawn_blocking(move || {
        // Same pipeline stages as the Apply path (regenerate_preview):
        // autocrop on and the same gradient switch, so the preview matches
        // the JPEG
        crate::stretch::display::build_stretch_payload(
            Path::new(&fits_path),
            &crate::stretch::StretchParams {
                gradient_removal: gradient.unwrap_or(true),
                ..Default::default()
            },
            max_dim.unwrap_or(4096).clamp(512, 8192),
            // The owner's crop is a daemon feature; the desktop app draws
            // the whole frame
            None,
        )
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))??;

    Ok(tauri::ipc::Response::new(payload))
}

/// Bulk regenerate previews for multiple images with pipelined I/O.
///
/// Processes images concurrently: reads the next FITS while stretching the current one.
/// Emits "bulk-preview-progress" events with { current, total, imageId, status }.
#[tauri::command]
pub async fn bulk_regenerate_previews(
    app: AppHandle,
    state: State<'_, AppState>,
    image_ids: Vec<String>,
    bg_percent: Option<f64>,
    sigma: Option<f64>,
) -> Result<serde_json::Value, String> {
    let total = image_ids.len();
    let preview_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("previews"))
        .unwrap_or_else(|_| std::path::PathBuf::from("/tmp/astra-previews"));
    let _ = std::fs::create_dir_all(&preview_dir);

    let bg = bg_percent.unwrap_or(0.15);
    let sig = sigma.unwrap_or(3.0);

    let mut succeeded = 0usize;
    let mut failed = 0usize;

    // Process with pipelining: up to 2 concurrent (1 reading + 1 stretching)
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(2));

    let mut tasks = Vec::new();

    for (idx, image_id) in image_ids.into_iter().enumerate() {
        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| format!("Semaphore error: {}", e))?;

        let app_h = app.clone();
        let state_db = state.db.clone();
        let prev_dir = preview_dir.clone();

        let task = tokio::task::spawn(async move {
            let _permit = permit;

            // Look up image
            let mut conn = match state_db.get() {
                Ok(c) => c,
                Err(e) => {
                    log::error!("DB error for {}: {}", image_id, e);
                    return (image_id, false);
                }
            };

            let image = match crate::db::repository::get_image_by_id(&mut conn, &image_id) {
                Ok(Some(img)) => img,
                _ => {
                    log::error!("Image not found: {}", image_id);
                    return (image_id, false);
                }
            };

            let fits_path = match image.fits_url.as_ref().or_else(|| {
                image.url.as_ref().filter(|u| {
                    let l = u.to_lowercase();
                    l.ends_with(".fit") || l.ends_with(".fits")
                })
            }) {
                Some(p) => p.clone(),
                None => return (image_id, false),
            };

            let preview_path = prev_dir.join(format!("{}.jpg", image_id));

            // Stretch
            let result = tokio::task::spawn_blocking({
                let fits = fits_path.clone();
                let out = preview_path.clone();
                let app_c = app_h.clone();
                let img_id = image_id.clone();
                move || {
                    let params = crate::stretch::StretchParams {
                        bg_percent: bg,
                        sigma: sig,
                        ..Default::default()
                    };
                    let r = crate::stretch::generate_preview(
                        std::path::Path::new(&fits),
                        &out,
                        &params,
                    );
                    if let Ok(ref path) = r {
                        let _ = app_c.emit(
                            "preview-ready",
                            serde_json::json!({
                                "imageId": img_id,
                                "previewPath": path,
                            }),
                        );
                    }
                    r
                }
            })
            .await;

            let ok = match result {
                Ok(Ok(output)) => {
                    // Generate thumbnail and update DB
                    if let Ok(Ok(thumb)) = tokio::task::spawn_blocking({
                        let p = output.clone();
                        move || generate_thumbnail(std::path::Path::new(&p))
                    })
                    .await
                    {
                        let update = crate::db::models::UpdateImage {
                            url: Some(output),
                            thumbnail: Some(thumb),
                            ..Default::default()
                        };
                        let _ = crate::db::repository::update_image(&mut conn, &image_id, &update);
                    }
                    true
                }
                _ => false,
            };

            // Emit progress
            let _ = app_h.emit(
                "bulk-preview-progress",
                serde_json::json!({
                    "current": idx + 1,
                    "total": total,
                    "imageId": image_id,
                    "status": if ok { "success" } else { "failed" },
                }),
            );

            (image_id, ok)
        });

        tasks.push(task);
    }

    // Await all tasks
    for task in tasks {
        match task.await {
            Ok((_, true)) => succeeded += 1,
            Ok((_, false)) => failed += 1,
            Err(_) => failed += 1,
        }
    }

    Ok(serde_json::json!({
        "total": total,
        "succeeded": succeeded,
        "failed": failed,
    }))
}

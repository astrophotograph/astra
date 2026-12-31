//! Astra - Astronomy Observation Log
//!
//! A Tauri application for tracking and organizing astronomical imaging sessions.

use serde::{Deserialize, Serialize};
use tauri::Manager;

mod commands;
pub mod composite;
pub mod crop;
pub mod daemon;
mod db;
mod fits_variant;
pub mod mail;
pub mod processing;
mod python;
pub mod refine;
pub mod relink;
mod share;
mod state;
pub mod stretch;
pub mod versions;

use state::AppState;

pub use commands::hoardfs::{MigrationReport, VariantVerificationReport};

/// Resolve the desktop app's data directory — matches Tauri's `app_data_dir()`
/// for the `com.erewhon.astra` identifier (e.g. `~/.local/share/com.erewhon.astra`).
fn default_app_data_dir() -> std::path::PathBuf {
    dirs::data_dir()
        .map(|d| d.join("com.erewhon.astra"))
        .expect("could not resolve a platform data directory")
}

/// Run the legacy → HoardFS library migration as a one-shot, outside the GUI.
///
/// Opens the same SQLite database and HoardFS repository the desktop app uses
/// (under [`default_app_data_dir`], or `data_dir` when given), wires up the
/// variant pipeline exactly as the app does, then migrates every pending image.
/// Idempotent and safe to re-run. Backs the `migrate_library` binary.
pub fn run_standalone_migration(
    data_dir: Option<std::path::PathBuf>,
    on_progress: impl FnMut(u32, u32, &str),
) -> Result<MigrationReport, String> {
    let data_dir = data_dir.unwrap_or_else(default_app_data_dir);

    let db_path = data_dir.join("astra.db");
    if !db_path.exists() {
        return Err(format!("Astra database not found at {}", db_path.display()));
    }
    let db_pool = db::init_database(&db_path).map_err(|e| format!("DB init: {}", e))?;

    let hoardfs_dir = data_dir.join("hoardfs");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}", e))?;
    let handle = rt.handle().clone();

    let mut hfs = handle
        .block_on(async {
            match hoardfs_volume::HoardFs::open(&hoardfs_dir).await {
                Ok(hfs) => Ok(hfs),
                Err(_) => hoardfs_volume::HoardFs::init(&hoardfs_dir).await,
            }
        })
        .map_err(|e| format!("HoardFS open/init: {}", e))?;

    // Same variant pipeline the GUI configures (image + FITS generators).
    hfs.set_variant_pipeline(
        hoardfs_variant::VariantPipeline::new()
            .with_image_generator()
            .register(Box::new(fits_variant::FitsVariantGenerator::new())),
    );
    let hoardfs = std::sync::Arc::new(std::sync::Mutex::new(hfs));

    commands::hoardfs::migrate_library_core(&db_pool, &hoardfs, &handle, "local-user", on_progress)
}

/// Verify HoardFS variants for every migrated image, as a one-shot outside the GUI.
///
/// Read-only: opens the same SQLite database and HoardFS repository the desktop
/// app uses (under [`default_app_data_dir`], or `data_dir` when given) and checks
/// that each image with a `blob_id` has at least a thumbnail variant. Backs the
/// `verify_variants` binary.
pub fn run_standalone_verification(
    data_dir: Option<std::path::PathBuf>,
    on_progress: impl FnMut(u32, u32, &str),
) -> Result<VariantVerificationReport, String> {
    let data_dir = data_dir.unwrap_or_else(default_app_data_dir);

    let db_path = data_dir.join("astra.db");
    if !db_path.exists() {
        return Err(format!("Astra database not found at {}", db_path.display()));
    }
    let db_pool = db::init_database(&db_path).map_err(|e| format!("DB init: {}", e))?;

    let hoardfs_dir = data_dir.join("hoardfs");
    if !hoardfs_dir.exists() {
        return Err(format!(
            "HoardFS repository not found at {} — run the migration first",
            hoardfs_dir.display()
        ));
    }

    // Verification never creates the repo, so open-only (no init fallback).
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}", e))?;
    let hfs = rt
        .block_on(hoardfs_volume::HoardFs::open(&hoardfs_dir))
        .map_err(|e| format!("HoardFS open: {}", e))?;
    let hoardfs = std::sync::Arc::new(std::sync::Mutex::new(hfs));

    commands::hoardfs::verify_variants_core(&db_pool, &hoardfs, "local-user", on_progress)
}

/// Re-link relocated image sources, as a one-shot outside the GUI.
///
/// Opens the same SQLite database and HoardFS repository the desktop app uses.
/// When `options.search_roots` is empty, the user's persisted scan roots (the
/// Settings-curated list) are used as the auto-search scope. HoardFS is
/// optional — with no repository present, relinking still rewrites DB paths
/// but skips external-ref updates and hash verification.
pub fn run_standalone_relink(
    data_dir: Option<std::path::PathBuf>,
    mut options: relink::RelinkOptions,
    on_progress: impl FnMut(u32, u32, &str),
) -> Result<relink::RelinkReport, String> {
    let data_dir = data_dir.unwrap_or_else(default_app_data_dir);

    let db_path = data_dir.join("astra.db");
    if !db_path.exists() {
        return Err(format!("Astra database not found at {}", db_path.display()));
    }
    let db_pool = db::init_database(&db_path).map_err(|e| format!("DB init: {}", e))?;

    if options.search_roots.is_empty() {
        let mut conn = db_pool.get().map_err(|e| e.to_string())?;
        options.search_roots = db::repository::get_scan_roots(&mut conn, "local-user")
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}", e))?;
    let handle = rt.handle().clone();

    let hoardfs_dir = data_dir.join("hoardfs");
    let hoardfs = if hoardfs_dir.exists() {
        let hfs = handle
            .block_on(hoardfs_volume::HoardFs::open(&hoardfs_dir))
            .map_err(|e| format!("HoardFS open: {}", e))?;
        Some(std::sync::Arc::new(std::sync::Mutex::new(hfs)))
    } else {
        None
    };

    relink::relink_library_core(
        &db_pool,
        hoardfs.as_ref(),
        "local-user",
        &options,
        on_progress,
    )
}

/// Get application info
#[tauri::command]
fn get_app_info() -> AppInfo {
    AppInfo {
        name: "Astra".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        description: "Astronomy Observation Log".to_string(),
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub description: String,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Initialize logging
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_geolocation::init())
        .setup(|app| {
            // Initialize database
            let db_path = db::get_database_path(app.handle());
            let db_pool = db::init_database(&db_path)
                .expect("Failed to initialize database");

            // Auto-backup on startup (keep last 5, one per launch)
            {
                let handle = app.handle().clone();
                let backup_dir = handle
                    .path()
                    .app_data_dir()
                    .map(|d| d.join("backups"));

                if let Ok(backup_dir) = backup_dir {
                    if std::fs::create_dir_all(&backup_dir).is_ok() && db_path.exists() {
                        let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                        let dest = backup_dir.join(format!("astra_auto_{}.db", ts));
                        if let Err(e) = std::fs::copy(&db_path, &dest) {
                            log::warn!("Auto-backup failed: {}", e);
                        } else {
                            log::info!("Auto-backup created: {}", dest.display());
                            // Prune: keep only the 5 most recent auto-backups
                            if let Ok(entries) = std::fs::read_dir(&backup_dir) {
                                let mut auto_backups: Vec<std::path::PathBuf> = entries
                                    .flatten()
                                    .map(|e| e.path())
                                    .filter(|p| {
                                        p.file_name()
                                            .and_then(|n| n.to_str())
                                            .map(|n| n.starts_with("astra_auto_") && n.ends_with(".db"))
                                            .unwrap_or(false)
                                    })
                                    .collect();
                                auto_backups.sort();
                                auto_backups.reverse();
                                for old in auto_backups.into_iter().skip(5) {
                                    let _ = std::fs::remove_file(&old);
                                }
                            }
                        }
                    }
                }
            }

            // Initialize HoardFS content-addressed storage
            let hoardfs = {
                let hoardfs_dir = app.path()
                    .app_data_dir()
                    .map(|d| d.join("hoardfs"))
                    .unwrap_or_else(|_| std::path::PathBuf::from("/tmp/astra-hoardfs"));

                match tauri::async_runtime::block_on(async {
                    match hoardfs_volume::HoardFs::open(&hoardfs_dir).await {
                        Ok(hfs) => Ok(hfs),
                        Err(_) => {
                            log::info!("Initializing new HoardFS repository at {}", hoardfs_dir.display());
                            hoardfs_volume::HoardFs::init(&hoardfs_dir).await
                        }
                    }
                }) {
                    Ok(mut hfs) => {
                        // Configure variant pipeline for auto thumbnail/preview generation
                        hfs.set_variant_pipeline(
                            hoardfs_variant::VariantPipeline::new()
                                .with_image_generator()
                                .register(Box::new(fits_variant::FitsVariantGenerator::new()))
                        );
                        log::info!("HoardFS initialized at {}", hoardfs_dir.display());
                        Some(std::sync::Arc::new(std::sync::Mutex::new(hfs)))
                    }
                    Err(e) => {
                        log::error!("Failed to initialize HoardFS: {}. Image storage features will be limited.", e);
                        None
                    }
                }
            };

            // Create app state
            let app_state = AppState::new(db_pool, hoardfs);
            app.manage(app_state);

            // FUSE mount state (only with `fuse` feature)
            #[cfg(feature = "fuse")]
            app.manage(commands::hoardfs::FuseMountState::new());

            // Initialize Python with path to astra_astro module
            // In development, the module is in ../python relative to src-tauri
            // In production, it should be bundled with the app
            let python_path = if cfg!(debug_assertions) {
                // Development mode: use the python directory relative to the project
                Some(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../python"))
            } else {
                // Production mode: use the bundled resources
                app.path()
                    .resource_dir()
                    .ok()
                    .map(|p| p.join("python"))
            };

            if let Err(e) = python::init_python(python_path) {
                log::warn!("Failed to initialize Python: {}", e);
                // Don't fail - Python features will be unavailable
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            // Todo commands
            commands::get_todos,
            commands::get_todo,
            commands::create_todo,
            commands::update_todo,
            commands::delete_todo,
            commands::sync_todos,
            // Collection commands
            commands::get_collections,
            commands::get_collection,
            commands::create_collection,
            commands::update_collection,
            commands::delete_collection,
            // Image commands
            commands::get_images,
            commands::get_collection_images,
            commands::get_image,
            commands::create_image,
            commands::update_image,
            commands::delete_image,
            // Image-Collection relationship commands
            commands::add_image_to_collection,
            commands::remove_image_from_collection,
            commands::get_image_collections,
            commands::get_collection_image_count,
            // Image data serving commands
            commands::get_image_data,
            commands::get_image_thumbnail,
            // FITS URL population commands
            commands::populate_fits_urls,
            commands::ensure_fits_url,
            // Schedule commands
            commands::get_schedules,
            commands::get_active_schedule,
            commands::get_active_schedules,
            commands::get_schedule,
            commands::create_schedule,
            commands::update_schedule,
            commands::delete_schedule,
            commands::add_schedule_item,
            commands::remove_schedule_item,
            // Astronomy commands
            commands::lookup_astronomy_object,
            commands::calculate_object_altitude,
            commands::calculate_altitude_data,
            commands::get_sun_times,
            // Backup commands
            commands::create_backup,
            commands::list_backups,
            commands::restore_backup,
            commands::delete_backup,
            commands::export_database,
            commands::import_database,
            commands::get_image_path_prefixes,
            commands::remap_image_paths,
            // Bulk scan commands
            commands::bulk_scan_directory,
            commands::preview_bulk_scan,
            commands::cancel_scan,
            // Raw file collection commands
            commands::collect_raw_files,
            commands::cancel_collect,
            // Plate solving commands
            commands::plate_solve_image,
            commands::query_sky_region,
            commands::detect_plate_solvers,
            commands::test_plate_solver,
            commands::get_solve_hints,
            // Skymap commands
            commands::generate_skymap,
            commands::generate_wide_skymap,
            // Image processing commands
            commands::process_fits_image,
            commands::classify_target_type,
            commands::get_processing_defaults,
            commands::regenerate_preview,
            commands::bulk_regenerate_previews,
            commands::get_stretch_data,
            commands::get_unique_tags,
            commands::get_unique_cameras,
            commands::check_source_health,
            commands::migrate_previews_to_local,
            commands::scan_unimported_files,
            commands::cancel_unimported_scan,
            commands::get_image_stats,
            commands::get_scan_roots,
            commands::add_scan_root,
            commands::remove_scan_root,
            commands::set_scan_roots,
            commands::derive_scan_roots,
            commands::verify_library_sources,
            commands::cancel_library_verification,
            commands::download_tetra3_db,
            // Target browser commands
            commands::get_targets,
            commands::search_images_by_target,
            commands::get_images_by_target,
            // Share commands (daemon push)
            commands::configure_gallery_daemon,
            commands::get_gallery_daemon_config,
            commands::test_gallery_daemon,
            commands::clear_gallery_daemon_config,
            commands::publish_collection,
            commands::sync_collection,
            commands::unpublish_collection,
            commands::get_publish_status,
            // HoardFS storage
            commands::import_images_hoardfs,
            commands::migrate_images_to_hoardfs,
            commands::get_image_thumbnail_hoardfs,
            commands::get_image_preview_hoardfs,
            commands::get_image_variants_hoardfs,
            // FUSE mount (only available with `fuse` feature)
            #[cfg(feature = "fuse")]
            commands::start_fuse_mount,
            #[cfg(feature = "fuse")]
            commands::stop_fuse_mount,
            // Auto-import commands
            commands::start_auto_import,
            commands::stop_auto_import,
            commands::get_auto_import_status,
            commands::scan_auto_import_now,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

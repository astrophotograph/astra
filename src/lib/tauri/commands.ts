/**
 * Typed Tauri command wrappers
 *
 * This module provides type-safe wrappers around Tauri's invoke function
 * for all backend commands.
 *
 * `invoke` comes from `./transport`: real Tauri IPC on desktop, same-origin
 * fetch against the daemon API in the browser. Commands with no web
 * equivalent throw `DesktopOnlyError` there — see transport.ts for the
 * command→route table.
 */

import { invoke } from "./transport";

export { DesktopOnlyError, HttpError, isServerBusy, isTauri, listen } from "./transport";

// =============================================================================
// Types
// =============================================================================

export interface AppInfo {
  name: string;
  version: string;
  description: string;
}

export interface AstronomyTodo {
  id: string;
  user_id: string;
  name: string;
  ra: string;
  dec: string;
  magnitude: string;
  size: string;
  object_type: string | null;
  added_at: string;
  completed: boolean;
  completed_at: string | null;
  goal_time: string | null;
  notes: string | null;
  flagged: boolean;
  last_updated: string | null;
  created_at: string;
  updated_at: string;
  tags: string | null;  // JSON array of tag strings
}

export interface CreateTodoInput {
  name: string;
  ra: string;
  dec: string;
  magnitude: string;
  size: string;
  object_type?: string;
  goal_time?: string;
  notes?: string;
  tags?: string[];
}

export interface UpdateTodoInput {
  id: string;
  name?: string;
  ra?: string;
  dec?: string;
  magnitude?: string;
  size?: string;
  object_type?: string;
  completed?: boolean;
  completed_at?: string;
  goal_time?: string;
  notes?: string;
  flagged?: boolean;
  tags?: string[];
}

export interface Collection {
  id: string;
  user_id: string;
  name: string;
  description: string | null;
  visibility: string;
  template: string | null;
  favorite: boolean;
  tags: string | null;
  metadata: string | null;
  is_synced: boolean;
  created_at: string;
  updated_at: string;
  archived: boolean;
}

export interface CreateCollectionInput {
  name: string;
  description?: string;
  visibility?: string;
  template?: string;
  tags?: string;
}

export interface UpdateCollectionInput {
  id: string;
  name?: string;
  description?: string;
  visibility?: string;
  template?: string;
  favorite?: boolean;
  tags?: string;
  metadata?: string;
  archived?: boolean;
}

/** One stack of a composite image, as the daemon lists it. */
export interface ImageComponentRef {
  image_id: string;
  /** Channel it feeds: H, O, S, R, G, B, … */
  channel: string;
  source_plane: string;
  position: number;
}

export interface Image {
  id: string;
  user_id: string;
  collection_id: string | null;
  filename: string;
  url: string | null;
  summary: string | null;
  description: string | null;
  content_type: string | null;
  favorite: boolean;
  tags: string | null;
  visibility: string | null;
  location: string | null;
  annotations: string | null;
  metadata: string | null;
  created_at: string;
  updated_at: string;
  thumbnail: string | null;
  fits_url: string | null;
  /** Server-truth flag from the daemon API: plate solving available for
   *  this image (FITS asset + a solver database on the server). Absent on
   *  desktop. */
  solvable?: boolean;
  /** Server-truth flag from the daemon API: a processable FITS asset
   *  exists server-side. Absent on desktop (use local fits_url checks). */
  processable?: boolean;
  /** Server-truth flag from the daemon API: the refined pass is on for
   *  this image's owner and takes this image (`@/lib/refine`). Absent on
   *  desktop. */
  refinable?: boolean;
  /** Where the image's refined pass is, while one is running: the step in
   *  hand of `steps`, how far it is when the service says, and whether it
   *  waits for the service to finish someone else's job. Absent otherwise. */
  refine_progress?: {
    step: string;
    percent?: number | null;
    waiting?: boolean;
    steps: string[];
  } | null;
  /** Server-truth flag from the daemon API: versions of this image's
   *  picture are kept (`@/lib/versions`). Absent on desktop. */
  versioned?: boolean;
  /** The version the image shows, where versions are kept. */
  default_version_id?: string | null;
  /** The owner chose the default by hand: an automatic pass leaves it. */
  default_pinned?: boolean;
  /** Owner's "keep out of my library listing" flag. Listing only: the
   *  image stays in its collections and publishes normally. */
  hidden: boolean;
  /** The owner's crop: JSON text `{"x","y","w","h"}` in pixels of the
   *  image's frame, origin top left; null or absent for the whole frame.
   *  Set and cleared by `POST /api/images/{id}/crop` (daemon only). */
  crop_rect?: string | null;
  /** Composites this image is a stack of (daemon API; see
   *  `@/lib/composites`). Absent on desktop. */
  component_of?: string[];
  /** For a composite: its stacks, in display order. Absent on desktop. */
  components?: ImageComponentRef[];
}

export interface CreateImageInput {
  collection_id?: string;
  filename: string;
  url?: string;
  summary?: string;
  description?: string;
  content_type?: string;
  tags?: string;
  visibility?: string;
  location?: string;
  annotations?: string;
  metadata?: string;
}

export interface UpdateImageInput {
  id: string;
  collection_id?: string;
  filename?: string;
  url?: string;
  summary?: string;
  description?: string;
  content_type?: string;
  favorite?: boolean;
  tags?: string;
  visibility?: string;
  location?: string;
  annotations?: string;
  metadata?: string;
  hidden?: boolean;
}

export interface PopulateFitsUrlsResult {
  totalChecked: number;
  updated: number;
  alreadySet: number;
  noFitsFound: number;
}

export interface ScheduleItem {
  id: string;
  todo_id: string;
  object_name: string;
  start_time: string;
  end_time: string;
  priority: number;
  notes: string | null;
  completed: boolean;
}

export interface ObservationSchedule {
  id: string;
  user_id: string;
  name: string;
  description: string | null;
  scheduled_date: string | null;
  location: string | null;
  items: string; // JSON string of ScheduleItem[]
  is_active: boolean;
  is_synced: boolean;
  created_at: string;
  updated_at: string;
  equipment_id: string | null;
}

export interface CreateScheduleInput {
  name: string;
  description?: string;
  scheduled_date?: string;
  location?: string;
  is_active?: boolean;
  equipment_id?: string;
}

export interface UpdateScheduleInput {
  id: string;
  name?: string;
  description?: string;
  scheduled_date?: string;
  location?: string;
  items?: ScheduleItem[];
  is_active?: boolean;
  equipment_id?: string;
}

// =============================================================================
// App Commands
// =============================================================================

export const appApi = {
  getInfo: () => invoke<AppInfo>("get_app_info"),
};

// =============================================================================
// Todo Commands
// =============================================================================

export const todoApi = {
  getAll: () => invoke<AstronomyTodo[]>("get_todos"),

  getById: (id: string) => invoke<AstronomyTodo | null>("get_todo", { id }),

  create: (input: CreateTodoInput) =>
    invoke<AstronomyTodo>("create_todo", { input }),

  update: (input: UpdateTodoInput) =>
    invoke<AstronomyTodo>("update_todo", { input }),

  delete: (id: string) => invoke<boolean>("delete_todo", { id }),

  sync: () => invoke<AstronomyTodo[]>("sync_todos"),
};

// =============================================================================
// Collection Commands
// =============================================================================

export const collectionApi = {
  getAll: () => invoke<Collection[]>("get_collections"),

  getById: (id: string) =>
    invoke<Collection | null>("get_collection", { id }),

  create: (input: CreateCollectionInput) =>
    invoke<Collection>("create_collection", { input }),

  update: (input: UpdateCollectionInput) =>
    invoke<Collection>("update_collection", { input }),

  delete: (id: string) => invoke<boolean>("delete_collection", { id }),
};

// =============================================================================
// Image Commands
// =============================================================================

/** `PUT /api/images/{id}/rendition` response. */
export interface AttachRenditionResult {
  /** "stored" | "skipped" (same bytes were already attached) */
  status: string;
  preview?: { width: number; height: number };
  image: Image;
}

export const imageApi = {
  getAll: () => invoke<Image[]>("get_images"),

  getByCollection: (collectionId: string) =>
    invoke<Image[]>("get_collection_images", { collectionId }),

  getById: (id: string) => invoke<Image | null>("get_image", { id }),

  create: (input: CreateImageInput) =>
    invoke<Image>("create_image", { input }),

  update: (input: UpdateImageInput) =>
    invoke<Image>("update_image", { input }),

  delete: (id: string) => invoke<boolean>("delete_image", { id }),

  // Many-to-many relationship methods
  addToCollection: (imageId: string, collectionId: string) =>
    invoke<boolean>("add_image_to_collection", { imageId, collectionId }),

  removeFromCollection: (imageId: string, collectionId: string) =>
    invoke<boolean>("remove_image_from_collection", { imageId, collectionId }),

  getCollections: (imageId: string) =>
    invoke<Collection[]>("get_image_collections", { imageId }),

  // Image data methods
  getData: (id: string) =>
    invoke<string>("get_image_data", { id }),

  getThumbnail: (id: string) =>
    invoke<string>("get_image_thumbnail", { id }),

  // FITS URL population methods
  populateFitsUrls: () =>
    invoke<PopulateFitsUrlsResult>("populate_fits_urls"),

  ensureFitsUrl: (id: string) =>
    invoke<string | null>("ensure_fits_url", { id }),

  regeneratePreview: (
    id: string,
    bgPercent?: number,
    sigma?: number,
    greenRemoval?: number,
    saturation?: number,
    /** Web: replace an externally attached rendition (otherwise 409). */
    force?: boolean,
    /** The live stretch's view, when it has curves or a stretch per
     *  channel (stretchinator's document). The run is then the usual steps
     *  before the stretch followed by this view. */
    view?: unknown,
    /** The live stretch's gradient switch; absent means on. Must be what
     *  `getStretchData` was asked for, or Apply differs from the preview. */
    backgroundRemoval?: boolean,
    /** The live stretch's contrast slider; absent or at most 1 means off. */
    contrast?: number,
    /** Web only: the whole run as a recipe. When given it is what the
     *  daemon runs, and the numbers above are not sent. */
    recipe?: unknown,
    /** Web only: the version of the picture this run was tweaked from
     *  (`@/lib/versions`); the default version when not given. */
    parent?: string,
    /** Web only: run over the linear data `parent`'s refined pass kept,
     *  ending with this noise reduction ("suite", "astra" or "none"). The
     *  run is then queued like a refined pass (`queued` in the answer). */
    denoise?: string,
  ) =>
    invoke<{ previewPath: string; thumbnail: string; queued?: boolean }>("regenerate_preview", {
      denoise,
      parent,
      id,
      bgPercent,
      sigma,
      greenRemoval,
      saturation,
      force,
      view,
      backgroundRemoval,
      contrast,
      recipe,
    }),

  /**
   * Web only: attach an image processed outside Astra (JPEG/PNG/TIFF/WebP)
   * as this image's rendition. It becomes the served preview/thumbnail;
   * the original FITS is untouched.
   */
  attachRendition: (id: string, file: File, tool?: string) =>
    invoke<AttachRenditionResult>("attach_rendition", { id, file, tool }),

  /**
   * Web only: make the attached rendition the served preview again after
   * an in-app process replaced it. 404 when nothing was ever attached.
   */
  revertRendition: (id: string) =>
    invoke<AttachRenditionResult>("revert_rendition", { id }),

  /** Binary payload for the WebGL live-stretch preview. Desktop reads the
   *  local FITS; web fetches the daemon's `/stretch-data` endpoint. `prep`
   *  (web, a composite only) prepares the channels that way for this
   *  payload instead of as stored; nothing is saved. */
  getStretchData: (
    id: string,
    maxDim?: number,
    gradient?: boolean,
    prep?: unknown,
    /** Web: with colour calibration after the gradient step (the live
     *  stretch's calibration switch). Another payload, like `gradient`. */
    calibrate?: boolean,
    /** Web: a refined version of the image. The payload is then built
     *  from the linear data its pass kept, not from the original. */
    base?: string,
  ) =>
    invoke<ArrayBuffer>("get_stretch_data", {
      id,
      maxDim,
      gradient,
      prep,
      calibrate,
      base,
    }),

  /** Web: draw a composite again with this look (a stretchinator view, or
   *  a palette name) and replace its preview. `prep` sets what each
   *  channel is prepared with; left out, that stays. Answers the image. */
  renderComposite: (
    id: string,
    look: { view?: unknown; palette?: string; prep?: unknown },
  ) => invoke<Image>("render_composite", { id, ...look }),

  /** Web: set the owner's crop of an image (a rectangle in pixels of its
   *  frame, origin top left) or remove it (null). The daemon draws the
   *  picture again and answers the image. */
  setCrop: (id: string, rect: { x: number; y: number; w: number; h: number } | null) =>
    invoke<Image>("set_image_crop", { id, rect }),

  /** Web: run the refined pass over an image now (`@/lib/refine`), with
   *  the gradient removal named or the daemon's default, and with
   *  highlight protection in its stretch when asked. The daemon answers
   *  at once with the image, its pass queued; the picture follows a
   *  minute or so later. */
  refine: (
    id: string,
    gradient?: "full" | "plane" | "off",
    protectHighlights?: boolean,
  ) => invoke<Image>("refine_image", { id, gradient, protectHighlights }),

  /** Web: choose which picture an image shows, the one an upload gets
   *  ("fast") or the refined one. The daemon answers the image. */
  setLook: (id: string, look: "fast" | "refined") =>
    invoke<Image>("set_image_look", { id, look }),

  /** Web: the versions of an image's picture, newest first
   *  (`@/lib/versions`; read with `parseVersionList`). */
  versions: (id: string) => invoke<unknown>("list_image_versions", { id }),

  /** Web: make a version the image's picture. Answers the image. */
  setDefaultVersion: (id: string, versionId: string) =>
    invoke<Image>("set_default_version", { id, versionId }),

  /** Web: name or describe a version; a key left out is not changed, an
   *  empty string clears. Answers the version. */
  renameVersion: (
    id: string,
    versionId: string,
    change: { name?: string; description?: string },
  ) => invoke<unknown>("rename_image_version", { id, versionId, ...change }),

  /** Web: take a version off the list (not the default). */
  deleteVersion: (id: string, versionId: string) =>
    invoke<void>("delete_image_version", { id, versionId }),

  bulkRegeneratePreviews: (imageIds: string[], bgPercent?: number, sigma?: number) =>
    invoke<{ total: number; succeeded: number; failed: number }>("bulk_regenerate_previews", { imageIds, bgPercent, sigma }),

  getUniqueTags: () => invoke<string[]>("get_unique_tags"),

  getUniqueCameras: () => invoke<string[]>("get_unique_cameras"),

  checkSourceHealth: () => invoke<[string, boolean, number][]>("check_source_health"),

  /** Full per-image verification: source reachable, size undrifted, HoardFS
   *  variants intact. Long-running; progress via `library-verification-progress`. */
  verifyLibrarySources: () =>
    invoke<VerificationReport>("verify_library_sources"),

  cancelLibraryVerification: () =>
    invoke<void>("cancel_library_verification"),

  /** Fetching a HoardFS variant lazily regenerates it when missing — used as
   *  the "regenerate" action for variant-cache gaps. */
  getThumbnailHoardfs: (imageId: string) =>
    invoke<number[]>("get_image_thumbnail_hoardfs", { imageId }),

  getPreviewHoardfs: (imageId: string) =>
    invoke<number[]>("get_image_preview_hoardfs", { imageId }),

  scanUnimportedFiles: (scanPaths?: string[], stacksOnly?: boolean) =>
    invoke<{
      directoriesScanned: number;
      totalFiles: number;
      totalBytes: number;
      groups: Array<{
        path: string;
        fileCount: number;
        totalBytes: number;
        samples: string[];
        extensions: string[];
      }>;
      cancelled: boolean;
    }>("scan_unimported_files", { scanPaths, stacksOnly }),

  cancelUnimportedScan: () => invoke<void>("cancel_unimported_scan"),

  /** User-curated roots the unimported scan walks. All mutators return the
   *  updated list. */
  getScanRoots: () => invoke<string[]>("get_scan_roots"),

  addScanRoot: (path: string) => invoke<string[]>("add_scan_root", { path }),

  removeScanRoot: (path: string) =>
    invoke<string[]>("remove_scan_root", { path }),

  setScanRoots: (roots: string[]) =>
    invoke<string[]>("set_scan_roots", { roots }),

  /** Legacy 3-parents-up derivation over the current library — bootstrap
   *  candidates for the curated list; persists nothing. */
  deriveScanRoots: () =>
    invoke<Array<{ path: string; contributingImages: number }>>(
      "derive_scan_roots",
    ),

  getImageStats: () =>
    invoke<{ totalImages: number; stackedImages: number }>("get_image_stats"),

  migratePreviewsToLocal: () => invoke<[number, number]>("migrate_previews_to_local"),

  downloadTetra3Db: (filename: string) =>
    invoke<{ path: string; bytes: number }>("download_tetra3_db", { filename }),
};

export const collectionImageApi = {
  /**
   * Get count of images in a collection
   */
  getCount: (collectionId: string) =>
    invoke<number>("get_collection_image_count", { collectionId }),
};

// =============================================================================
// Schedule Commands
// =============================================================================

export const scheduleApi = {
  getAll: () => invoke<ObservationSchedule[]>("get_schedules"),

  getActive: () => invoke<ObservationSchedule | null>("get_active_schedule"),

  getActiveSchedules: () => invoke<ObservationSchedule[]>("get_active_schedules"),

  getById: (id: string) =>
    invoke<ObservationSchedule | null>("get_schedule", { id }),

  create: (input: CreateScheduleInput) =>
    invoke<ObservationSchedule>("create_schedule", { input }),

  update: (input: UpdateScheduleInput) =>
    invoke<ObservationSchedule>("update_schedule", { input }),

  delete: (id: string) => invoke<boolean>("delete_schedule", { id }),

  addItem: (scheduleId: string, item: ScheduleItem) =>
    invoke<ObservationSchedule>("add_schedule_item", { scheduleId, item }),

  removeItem: (scheduleId: string, itemId: string) =>
    invoke<ObservationSchedule>("remove_schedule_item", { scheduleId, itemId }),
};

// =============================================================================
// Utility Functions
// =============================================================================

/**
 * Parse schedule items from JSON string
 */
export function parseScheduleItems(schedule: ObservationSchedule): ScheduleItem[] {
  try {
    return JSON.parse(schedule.items);
  } catch {
    return [];
  }
}

/**
 * Parse tags from comma-separated string
 */
export function parseTags(tags: string | null): string[] {
  if (!tags) return [];
  return tags.split(",").map((t) => t.trim()).filter(Boolean);
}

/**
 * Convert tags array to comma-separated string
 */
export function stringifyTags(tags: string[]): string {
  return tags.join(", ");
}

// =============================================================================
// Astronomy Types
// =============================================================================

export interface SimbadObject {
  name: string;
  objectType: string;
  ra: string;
  dec: string;
  raDeg?: number;
  decDeg?: number;
  magnitude?: string;
  size?: string;
  commonName?: string;
  distance?: {
    parsecs: number;
    lightYears: number;
  };
  spectralType?: string;
  alternativeNames?: string[];
  catalogs?: Record<string, string>;
}

export interface ObserverLocation {
  latitude: number;
  longitude: number;
  elevation?: number;
  name?: string;
}

export interface AltitudePoint {
  time: string;
  altitude: number;
  azimuth: number;
  compassDirection: string;
}

export interface SunTimes {
  sunrise: string | null;
  sunset: string | null;
  civilTwilightStart: string | null;
  civilTwilightEnd: string | null;
  nauticalTwilightStart: string | null;
  nauticalTwilightEnd: string | null;
  astronomicalTwilightStart: string | null;
  astronomicalTwilightEnd: string | null;
}

// =============================================================================
// Astronomy Commands
// =============================================================================

// =============================================================================
// Backup Types
// =============================================================================

export interface FlaggedImage {
  imageId: string;
  filename: string;
  path: string | null;
  detail: string;
}

export interface VerificationReport {
  total: number;
  okCount: number;
  unreachable: FlaggedImage[];
  drifted: FlaggedImage[];
  variantsMissing: FlaggedImage[];
  cancelled: boolean;
}

export interface BackupInfo {
  filename: string;
  path: string;
  size_bytes: number;
  created_at: string;
}

export interface BackupResult {
  success: boolean;
  message: string;
  backup_info: BackupInfo | null;
}

export interface RestoreResult {
  success: boolean;
  message: string;
}

export interface PathPrefix {
  prefix: string;
  count: number;
}

export interface RemapResult {
  success: boolean;
  urls_updated: number;
  fits_urls_updated: number;
  message: string;
}

// =============================================================================
// Backup Commands
// =============================================================================

export const backupApi = {
  /**
   * Create a backup of the database
   */
  create: () => invoke<BackupResult>("create_backup"),

  /**
   * List all available backups
   */
  list: () => invoke<BackupInfo[]>("list_backups"),

  /**
   * Restore database from a backup
   */
  restore: (backupPath: string) =>
    invoke<RestoreResult>("restore_backup", { backupPath }),

  /**
   * Delete a backup file
   */
  delete: (backupPath: string) =>
    invoke<RestoreResult>("delete_backup", { backupPath }),

  /**
   * Export database to a custom location
   */
  export: (exportPath: string) =>
    invoke<BackupResult>("export_database", { exportPath }),

  /**
   * Import database from a custom location
   */
  import: (importPath: string) =>
    invoke<RestoreResult>("import_database", { importPath }),

  /**
   * Get common path prefixes from image URLs (for path remapping after import)
   */
  getPathPrefixes: () =>
    invoke<PathPrefix[]>("get_image_path_prefixes"),

  /**
   * Remap image file paths (replace old prefix with new prefix)
   */
  remapPaths: (oldPrefix: string, newPrefix: string) =>
    invoke<RemapResult>("remap_image_paths", { oldPrefix, newPrefix }),
};

export const astronomyApi = {
  /**
   * Look up an astronomical object in SIMBAD
   */
  lookupObject: (name: string) =>
    invoke<SimbadObject | null>("lookup_astronomy_object", { name }),

  /**
   * Calculate current altitude and azimuth for an object
   */
  calculateAltitude: (raDeg: number, decDeg: number, location: ObserverLocation) =>
    invoke<AltitudePoint>("calculate_object_altitude", { raDeg, decDeg, location }),

  /**
   * Calculate altitude data over a time range for plotting
   */
  calculateAltitudeData: (
    raDeg: number,
    decDeg: number,
    location: ObserverLocation,
    durationHours?: number,
    intervalMinutes?: number
  ) =>
    invoke<AltitudePoint[]>("calculate_altitude_data", {
      raDeg,
      decDeg,
      location,
      durationHours,
      intervalMinutes,
    }),

  /**
   * Get sunrise, sunset, and twilight times for a location
   */
  getSunTimes: (location: ObserverLocation) =>
    invoke<SunTimes>("get_sun_times", { location }),
};

// =============================================================================
// Bulk Scan Types
// =============================================================================

export interface BulkScanInput {
  directory: string;
  tags?: string;
  stacked_only: boolean;
  max_files?: number;
  add_to_collection?: string;
}

export interface BulkScanResult {
  images_imported: number;
  collections_created: number;
  images_skipped: number;
  errors: string[];
}

export interface BulkScanPreview {
  total_images: number;
  stacked_images: number;
  raw_subframes: number;
  with_fits: number;
  with_jpeg: number;
  sample_files: PreviewFile[];
}

export interface PreviewFile {
  name: string;
  directory: string;
  has_fits: boolean;
  has_jpeg: boolean;
  is_stacked: boolean;
}

// =============================================================================
// Bulk Scan Commands
// =============================================================================

export const scanApi = {
  /**
   * Preview what would be imported from a directory scan
   */
  preview: (input: BulkScanInput) =>
    invoke<BulkScanPreview>("preview_bulk_scan", { input }),

  /**
   * Bulk scan a directory and import images
   */
  scan: (input: BulkScanInput) =>
    invoke<BulkScanResult>("bulk_scan_directory", { input }),

  /**
   * Cancel an ongoing scan operation
   */
  cancel: () => invoke<void>("cancel_scan"),
};

// =============================================================================
// Raw File Collection Types
// =============================================================================

export interface CollectRawFilesInput {
  /** List of stacked image file paths */
  stacked_paths: string[];
  /** Target directory to copy files to */
  target_directory: string;
}

export interface CollectRawFilesResult {
  /** Number of files copied */
  files_copied: number;
  /** Number of files skipped (already exist or errors) */
  files_skipped: number;
  /** Total bytes copied */
  bytes_copied: number;
  /** Any errors encountered */
  errors: string[];
}

// =============================================================================
// Raw File Collection Commands
// =============================================================================

export const collectApi = {
  /**
   * Collect raw subframe files for targets
   */
  collect: (input: CollectRawFilesInput) =>
    invoke<CollectRawFilesResult>("collect_raw_files", { input }),

  /**
   * Cancel an ongoing collect operation
   */
  cancel: () => invoke<void>("cancel_collect"),
};

// =============================================================================
// Plate Solving Types
// =============================================================================

export interface PlateSolveInput {
  /** Image ID to plate solve */
  id: string;
  /** Solver type: "nova", "local", or "astap" */
  solver: string;
  /** API key for nova.astrometry.net (required for nova solver) */
  apiKey?: string;
  /** Custom API URL for local astrometry.net instance (optional) */
  apiUrl?: string;
  /** Lower bound of expected image scale (arcsec/pixel) */
  scaleLower?: number;
  /** Upper bound of expected image scale (arcsec/pixel) */
  scaleUpper?: number;
  /** Timeout in seconds */
  timeout?: number;
  /** Whether to query catalogs for objects after solving */
  queryCatalogs?: boolean;
  /** Catalogs to query (if not specified, queries all) */
  catalogs?: string[];
  /** Magnitude limit for bright stars */
  starMagLimit?: number;
  /** Hint RA in degrees (to speed up solving) */
  hintRa?: number;
  /** Hint Dec in degrees (to speed up solving) */
  hintDec?: number;
  /** Hint search radius in degrees (default: 10) */
  hintRadius?: number;
  /** Path to tetra3 database file (.bin, postcard format) — required for "tetra3" solver.
   *  Older .rkyv databases from tetra3 ≤0.5.x will not load. */
  tetra3DbPath?: string;
  /** FOV estimate in degrees for tetra3 solver */
  fovEstimate?: number;
  /** Ordered fallback chain; when present it replaces the single-solver
   *  fields — each entry is tried in turn until one succeeds. */
  solverChain?: SolverChainEntry[];
}

/** One self-describing entry in the solver fallback chain. */
export interface SolverChainEntry {
  solver: string;
  apiKey?: string;
  apiUrl?: string;
  tetra3DbPath?: string;
  /** Solver binary path (astap / solve-field), overriding PATH discovery */
  binaryPath?: string;
  /** Per-solver timeout in seconds */
  timeout?: number;
}

export interface PlateSolveResult {
  success: boolean;
  centerRa: number;
  centerDec: number;
  pixelScale: number;
  rotation: number;
  widthDeg: number;
  heightDeg: number;
  imageWidth: number;
  imageHeight: number;
  solver: string;
  solveTime: number;
  errorMessage?: string;
  /** Linear TAN WCS of the solve when the solver provides one (see
   *  `SolveWcs` in solve-annotations.ts). */
  wcs?: unknown;
}

export interface CatalogObject {
  name: string;
  catalog: string;
  objectType: string;
  ra: number;
  dec: number;
  magnitude?: number;
  size?: string;
  sizeArcmin?: number;
  commonName?: string;
  pixelX?: number;
  pixelY?: number;
  radiusPx?: number;
}

export interface PlateSolveResponse extends PlateSolveResult {
  objects: CatalogObject[];
}

// =============================================================================
// Plate Solving Commands
// =============================================================================

export interface SolverInfo {
  available: boolean;
  version: string | null;
  details: string;
}

export interface SolveHints {
  scaleArcsec?: number;
  scaleLower?: number;
  scaleUpper?: number;
  raHint?: number;
  decHint?: number;
  fovDeg?: number;
  focalLengthMm?: number;
  pixelSizeUm?: number;
  imageWidth: number;
  imageHeight: number;
}

export const plateSolveApi = {
  /**
   * Plate solve an image and optionally query catalogs for objects
   */
  solve: (input: PlateSolveInput) =>
    invoke<PlateSolveResponse>("plate_solve_image", { input }),

  /**
   * Detect which plate solvers are installed
   */
  detectSolvers: () =>
    invoke<Record<string, SolverInfo>>("detect_plate_solvers"),

  /**
   * Run one solver attempt against a real image without persisting
   * anything — the Settings "Test" button. Desktop only.
   */
  testSolver: (config: SolverChainEntry, imageId?: string) =>
    invoke<PlateSolveResult>("test_plate_solver", { config, imageId }),

  /**
   * Extract plate solving hints from a FITS file's headers
   */
  getSolveHints: (imageId: string) =>
    invoke<SolveHints>("get_solve_hints", { imageId }),

  /**
   * Query catalogs for objects in a given sky region
   */
  queryRegion: (
    centerRa: number,
    centerDec: number,
    widthDeg: number,
    heightDeg: number,
    catalogs?: string[],
    starMagLimit?: number
  ) =>
    invoke<CatalogObject[]>("query_sky_region", {
      centerRa,
      centerDec,
      widthDeg,
      heightDeg,
      catalogs,
      starMagLimit,
    }),
};

// =============================================================================
// Skymap Types
// =============================================================================

export interface SkymapInput {
  /** Center Right Ascension in degrees */
  centerRa: number;
  /** Center Declination in degrees */
  centerDec: number;
  /** Field of view width in degrees for the map */
  fovWidth?: number;
  /** Field of view height in degrees for the map */
  fovHeight?: number;
  /** Image FOV width in degrees (for rectangle overlay) */
  imageWidth?: number;
  /** Image FOV height in degrees (for rectangle overlay) */
  imageHeight?: number;
}

export interface SkymapResponse {
  success: boolean;
  /** Base64-encoded PNG image */
  image?: string;
  error?: string;
}

// =============================================================================
// Skymap Commands
// =============================================================================

export const skymapApi = {
  /**
   * Generate a skymap showing the location of an image on the sky
   */
  generate: (input: SkymapInput) =>
    invoke<SkymapResponse>("generate_skymap", { input }),

  /**
   * Generate a wide-field skymap showing position on the entire sky
   */
  generateWide: (centerRa: number, centerDec: number) =>
    invoke<SkymapResponse>("generate_wide_skymap", { centerRa, centerDec }),
};

// =============================================================================
// Image Processing Types
// =============================================================================

export interface ProcessImageInput {
  /** Image ID to process */
  id: string;
  /** Target type override (optional, defaults to "auto") */
  targetType?: string;
  /** Stretch method (optional, defaults to "statistical") */
  stretchMethod?: string;
  /** Stretch factor (optional, default based on target type) */
  stretchFactor?: number;
  /** Whether to remove background (optional, defaults to true) */
  backgroundRemoval?: boolean;
  /** Whether to reduce star brightness (optional, defaults to false) */
  starReduction?: boolean;
  /** Whether to apply color calibration (optional, defaults to true) */
  colorCalibration?: boolean;
  /** Noise reduction strength 0-1 (optional, defaults to 0) */
  noiseReduction?: number;
  /** Contrast adjustment (optional, defaults to 1.3 for Seestar-like output) */
  contrast?: number;
  /** Web only: roll the stretch off in the highlights so a bright core
   *  keeps its structure (the statistical stretch); off when not given. */
  protectHighlights?: boolean;
  /** Web only: the version of the picture this run was tweaked from
   *  (`@/lib/versions`); the default version when not given. */
  parent?: string;
}

export interface ProcessingResult {
  success: boolean;
  outputFitsPath: string;
  outputPreviewPath: string;
  targetType: string;
  processingParams: Record<string, unknown>;
  processingTime: number;
  errorMessage?: string;
}

export interface ProcessImageResponse extends ProcessingResult {}

export interface TargetInfo {
  targetType: string;
  objectName: string;
  confidence: number;
  simbadType?: string;
}

export interface ProcessingParams {
  targetType: string;
  stretchMethod: string;
  stretchFactor: number;
  backgroundRemoval: boolean;
  starReduction: boolean;
  colorCalibration: boolean;
  noiseReduction: number;
  contrast: number;
}

// Target type enum for UI
export const TARGET_TYPES = [
  { value: "auto", label: "Auto-detect" },
  { value: "emission_nebula", label: "Emission Nebula" },
  { value: "reflection_nebula", label: "Reflection Nebula" },
  { value: "planetary_nebula", label: "Planetary Nebula" },
  { value: "galaxy", label: "Galaxy" },
  { value: "globular_cluster", label: "Globular Cluster" },
  { value: "open_cluster", label: "Open Cluster" },
  { value: "star_field", label: "Star Field" },
] as const;

// Stretch method enum for UI
export const STRETCH_METHODS = [
  { value: "statistical", label: "Statistical (Recommended)" },
  { value: "arcsinh", label: "Arcsinh" },
  { value: "log", label: "Logarithmic" },
] as const;

// =============================================================================
// Image Processing Commands
// =============================================================================

export const imageProcessApi = {
  /**
   * Process a FITS image with stretch and enhancements
   */
  process: (input: ProcessImageInput, force?: boolean) =>
    invoke<ProcessImageResponse>("process_fits_image", { input, force }),

  /**
   * Classify a target from its object name
   */
  classifyTarget: (objectName: string) =>
    invoke<TargetInfo>("classify_target_type", { objectName }),

  /**
   * Get default processing parameters for a target type
   */
  getDefaults: (targetType: string) =>
    invoke<ProcessingParams>("get_processing_defaults", { targetType }),
};

// =============================================================================
// Target Browser Types
// =============================================================================

export interface TargetWithCount {
  /** Target/object name */
  name: string;
  /** Number of images of this target */
  imageCount: number;
  /** ID of the most recent image */
  latestImageId: string | null;
  /** Thumbnail of the most recent image */
  latestThumbnail: string | null;
}

// =============================================================================
// Target Browser Commands
// =============================================================================

export const targetApi = {
  /**
   * Get all unique targets with their image counts
   */
  getAll: () => invoke<TargetWithCount[]>("get_targets"),

  /**
   * Search images by target name (partial match)
   */
  searchImages: (query: string) =>
    invoke<Image[]>("search_images_by_target", { query }),

  /**
   * Get all images for a specific target (exact match)
   */
  getImages: (targetName: string) =>
    invoke<Image[]>("get_images_by_target", { targetName }),
};

// =============================================================================
// Auto-Import Types
// =============================================================================

export interface ImportSource {
  name: string;
  watchFolder: string;
  libraryPath?: string;
  copySubframes?: boolean;
  copyCalibration?: boolean;
}

export interface AutoImportConfig {
  sources: ImportSource[];
  pollIntervalSecs: number;
  enabled: boolean;
  plateSolve?: boolean;
  plateSolveSolver?: string;
  plateSolveApiKey?: string;
  plateSolveApiUrl?: string;
  stretchBgPercent?: number;
  stretchSigma?: number;
  /** @deprecated Use sources instead */
  watchFolders?: string[];
  /** @deprecated Use sources[].libraryPath instead */
  libraryPath?: string;
}

export interface AutoImportStatus {
  enabled: boolean;
  lastScanTime: string | null;
  lastImportCount: number;
  totalImported: number;
  isScanning: boolean;
  errors: string[];
}

// =============================================================================
// Auto-Import Commands
// =============================================================================

export const autoImportApi = {
  start: (config: AutoImportConfig) =>
    invoke<void>("start_auto_import", { config }),

  stop: () => invoke<void>("stop_auto_import"),

  getStatus: () => invoke<AutoImportStatus>("get_auto_import_status"),

  scanNow: (config: AutoImportConfig) =>
    invoke<AutoImportStatus>("scan_auto_import_now", { config }),
};

// =============================================================================
// Share Types
// =============================================================================

export interface GalleryDaemonStatus {
  baseUrl: string;
  hasToken: boolean;
}

export interface ConfigureGalleryDaemonInput {
  baseUrl: string;
  token: string;
}

export interface PublishResult {
  shareId: string;
  publicUrl: string;
  imagesUploaded: number;
  thumbsUploaded: number;
}

export interface PublishStatus {
  shareId: string;
  publishedAt: string;
  publicUrl: string;
  lastSyncedAt: string;
  uploadedImageIds: string[];
}

// =============================================================================
// Share Commands
// =============================================================================

export const shareApi = {
  configureDaemon: (input: ConfigureGalleryDaemonInput) =>
    invoke<void>("configure_gallery_daemon", { input }),

  getDaemonConfig: () =>
    invoke<GalleryDaemonStatus | null>("get_gallery_daemon_config"),

  /** Verifies the daemon + token; resolves to the @handle it maps to. */
  testDaemon: () =>
    invoke<string>("test_gallery_daemon"),

  clearDaemonConfig: () =>
    invoke<void>("clear_gallery_daemon_config"),

  publish: (collectionId: string) =>
    invoke<PublishResult>("publish_collection", { collectionId }),

  sync: (collectionId: string) =>
    invoke<PublishResult>("sync_collection", { collectionId }),

  unpublish: (collectionId: string) =>
    invoke<void>("unpublish_collection", { collectionId }),

  getPublishStatus: (collectionId: string) =>
    invoke<PublishStatus | null>("get_publish_status", { collectionId }),
};

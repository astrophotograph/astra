/**
 * Platform transport: Tauri invoke on desktop, same-origin fetch on web.
 *
 * The desktop app and the browser build share one frontend. Every backend
 * call in `commands.ts` goes through `invoke()` below: under Tauri it is
 * the real IPC invoke; in a plain browser it dispatches to the daemon's
 * HTTP API (cookie auth, same origin) via the per-command route table.
 *
 * The daemon serializes db models exactly as Tauri invoke does (snake_case,
 * models.ts-shaped), so handlers mostly just relocate arguments into paths
 * and bodies. Two deliberate deviations, both from the API stripping the
 * legacy embedded base64 `thumbnail`:
 *   - image-shaped responses rewrite `thumbnail` to the bytes endpoint
 *     (`/api/images/{id}/thumbnail`) so existing <img src> rendering works;
 *   - `get_image_data` / `get_image_thumbnail` resolve to variant URLs
 *     instead of data: URLs — both are valid <img src> values.
 *
 * Commands with no web equivalent (local filesystem, Python astronomy,
 * scanners, backups) are simply absent from the table and throw
 * DesktopOnlyError — default-deny, same posture as the daemon router.
 */

import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import {
  listen as tauriListen,
  type EventCallback,
  type UnlistenFn,
} from "@tauri-apps/api/event";
import type { Collection, Image, ObservationSchedule, TargetWithCount } from "./commands";
import { queryObjectsInFovClient } from "../solve-annotations";
import { galleryPublicUrl, type GalleryOwner } from "../gallery-url";

export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Thrown on web for commands that only exist in the desktop app. */
export class DesktopOnlyError extends Error {
  readonly command: string;

  constructor(command: string) {
    super(
      `"${command}" requires the Astra desktop app — it touches local files ` +
        `or Python and has no web equivalent.`,
    );
    this.name = "DesktopOnlyError";
    this.command = command;
  }
}

export class HttpError extends Error {
  readonly status: number;
  /** The response's JSON body, when it had one: routes that refuse with
   *  detail (`invalid_recipe` names the step) put it there. */
  readonly body: unknown;

  constructor(status: number, message: string, body?: unknown) {
    super(message);
    this.name = "HttpError";
    this.status = status;
    this.body = body;
  }
}

/**
 * Event listener that works on both platforms. On web this is a no-op
 * unsubscriber: progress events (scans, imports, processing) are emitted by
 * desktop-only flows, so there is never anything to hear.
 */
export function listen<T>(
  event: string,
  handler: EventCallback<T>,
): Promise<UnlistenFn> {
  if (isTauri()) return tauriListen(event, handler);
  return Promise.resolve(() => {});
}

// =============================================================================
// Fetch helpers
// =============================================================================

async function send(method: string, path: string, body?: unknown): Promise<Response> {
  const init: RequestInit = { method, credentials: "same-origin" };
  if (body !== undefined) {
    init.headers = { "Content-Type": "application/json" };
    init.body = JSON.stringify(body);
  }
  return fetch(path, init);
}

/** Whether a refusal is the server saying its processing slots are all
 *  taken by other runs (429 `reason: "server_busy"`), as against a run of
 *  the caller's own being in flight (429 `reason: "user_busy"`). */
export function isServerBusy(e: unknown): boolean {
  return (
    e instanceof HttpError &&
    e.status === 429 &&
    (e.body as { reason?: unknown } | null)?.reason === "server_busy"
  );
}

async function fail(resp: Response): Promise<never> {
  let detail = `${resp.status} ${resp.statusText}`;
  let body: unknown;
  try {
    body = await resp.json();
    const error = (body as { error?: string } | null)?.error;
    if (error) detail = `${detail}: ${error}`;
  } catch {
    // non-JSON error body; status line is enough
  }
  throw new HttpError(resp.status, detail, body);
}

async function json<T>(method: string, path: string, body?: unknown): Promise<T> {
  const resp = await send(method, path, body);
  if (!resp.ok) return fail(resp);
  return resp.json() as Promise<T>;
}

/** Like `json`, but a 404 resolves to `fallback` (the cores' not-owned == not-found). */
async function jsonOr<T, F>(method: string, path: string, fallback: F): Promise<T | F> {
  const resp = await send(method, path);
  if (resp.status === 404) return fallback;
  if (!resp.ok) return fail(resp);
  return resp.json() as Promise<T>;
}

/** DELETE mapped to the desktop bool contract: removed → true, 404 no-op → false. */
async function deleteBool(path: string): Promise<boolean> {
  const resp = await send("DELETE", path);
  if (resp.status === 404) return false;
  if (!resp.ok) return fail(resp);
  return true;
}

/** For 204-No-Content endpoints where callers only need success. */
async function okStatus(method: string, path: string): Promise<void> {
  const resp = await send(method, path);
  if (!resp.ok) return fail(resp);
}

/** For binary endpoints (the stretch payload) — the JSON helpers above
 *  would corrupt the bytes. */
async function bytes(path: string): Promise<ArrayBuffer> {
  const resp = await send("GET", path);
  if (!resp.ok) return fail(resp);
  return resp.arrayBuffer();
}

/** Split an `Update*Input` into the path id and the request body. */
function splitId(input: unknown): { id: string; body: Record<string, unknown> } {
  const { id, ...body } = input as { id: string } & Record<string, unknown>;
  return { id, body };
}

/** The API strips the legacy base64 thumbnail; point at the bytes endpoint.
 *  The URL is versioned on the row's update stamp so server-side processing
 *  (which bumps `updated_at` when it replaces the variants) busts the
 *  browser cache. */
function webThumbnail(image: Image): Image {
  const v = encodeURIComponent(image.updated_at ?? "");
  return { ...image, thumbnail: `/api/images/${image.id}/thumbnail?v=${v}` };
}

interface CollectionDetail {
  collection: Collection;
  images: Image[];
}

interface PublishedRecord {
  slug: string;
  published_at: string;
  updated_at: string;
  visibility: string;
}

type Me = GalleryOwner;

/** The link to hand out for a published gallery: on the user's own host
 *  once they have switched it on, else the `/@user/slug` path here. */
async function publicUrlFor(record: PublishedRecord): Promise<string> {
  const me = await json<Me>("GET", "/api/me");
  return galleryPublicUrl(me, record.slug, record.visibility, window.location);
}

/**
 * Publish over HTTP. On web the library already lives on the daemon and
 * gallery manifests are built live per request, so desktop's push-then-
 * publish (and "sync") collapse to the one publish upsert; nothing uploads.
 */
async function publishResult(collectionId: string): Promise<unknown> {
  const record = await json<PublishedRecord>(
    "POST",
    `/api/collections/${collectionId}/publish`,
  );
  return {
    shareId: record.slug,
    publicUrl: await publicUrlFor(record),
    imagesUploaded: 0,
    thumbsUploaded: 0,
  };
}

// =============================================================================
// Command → route table (web only)
// =============================================================================

type Args = Record<string, any>;
type WebHandler = (args: Args) => Promise<unknown>;

const WEB_ROUTES = {
  // ---- app ------------------------------------------------------------
  get_app_info: async () => {
    const health = await json<{ version: string }>("GET", "/healthz");
    return { name: "Astra", version: health.version, description: "" };
  },

  // ---- todos ----------------------------------------------------------
  get_todos: () => json("GET", "/api/todos"),
  get_todo: (a: Args) => jsonOr("GET", `/api/todos/${a.id}`, null),
  create_todo: (a: Args) => json("POST", "/api/todos", a.input),
  update_todo: (a: Args) => {
    const { id, body } = splitId(a.input);
    return json("PATCH", `/api/todos/${id}`, body);
  },
  delete_todo: (a: Args) => deleteBool(`/api/todos/${a.id}`),
  sync_todos: (a: Args) => {
    // Replace-all: an absent list must never silently wipe the account.
    // (Desktop invoke also rejects the call without this argument.)
    if (!Array.isArray(a.todos)) {
      return Promise.reject(new Error("sync_todos requires a todos array"));
    }
    return json("POST", "/api/todos/sync", a.todos);
  },

  // ---- collections ------------------------------------------------------
  get_collections: () => json("GET", "/api/collections"),
  get_collection: async (a: Args) => {
    const detail = await jsonOr<CollectionDetail, null>(
      "GET",
      `/api/collections/${a.id}`,
      null,
    );
    return detail?.collection ?? null;
  },
  create_collection: (a: Args) => json("POST", "/api/collections", a.input),
  update_collection: (a: Args) => {
    const { id, body } = splitId(a.input);
    return json("PATCH", `/api/collections/${id}`, body);
  },
  delete_collection: (a: Args) => deleteBool(`/api/collections/${a.id}`),
  get_collection_image_count: async (a: Args) => {
    const detail = await jsonOr<CollectionDetail, null>(
      "GET",
      `/api/collections/${a.collectionId}`,
      null,
    );
    return detail?.images.length ?? 0;
  },

  // ---- library filters / stats -------------------------------------------
  get_unique_tags: () => json("GET", "/api/library/tags"),
  get_unique_cameras: () => json("GET", "/api/library/cameras"),
  get_image_stats: () => json("GET", "/api/library/stats"),

  // ---- images -----------------------------------------------------------
  get_images: async () => {
    // Desktop returns the whole library; walk the paged API to match.
    const all: Image[] = [];
    for (;;) {
      const page = await json<{ items: Image[]; total: number }>(
        "GET",
        `/api/images?limit=500&offset=${all.length}`,
      );
      all.push(...page.items);
      if (all.length >= page.total || page.items.length === 0) break;
    }
    return all.map(webThumbnail);
  },
  get_collection_images: async (a: Args) => {
    const detail = await jsonOr<CollectionDetail, null>(
      "GET",
      `/api/collections/${a.collectionId}`,
      null,
    );
    return (detail?.images ?? []).map(webThumbnail);
  },
  get_image: async (a: Args) => {
    const image = await jsonOr<Image, null>("GET", `/api/images/${a.id}`, null);
    return image ? webThumbnail(image) : null;
  },
  update_image: async (a: Args) => {
    const { id, body } = splitId(a.input);
    return webThumbnail(await json<Image>("PATCH", `/api/images/${id}`, body));
  },
  delete_image: (a: Args) => deleteBool(`/api/images/${a.id}`),
  add_image_to_collection: async (a: Args) => {
    await okStatus("PUT", `/api/collections/${a.collectionId}/images/${a.imageId}`);
    return true;
  },
  remove_image_from_collection: (a: Args) =>
    deleteBool(`/api/collections/${a.collectionId}/images/${a.imageId}`),
  get_image_data: async (a: Args) => {
    // Version the URL on the row's update stamp (see webThumbnail) — one
    // extra row fetch, and processing-refreshed bytes load immediately
    const image = await jsonOr<Image, null>("GET", `/api/images/${a.id}`, null);
    const v = encodeURIComponent(image?.updated_at ?? "");
    return `/api/images/${a.id}/preview?v=${v}`;
  },
  get_image_thumbnail: async (a: Args) => {
    const image = await jsonOr<Image, null>("GET", `/api/images/${a.id}`, null);
    const v = encodeURIComponent(image?.updated_at ?? "");
    return `/api/images/${a.id}/thumbnail?v=${v}`;
  },

  // ---- image processing (native pipeline on the daemon) -----------------
  process_fits_image: async (a: Args) => {
    const { id, ...params } = a.input as { id: string } & Record<string, unknown>;
    // `force` replaces an externally attached rendition (daemon 409s
    // without it; see attach_rendition below)
    const result = await json<{
      success: boolean;
      targetType: string;
      processingTime: number;
      processingParams: Record<string, unknown>;
    }>("POST", `/api/images/${id}/process${a.force ? "?force=1" : ""}`, params);
    // Desktop shape: the daemon has no local output paths — the "output"
    // is this image's own preview endpoint, freshly re-variant-ed
    return {
      success: result.success,
      outputFitsPath: "",
      outputPreviewPath: `/api/images/${id}/preview`,
      targetType: result.targetType,
      processingParams: result.processingParams,
      processingTime: result.processingTime,
    };
  },
  classify_target_type: (a: Args) =>
    json("GET", `/api/processing/classify?name=${encodeURIComponent(String(a.objectName))}`),
  // ---- plate solving --------------------------------------------------
  // The daemon runs native tetra3 only; solver choice / API keys / local
  // DB paths from the desktop input are meaningless server-side and are
  // stripped. Catalog objects come from the client-side computation
  // (solve-annotations.ts) — the response's `objects` is always empty.
  plate_solve_image: async (a: Args) => {
    const input = a.input as {
      id: string;
      fovEstimate?: number;
      scaleLower?: number;
      scaleUpper?: number;
      timeout?: number;
    };
    return json("POST", `/api/images/${input.id}/plate-solve`, {
      fovEstimate: input.fovEstimate,
      scaleLower: input.scaleLower,
      scaleUpper: input.scaleUpper,
      timeout: input.timeout,
    });
  },
  detect_plate_solvers: () => json("GET", "/api/solvers"),
  // Pure client-side: bundled catalogs + the solve footprint, no HTTP.
  query_sky_region: async (a: Args) =>
    queryObjectsInFovClient(
      Number(a.centerRa),
      Number(a.centerDec),
      Number(a.widthDeg),
      Number(a.heightDeg),
    ),
  get_processing_defaults: (a: Args) =>
    json("GET", `/api/processing/defaults?targetType=${encodeURIComponent(String(a.targetType))}`),

  // ---- live stretch (WebGL preview fed by the daemon) --------------------
  get_stretch_data: (a: Args) => {
    // gradient=0 is another payload (and another ETag): the steps before
    // the stretch without gradient removal; calibrate=1 is another again,
    // with colour calibration after it. prep is a composite's channels
    // prepared another way than stored, for the editor to try.
    const params = [
      a.maxDim ? `maxDim=${encodeURIComponent(String(a.maxDim))}` : "",
      // Over a refined version's linear data the gradient step is off
      // unless asked for; over the original it is on unless switched off
      a.base
        ? a.gradient === true
          ? "gradient=1"
          : ""
        : a.gradient === false
          ? "gradient=0"
          : "",
      a.calibrate === true ? "calibrate=1" : "",
      a.base ? `base=${encodeURIComponent(String(a.base))}` : "",
      a.prep ? `prep=${encodeURIComponent(JSON.stringify(a.prep))}` : "",
    ].filter(Boolean);
    const q = params.length ? `?${params.join("&")}` : "";
    return bytes(`/api/images/${a.id}/stretch-data${q}`);
  },
  // ---- composites (web only: the daemon renders them) --------------------
  // Draws a composite again with the look the editor made and replaces its
  // preview and thumbnail; answers the image row (its updated_at busts the
  // cached renditions). The daemon marks the composite as edited by hand.
  // Without `prep` each channel stays prepared as it was.
  render_composite: (a: Args) =>
    json<Image>("POST", `/api/composites/${a.id}/render`, {
      view: a.view,
      palette: a.palette,
      prep: a.prep,
    }).then(webThumbnail),
  // The owner's crop of an image (`@/lib/crop`): a rectangle in pixels of
  // its frame, or null to remove it. The daemon draws the picture again
  // before it answers, with the image as it then is.
  set_image_crop: (a: Args) =>
    json<Image>("POST", `/api/images/${a.id}/crop`, a.rect ?? null).then(webThumbnail),
  // The refined picture (`@/lib/refine`): queue the pass, and choose
  // which picture is shown. Both answer `{ image }`.
  refine_image: (a: Args) =>
    json<{ image: Image }>(
      "POST",
      `/api/images/${a.id}/refine`,
      a.gradient || a.protectHighlights
        ? {
            ...(a.gradient ? { gradient: a.gradient } : {}),
            ...(a.protectHighlights ? { protectHighlights: true } : {}),
          }
        : undefined,
    ).then((r) => webThumbnail(r.image)),
  set_image_look: (a: Args) =>
    json<{ image: Image }>("POST", `/api/images/${a.id}/look`, { look: a.look }).then((r) =>
      webThumbnail(r.image),
    ),
  // Versions of an image's picture (`@/lib/versions`). Their picture URLs
  // are in the list and never change, so they are used as they come.
  list_image_versions: (a: Args) => json<unknown>("GET", `/api/images/${a.id}/versions`),
  set_default_version: (a: Args) =>
    json<{ image: Image }>("POST", `/api/images/${a.id}/versions/${a.versionId}/default`).then(
      (r) => webThumbnail(r.image),
    ),
  rename_image_version: (a: Args) =>
    json<unknown>("PATCH", `/api/images/${a.id}/versions/${a.versionId}`, {
      ...(a.name !== undefined ? { name: a.name } : {}),
      ...(a.description !== undefined ? { description: a.description } : {}),
    }),
  delete_image_version: async (a: Args) => {
    const resp = await send("DELETE", `/api/images/${a.id}/versions/${a.versionId}`);
    if (!resp.ok) return fail(resp);
  },
  regenerate_preview: async (a: Args) => {
    // Desktop Apply runs the MTF pipeline locally; on web the daemon runs
    // the same pipeline via the process endpoint's "mtf" method and
    // replaces the served preview/thumbnail variants.
    const url = `/api/images/${a.id}/process${a.force ? "?force=1" : ""}`;
    // Over the linear data the parent's refined pass kept: queued, and
    // the answer (a 202) says so
    const linear = a.denoise ? { base: "linear", denoise: a.denoise } : {};
    const queued = (answer: unknown) =>
      !!(answer && typeof answer === "object" && (answer as { queued?: unknown }).queued);
    if (a.recipe) {
      // The editor built the whole run: gradient switch, stretch or view,
      // contrast, and the steps it carries from the stored recipe
      const answer = await json("POST", url, { recipe: a.recipe, parent: a.parent, ...linear });
      return {
        previewPath: `/api/images/${a.id}/preview`,
        thumbnail: `/api/images/${a.id}/thumbnail`,
        queued: queued(answer),
      };
    }
    const answer = await json("POST", url, {
      ...linear,
      parent: a.parent,
      stretchMethod: "mtf",
      bgPercent: a.bgPercent,
      sigma: a.sigma,
      greenRemoval: a.greenRemoval,
      saturation: a.saturation,
      // Curves or a stretch per channel: the daemon then runs the usual
      // steps before the stretch and this view after them
      view: a.view,
      // The editor's gradient switch; left out when on, the default
      // ... and over the linear data, where off is the default, when on
      backgroundRemoval: a.denoise
        ? a.backgroundRemoval === true
        : a.backgroundRemoval === false
          ? false
          : undefined,
      // The editor's contrast slider; left out when off
      contrast:
        typeof a.contrast === "number" && a.contrast > 1
          ? a.contrast
          : undefined,
    });
    // Desktop returns local output paths; the web equivalents are the
    // image's own freshly re-variant-ed endpoints
    return {
      previewPath: `/api/images/${a.id}/preview`,
      thumbnail: `/api/images/${a.id}/thumbnail`,
      queued: queued(answer),
    };
  },
  // ---- externally processed rendition ------------------------------------
  // The browser sends the user's exported JPEG/PNG/TIFF as the image's
  // processed master; the daemon re-derives preview/thumbnail from it and
  // leaves the FITS alone. Web-only: desktop keeps processed files as
  // siblings in the Processed collection.
  attach_rendition: async (a: Args) => {
    const file = a.file as File;
    const q = new URLSearchParams({ filename: file.name });
    if (a.tool) q.set("tool", String(a.tool));
    const resp = await fetch(`/api/images/${a.id}/rendition?${q}`, {
      method: "PUT",
      credentials: "same-origin",
      headers: { "Content-Type": file.type || "application/octet-stream" },
      body: file,
    });
    if (!resp.ok) return fail(resp);
    return resp.json();
  },
  revert_rendition: (a: Args) => json("POST", `/api/images/${a.id}/rendition/revert`),

  // ---- schedules ----------------------------------------------------------
  get_schedules: () => json("GET", "/api/schedules"),
  get_active_schedule: async () => {
    const active = await json<ObservationSchedule[]>("GET", "/api/schedules/active");
    return active[0] ?? null;
  },
  get_active_schedules: () => json("GET", "/api/schedules/active"),
  get_schedule: (a: Args) => jsonOr("GET", `/api/schedules/${a.id}`, null),
  create_schedule: (a: Args) => json("POST", "/api/schedules", a.input),
  update_schedule: (a: Args) => {
    const { id, body } = splitId(a.input);
    return json("PATCH", `/api/schedules/${id}`, body);
  },
  delete_schedule: (a: Args) => deleteBool(`/api/schedules/${a.id}`),
  add_schedule_item: (a: Args) =>
    json("POST", `/api/schedules/${a.scheduleId}/items`, a.item),
  remove_schedule_item: (a: Args) =>
    json("DELETE", `/api/schedules/${a.scheduleId}/items/${a.itemId}`),

  // ---- targets -----------------------------------------------------------
  get_targets: async () => {
    const targets = await json<TargetWithCount[]>("GET", "/api/targets");
    return targets.map((t) => ({
      ...t,
      latestThumbnail: t.latestImageId
        ? `/api/images/${t.latestImageId}/thumbnail`
        : null,
    }));
  },
  search_images_by_target: async (a: Args) => {
    const images = await json<Image[]>(
      "GET",
      `/api/targets/search?q=${encodeURIComponent(a.query)}`,
    );
    return images.map(webThumbnail);
  },
  get_images_by_target: async (a: Args) => {
    const images = await json<Image[]>(
      "GET",
      `/api/targets/images?name=${encodeURIComponent(a.targetName)}`,
    );
    return images.map(webThumbnail);
  },

  // ---- share ---------------------------------------------------------------
  // On web you ARE the gallery daemon; config is implicit and read-only
  // (configure/clear stay desktop-only).
  get_gallery_daemon_config: () =>
    Promise.resolve({ baseUrl: window.location.origin, hasToken: true }),
  test_gallery_daemon: async () => {
    const me = await json<Me>("GET", "/api/me");
    return `@${me.username ?? me.userId}`;
  },
  publish_collection: (a: Args) => publishResult(a.collectionId),
  sync_collection: (a: Args) => publishResult(a.collectionId),
  unpublish_collection: async (a: Args) => {
    const resp = await send("DELETE", `/api/collections/${a.collectionId}/publish`);
    // Already unpublished is success, matching the desktop void contract.
    if (!resp.ok && resp.status !== 404) return fail(resp);
  },
  get_publish_status: async (a: Args) => {
    const record = await jsonOr<PublishedRecord, null>(
      "GET",
      `/api/collections/${a.collectionId}/publish`,
      null,
    );
    if (!record) return null;
    return {
      shareId: record.slug,
      publishedAt: record.published_at,
      publicUrl: await publicUrlFor(record),
      lastSyncedAt: record.updated_at,
      uploadedImageIds: [],
    };
  },
} satisfies Record<string, WebHandler>;

// -----------------------------------------------------------------------------
// Typecheck-only mapping test: the repo has no JS test rig (no vitest), so
// route coverage is asserted at compile time instead — every command the
// in-scope Api groups can issue on web must be a key of WEB_ROUTES, or this
// file stops compiling. Desktop-only commands are intentionally NOT listed.
// -----------------------------------------------------------------------------
type InScopeCommand =
  | "get_app_info"
  | "get_todos"
  | "get_todo"
  | "create_todo"
  | "update_todo"
  | "delete_todo"
  | "sync_todos"
  | "get_collections"
  | "get_collection"
  | "create_collection"
  | "update_collection"
  | "delete_collection"
  | "get_collection_image_count"
  | "get_images"
  | "get_unique_tags"
  | "get_unique_cameras"
  | "get_image_stats"
  | "get_collection_images"
  | "get_image"
  | "update_image"
  | "delete_image"
  | "add_image_to_collection"
  | "remove_image_from_collection"
  | "get_image_data"
  | "get_image_thumbnail"
  | "process_fits_image"
  | "classify_target_type"
  | "plate_solve_image"
  | "detect_plate_solvers"
  | "query_sky_region"
  | "get_processing_defaults"
  | "get_stretch_data"
  | "render_composite"
  | "set_image_crop"
  | "refine_image"
  | "set_image_look"
  | "list_image_versions"
  | "set_default_version"
  | "rename_image_version"
  | "delete_image_version"
  | "regenerate_preview"
  | "attach_rendition"
  | "revert_rendition"
  | "get_schedules"
  | "get_active_schedule"
  | "get_active_schedules"
  | "get_schedule"
  | "create_schedule"
  | "update_schedule"
  | "delete_schedule"
  | "add_schedule_item"
  | "remove_schedule_item"
  | "get_targets"
  | "search_images_by_target"
  | "get_images_by_target"
  | "publish_collection"
  | "sync_collection"
  | "unpublish_collection"
  | "get_publish_status"
  | "get_gallery_daemon_config"
  | "test_gallery_daemon";
type AssertAllMapped = [InScopeCommand] extends [keyof typeof WEB_ROUTES]
  ? true
  : never;
const _webRoutesCoverInScopeCommands: AssertAllMapped = true;
void _webRoutesCoverInScopeCommands;

// =============================================================================
// Dispatcher
// =============================================================================

/**
 * Drop-in replacement for `@tauri-apps/api/core`'s invoke: Tauri IPC on
 * desktop, the WEB_ROUTES fetch mapping in the browser.
 */
export async function invoke<T>(cmd: string, args: Args = {}): Promise<T> {
  if (isTauri()) {
    return tauriInvoke<T>(cmd, args);
  }
  const route = (WEB_ROUTES as Record<string, WebHandler>)[cmd];
  if (!route) throw new DesktopOnlyError(cmd);
  return route(args) as Promise<T>;
}

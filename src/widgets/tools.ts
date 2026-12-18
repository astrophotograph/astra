/**
 * The tools a widget may call: what Astra hands a view of the library.
 *
 * A widget is HTML someone (often a model) wrote, drawn in a sandboxed
 * frame (`src/vendor/mcp-apps`). It sees nothing of the app but what these
 * return, so each one is read-only and gives facts about the log, never
 * bytes, file paths or URLs. Hidden images and archived collections are
 * left out, as they are everywhere else in the app.
 *
 * The data comes in through `WidgetData`, so the summaries here can be
 * tested with plain objects.
 */
import { z } from "zod";
import type { AppHostTool } from "@/vendor/mcp-apps/host";
import type { Collection, Image } from "@/lib/tauri/commands";

export interface WidgetData {
  images: () => Promise<Image[]>;
  collections: () => Promise<Collection[]>;
}

/** One image, as a widget is told of it. */
export interface ImageRow {
  id: string;
  /** The target as the log names it (the image's summary), else the filename. */
  name: string;
  target: string | null;
  /** When it was taken (FITS DATE-OBS) or, failing that, added. ISO 8601. */
  date: string;
  collectionId: string | null;
  exposureSeconds: number;
  frames: number;
  /** Exposure times frames; 0 when either is unknown. */
  integrationSeconds: number;
  camera: string | null;
  telescope: string | null;
  filter: string | null;
  favorite: boolean;
  tags: string[];
  solved: boolean;
  /** Catalog objects a plate solve found in the frame, at most ten. */
  objects: string[];
}

const MAX_OBJECTS = 10;

function parseJson(text: string | null): unknown {
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * A FITS header value as stored. Headers reach the database either as plain
 * values or as the debug text of a parsed card (`RealFloatingNumber(10.0)`,
 * `CharacterString("ZWO ASI533")`), top-level or under `fits`, in either
 * case.
 */
function header(meta: Record<string, unknown>, ...keys: string[]): string | null {
  const fits = isRecord(meta.fits) ? meta.fits : {};
  for (const key of keys) {
    for (const source of [meta, fits]) {
      const value = source[key] ?? source[key.toLowerCase()];
      if (value === undefined || value === null || value === "") continue;
      const text = String(value);
      const wrapped =
        /^CharacterString\("([^"]*)"\)$/.exec(text) ??
        /^(?:RealFloatingNumber|IntegerNumber)\(([^)]*)\)$/.exec(text);
      const inner = (wrapped ? wrapped[1] : text).trim();
      if (inner && inner !== "None") return inner;
    }
  }
  return null;
}

function headerNumber(meta: Record<string, unknown>, ...keys: string[]): number {
  const value = Number.parseFloat(header(meta, ...keys) ?? "");
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function isoDate(text: string | null): string | null {
  if (!text) return null;
  // SQLite stamps and FITS DATE-OBS carry no zone; both are UTC.
  const zoned = /[zZ]|[+-]\d\d:?\d\d$/.test(text) ? text : `${text.replace(" ", "T")}Z`;
  const time = Date.parse(zoned);
  return Number.isNaN(time) ? null : new Date(time).toISOString();
}

/** Tags are stored as one comma-separated string (`parseTags`). */
function tagList(tags: string | null): string[] {
  return (tags ?? "").split(",").map((tag) => tag.trim()).filter(Boolean);
}

export function imageRow(image: Image): ImageRow {
  const parsed = parseJson(image.metadata);
  const meta = isRecord(parsed) ? parsed : {};
  const exposureSeconds = headerNumber(meta, "EXPTIME", "EXPOSURE", "exposure_time");
  const frames = headerNumber(meta, "STACKCNT", "NCOMBINE");
  const annotations = parseJson(image.annotations);
  const objects = (Array.isArray(annotations) ? annotations : [])
    .map((object) => (isRecord(object) && typeof object.name === "string" ? object.name : ""))
    .filter(Boolean);
  const target = image.summary?.trim() || null;
  return {
    id: image.id,
    name: target ?? image.filename,
    target,
    date:
      isoDate(header(meta, "DATE-OBS")) ??
      isoDate(image.created_at) ??
      image.created_at,
    collectionId: image.collection_id,
    exposureSeconds,
    frames,
    integrationSeconds: exposureSeconds * frames,
    camera: header(meta, "INSTRUME", "camera"),
    telescope: header(meta, "TELESCOP"),
    filter: header(meta, "FILTER"),
    favorite: image.favorite,
    tags: tagList(image.tags),
    solved: isRecord(meta.plate_solve) || objects.length > 0,
    objects: objects.slice(0, MAX_OBJECTS),
  };
}

/** Newest first. */
function visibleRows(images: Image[]): ImageRow[] {
  return images
    .filter((image) => !image.hidden)
    .map(imageRow)
    .sort((a, b) => (a.date < b.date ? 1 : a.date > b.date ? -1 : 0));
}

const limit = (fallback: number, most: number) =>
  z.number().int().min(1).max(most).default(fallback);

const day = z
  .string()
  .regex(/^\d{4}-\d{2}-\d{2}/, "a date, as YYYY-MM-DD or a full ISO 8601 time");

const ListImagesArgs = z.strictObject({
  /** Only this target, by name, case aside. */
  target: z.string().min(1).optional(),
  /** Only this collection, by id. */
  collection: z.string().min(1).optional(),
  since: day.optional(),
  until: day.optional(),
  limit: limit(200, 1000),
});

export function listImages(images: Image[], args: z.output<typeof ListImagesArgs>) {
  const target = args.target?.trim().toLowerCase();
  // A bare day as `until` means through the end of that day.
  const until = args.until && args.until.length === 10 ? `${args.until}T23:59:59.999Z` : args.until;
  const rows = visibleRows(images).filter(
    (row) =>
      (!target || row.target?.toLowerCase() === target) &&
      (!args.collection || row.collectionId === args.collection) &&
      (!args.since || row.date >= args.since) &&
      (!until || row.date <= until)
  );
  const shown = rows.slice(0, args.limit);
  return {
    images: shown,
    total: rows.length,
    shown: shown.length,
    truncated: shown.length < rows.length,
  };
}

const ListTargetsArgs = z.strictObject({
  /** Most integration time first, or most images, or most recent. */
  sort: z.enum(["integration", "images", "recent"]).default("integration"),
  limit: limit(100, 1000),
});

export interface TargetRow {
  name: string;
  images: number;
  integrationSeconds: number;
  firstDate: string;
  lastDate: string;
  latestImageId: string;
}

export function listTargets(images: Image[], args: z.output<typeof ListTargetsArgs>) {
  const byName = new Map<string, TargetRow>();
  // Newest first, so the first row seen of a target is its latest image.
  for (const row of visibleRows(images)) {
    if (!row.target) continue;
    const key = row.target.toLowerCase();
    const target = byName.get(key);
    if (!target) {
      byName.set(key, {
        name: row.target,
        images: 1,
        integrationSeconds: row.integrationSeconds,
        firstDate: row.date,
        lastDate: row.date,
        latestImageId: row.id,
      });
    } else {
      target.images += 1;
      target.integrationSeconds += row.integrationSeconds;
      target.firstDate = row.date;
    }
  }
  const order: Record<typeof args.sort, (a: TargetRow, b: TargetRow) => number> = {
    integration: (a, b) => b.integrationSeconds - a.integrationSeconds || b.images - a.images,
    images: (a, b) => b.images - a.images || b.integrationSeconds - a.integrationSeconds,
    recent: (a, b) => (a.lastDate < b.lastDate ? 1 : a.lastDate > b.lastDate ? -1 : 0),
  };
  const targets = [...byName.values()].sort(
    (a, b) => order[args.sort](a, b) || a.name.localeCompare(b.name)
  );
  const shown = targets.slice(0, args.limit);
  return {
    targets: shown,
    total: targets.length,
    shown: shown.length,
    truncated: shown.length < targets.length,
  };
}

const ListCollectionsArgs = z.strictObject({
  /** Only collections made from this template ("astrolog", "messier", ...). */
  template: z.string().min(1).optional(),
  limit: limit(200, 1000),
});

export function listCollections(
  collections: Collection[],
  args: z.output<typeof ListCollectionsArgs>
) {
  const rows = collections
    .filter(
      (collection) =>
        !collection.archived && (!args.template || collection.template === args.template)
    )
    .map((collection) => {
      const meta = parseJson(collection.metadata);
      const session = isRecord(meta) && typeof meta.session_date === "string" ? meta.session_date : null;
      return {
        id: collection.id,
        name: collection.name,
        template: collection.template,
        /** The night an observing session was, when the collection is one. */
        sessionDate: session,
        favorite: collection.favorite,
        tags: tagList(collection.tags),
        updated: isoDate(collection.updated_at) ?? collection.updated_at,
      };
    })
    .sort((a, b) => (a.updated < b.updated ? 1 : a.updated > b.updated ? -1 : 0));
  const shown = rows.slice(0, args.limit);
  return {
    collections: shown,
    total: rows.length,
    shown: shown.length,
    truncated: shown.length < rows.length,
  };
}

const LibraryStatsArgs = z.strictObject({});

export function libraryStats(images: Image[], collections: Collection[]) {
  const rows = visibleRows(images);
  const months = new Map<string, { month: string; images: number; integrationSeconds: number }>();
  const targets = new Set<string>();
  let integrationSeconds = 0;
  let solved = 0;
  let favorites = 0;
  for (const row of rows) {
    integrationSeconds += row.integrationSeconds;
    if (row.solved) solved += 1;
    if (row.favorite) favorites += 1;
    if (row.target) targets.add(row.target.toLowerCase());
    const month = row.date.slice(0, 7);
    const entry = months.get(month) ?? { month, images: 0, integrationSeconds: 0 };
    entry.images += 1;
    entry.integrationSeconds += row.integrationSeconds;
    months.set(month, entry);
  }
  return {
    images: rows.length,
    targets: targets.size,
    collections: collections.filter((collection) => !collection.archived).length,
    integrationSeconds,
    solved,
    favorites,
    firstDate: rows.length ? rows[rows.length - 1].date : null,
    lastDate: rows.length ? rows[0].date : null,
    /** Oldest month first; months with no images are left out. */
    byMonth: [...months.values()].sort((a, b) => a.month.localeCompare(b.month)),
  };
}

/** The arguments as the schema reads them, or an error that says what to change. */
function read<S extends z.ZodType>(schema: S, args: Record<string, unknown>): z.output<S> {
  const result = schema.safeParse(args);
  if (result.success) return result.data;
  throw new Error(
    result.error.issues
      .map((issue) => `${issue.path.join(".") || "arguments"}: ${issue.message}`)
      .join("; ")
  );
}

/** What each tool is for, for whoever picks one in the editor. */
export const WIDGET_TOOLS = {
  list_targets: "Targets with image counts and integration time",
  list_images: "Images, newest first, filtered by target, collection or date",
  list_collections: "Collections and observing sessions",
  library_stats: "Totals for the whole library, and by month",
} as const;

export type WidgetToolName = keyof typeof WIDGET_TOOLS;

export function isWidgetToolName(name: string): name is WidgetToolName {
  return Object.prototype.hasOwnProperty.call(WIDGET_TOOLS, name);
}

export function createWidgetTools(data: WidgetData): Record<WidgetToolName, AppHostTool> {
  return {
    list_targets: async (args) =>
      JSON.stringify(listTargets(await data.images(), read(ListTargetsArgs, args))),
    list_images: async (args) =>
      JSON.stringify(listImages(await data.images(), read(ListImagesArgs, args))),
    list_collections: async (args) =>
      JSON.stringify(listCollections(await data.collections(), read(ListCollectionsArgs, args))),
    library_stats: async (args) => {
      read(LibraryStatsArgs, args);
      const [images, collections] = await Promise.all([data.images(), data.collections()]);
      return JSON.stringify(libraryStats(images, collections));
    },
  };
}

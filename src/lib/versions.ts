/**
 * Versions of an image's picture: every finished picture the daemon keeps
 * (each Apply, each crop, each refined pass, each attached file), any of
 * which the owner can make the image's default. See
 * `src-tauri/src/versions/mod.rs` and docs/hosting.md, "Versions of a
 * picture".
 *
 * This module reads the daemon's answer and says how a version is named
 * and where two versions sit over each other. No React.
 */

import { z } from "zod";
import { GRADIENTS } from "@/lib/refine";
import { parseRecipe, type Recipe } from "@/lib/recipe/recipe";
import { stepLabel } from "@/lib/recipe/step-list";
import type { CropRect, Size } from "@/lib/crop";

const cropSchema = z.object({
  x: z.number().int().nonnegative(),
  y: z.number().int().nonnegative(),
  w: z.number().int().positive(),
  h: z.number().int().positive(),
});

export const versionSchema = z.looseObject({
  id: z.string().min(1),
  seq: z.number().int().positive(),
  kind: z.enum(["fast", "processed", "refined", "external"]),
  name: z.string().nullish(),
  description: z.string().nullish(),
  /** The recipe of a processed version; the pass's record for a refined
   *  one; nothing for the others. */
  recipe: z.unknown(),
  crop: cropSchema.nullish(),
  parent_id: z.string().nullish(),
  width: z.number().int().nonnegative(),
  height: z.number().int().nonnegative(),
  created_at: z.string(),
  is_default: z.boolean(),
  /** Made from an original the image no longer has: listed, not shown. */
  stale: z.boolean(),
  preview_url: z.string().nullish(),
  thumbnail_url: z.string().nullish(),
  full_url: z.string().nullish(),
  /** The linear data of its refined pass is kept: it can be stretched
   *  again without the pass running again. */
  has_linear: z.boolean().nullish(),
});

export type Version = z.infer<typeof versionSchema>;
export type VersionKind = Version["kind"];

export const versionListSchema = z.looseObject({
  default_version_id: z.string().nullish(),
  /** The owner chose the default by hand: an automatic pass leaves it. */
  pinned: z.boolean(),
  versions: z.array(versionSchema),
});

export type VersionList = z.infer<typeof versionListSchema>;

/** The daemon's list, or null when it is not one. Never throws. */
export function parseVersionList(value: unknown): VersionList | null {
  const parsed = versionListSchema.safeParse(value);
  return parsed.success ? parsed.data : null;
}

/** The daemon's version, or null when it is not one. Never throws. */
export function parseVersion(value: unknown): Version | null {
  const parsed = versionSchema.safeParse(value);
  return parsed.success ? parsed.data : null;
}

const KIND_LABELS: Record<VersionKind, string> = {
  fast: "Fast",
  processed: "Processed",
  refined: "Refined",
  external: "From a file",
};

/** The kind in words. */
export const kindLabel = (kind: VersionKind): string => KIND_LABELS[kind];

/** "v3": what a version goes by when it has no name. */
export const versionTag = (version: Pick<Version, "seq">): string =>
  `v${version.seq}`;

/** "v3 Punchy" or "v3": tag and name together, for a bar or a label. */
export const versionTitle = (version: Pick<Version, "seq" | "name">): string =>
  version.name ? `${versionTag(version)} ${version.name}` : versionTag(version);

const round = (n: number): string => String(Math.round(n * 100) / 100);

/** A recipe as a few words: its steps in order, the ones with one telling
 *  number carrying it. */
export function recipeSummary(recipe: Recipe): string {
  const parts = recipe.steps
    .filter((step) => !("enabled" in step) || step.enabled !== false)
    .map((step) => {
      switch (step.op) {
        case "stretch": {
          const name = `${step.algorithm.method === "mtf" ? "MTF" : step.algorithm.method} stretch`;
          return step.shoulder === undefined
            ? name
            : `${name}, highlights protected`;
        }
        case "view": {
          // A view with nothing but a shoulder is the plain linked stretch
          // with its highlights protected, not "curves"
          const bent = [
            step.view.master,
            ...step.view.channels.map((c) => c.curve),
          ].some(
            (curve) =>
              curve.length !== 2 ||
              curve[0][0] !== 0 ||
              curve[0][1] !== 0 ||
              curve[1][0] !== 1 ||
              curve[1][1] !== 1,
          );
          const name = bent
            ? "stretch with curves"
            : step.view.linked
              ? "MTF stretch"
              : "stretch per channel";
          return step.view.shoulder === undefined
            ? name
            : `${name}, highlights protected`;
        }
        case "gradient":
          return "gradient removal";
        case "saturation":
          return `saturation ${round(step.amount)}`;
        case "greenRemoval":
          return `green removal ${round(step.amount)}`;
        default:
          return stepLabel(step.op).toLowerCase();
      }
    });
  if (parts.length === 0) return "No steps";
  const text = parts.join(", ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

const refinedRecord = z.looseObject({
  gradient: z.string().nullish(),
  /** The level the pass's own stretch protected highlights from. */
  shoulder: z.number().nullish(),
  /** A new stretch of another refined version's linear data. */
  tweak: z
    .looseObject({
      parent_seq: z.number().int().nullish(),
      recipe: z.unknown(),
      denoise: z.string().nullish(),
    })
    .nullish(),
});

/** The noise reductions a new stretch of the refined linear data can end
 *  with, as the route names them. */
export const DENOISES = [
  {
    value: "suite",
    label: "Suite denoise (GPU)",
    hint: "What the refined pass ends with. Takes the longest.",
  },
  {
    value: "astra",
    label: "Astra denoise",
    hint: "A wavelet denoise step in the recipe. No GPU.",
  },
  { value: "none", label: "No denoise", hint: "The stretch as it comes." },
] as const;
export type Denoise = (typeof DENOISES)[number]["value"];

/** The recipe an editor opens on for a version: the one that ran for a
 *  processed version, the new stretch's for a refined version that is one,
 *  and none for a refined pass itself (its stretch is the pass's own). */
export function editorRecipe(
  version: Pick<Version, "kind" | "recipe">,
): unknown {
  if (version.kind !== "refined") return version.recipe ?? null;
  const record = refinedRecord.safeParse(version.recipe);
  return (record.success && record.data.tweak?.recipe) || null;
}

/** What the stretch editor is told when it starts from a refined
 *  version's linear data. */
export interface LinearBase {
  versionId: string;
  title: string;
  /** Whether the pass that made the data removed the gradient. */
  gradientRemoved: boolean;
  /** The level the version's own stretch protected highlights from, when
   *  it did and the version has no recipe to say so (a pass, not a new
   *  stretch): the editor opens with the same protection. */
  shoulder?: number;
}

/** The linear data a version can be stretched again from, when its pass
 *  kept it. */
export function linearBase(version: Version): LinearBase | null {
  if (!version.has_linear || version.stale) return null;
  const record = refinedRecord.safeParse(version.recipe);
  const gradient = record.success ? record.data.gradient : null;
  const shoulder =
    record.success && !record.data.tweak ? record.data.shoulder : null;
  return {
    versionId: version.id,
    title: versionTitle(version),
    gradientRemoved: !!gradient && gradient !== "off",
    ...(typeof shoulder === "number" ? { shoulder } : {}),
  };
}

/** One line saying how a version was made, for when it has no name. */
export function versionSummary(
  version: Pick<Version, "kind" | "recipe" | "crop">,
): string {
  const cropped = version.crop ? ", cropped" : "";
  switch (version.kind) {
    case "fast":
      return `The look from the upload${cropped}`;
    case "external":
      return "Processed outside Astra";
    case "refined": {
      const record = refinedRecord.safeParse(version.recipe);
      const tweak = record.success ? record.data.tweak : null;
      if (tweak) {
        const recipe = parseRecipe(tweak.recipe);
        const from = tweak.parent_seq ? ` of v${tweak.parent_seq}` : "";
        const denoise = DENOISES.find((d) => d.value === tweak.denoise)?.label;
        const steps = recipe ? `: ${recipeSummary(recipe).toLowerCase()}` : "";
        return `Refined data${from} stretched again${steps}${
          denoise ? `, ${denoise.toLowerCase()}` : ""
        }${cropped}`;
      }
      const gradient = record.success ? record.data.gradient : null;
      const label = GRADIENTS.find((g) => g.value === gradient)?.label;
      const protectedHighlights =
        record.success && typeof record.data.shoulder === "number"
          ? ", highlights protected"
          : "";
      return `${label ?? "Refined pass"}${protectedHighlights}${cropped}`;
    }
    case "processed": {
      const recipe = parseRecipe(version.recipe);
      return `${recipe ? recipeSummary(recipe) : "Processed here"}${cropped}`;
    }
  }
}

/** "3 minutes ago", "yesterday", "12 Dec": when a version was made. */
export function madeAgo(createdAt: string, now: Date = new Date()): string {
  const made = new Date(createdAt);
  if (Number.isNaN(made.getTime())) return "";
  const seconds = Math.max(0, (now.getTime() - made.getTime()) / 1000);
  if (seconds < 60) return "just now";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.floor(hours / 24);
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days ago`;
  return made.toLocaleDateString(undefined, {
    day: "numeric",
    month: "short",
    ...(made.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
}

/** Where a picture sits in a shared box, as fractions of the box. */
export interface Placement {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface TwoPlaced {
  /** Width over height of the box that holds both. */
  aspect: number | null;
  a: Placement;
  b: Placement;
  /** Both cover the same part of the frame: nothing to dim. */
  same: boolean;
}

const FILLS: Placement = { left: 0, top: 0, width: 1, height: 1 };

/**
 * Two versions with different crops, placed by their crop rectangles in
 * the frame so that a star is at the same spot in both. The box is the
 * smallest rectangle holding both crops. `frame` is the size of the
 * original's frame (a version without a crop covers all of it); when it
 * is not known and only one has a crop, they cannot be lined up and each
 * fills the box.
 */
export function placeTwo(
  frame: Size | null,
  cropA: CropRect | null | undefined,
  cropB: CropRect | null | undefined,
): TwoPlaced {
  const whole = frame ? { x: 0, y: 0, w: frame.width, h: frame.height } : null;
  const a = cropA ?? whole;
  const b = cropB ?? whole;
  if (!a || !b) {
    return { aspect: null, a: FILLS, b: FILLS, same: !cropA && !cropB };
  }
  const left = Math.min(a.x, b.x);
  const top = Math.min(a.y, b.y);
  const right = Math.max(a.x + a.w, b.x + b.w);
  const bottom = Math.max(a.y + a.h, b.y + b.h);
  const [w, h] = [right - left, bottom - top];
  const within = (r: CropRect): Placement => ({
    left: (r.x - left) / w,
    top: (r.y - top) / h,
    width: r.w / w,
    height: r.h / h,
  });
  return {
    aspect: w / h,
    a: within(a),
    b: within(b),
    same: a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h,
  };
}

/**
 * An image's metadata as the editors should read it to start from a
 * version's recipe in place of the last run's: the same text with
 * `processing` replaced. The editors open on whatever `processing.recipe`
 * says (`@/lib/recipe/recipe`).
 */
export function metadataForTweak(
  metadata: string | null | undefined,
  version: Pick<Version, "kind" | "recipe" | "created_at">,
): string {
  let root: Record<string, unknown> = {};
  try {
    const parsed: unknown = JSON.parse(metadata ?? "{}");
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      root = parsed as Record<string, unknown>;
    }
  } catch {
    // Metadata that is not JSON has nothing to carry over
  }
  const recipe = editorRecipe(version);
  // A refined pass has no recipe of its own to open on: the editor then
  // starts from its defaults, not from the image's last run
  const { processing: _last, ...rest } = root;
  if (!recipe) return JSON.stringify(rest);
  return JSON.stringify({
    ...rest,
    processing: {
      engine: "processinator-native",
      processed_at: version.created_at,
      recipe,
    },
  });
}

/** Whether an editor can start from this version: one made here by a
 *  recipe, of the original the image still has. */
export const canTweak = (version: Version): boolean =>
  !version.stale &&
  ((version.kind === "processed" && parseRecipe(version.recipe) !== null) ||
    !!version.has_linear);

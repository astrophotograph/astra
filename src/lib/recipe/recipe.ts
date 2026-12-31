/**
 * Processing recipes: the ordered steps that produced an image's preview, as
 * data. The format is processinator's `Recipe` (processinator-rs
 * `src/recipe.rs`); this is its TypeScript reading, and
 * `recipe-examples.json` (copied from processinator's test fixtures) holds
 * the two to the same accept/refuse decisions.
 *
 * The daemon stores the recipe of every in-app run as
 * `metadata.processing.recipe`. The editors use it to open where the user
 * left off instead of at the defaults.
 */
import { z } from "zod";

const point = z.tuple([z.number().min(0).max(1), z.number().min(0).max(1)]);
const curve = z
  .array(point)
  .refine(
    (pts) => new Set(pts.map((p) => p[0])).size === pts.length,
    "two points with the same x",
  );
const pair = z.tuple([z.number().positive(), z.number().positive()]);
const fraction = z.number().gt(0).lt(1);
const shadowRule = z.enum(["quietest", "noisiest"]);
const percentiles = {
  lowPercentile: z.number().min(0).max(100),
  highPercentile: z.number().min(0).max(100),
};
const ordered = (v: { lowPercentile: number; highPercentile: number }) =>
  v.lowPercentile < v.highPercentile;

/** A stretch algorithm with its numbers; none of them has a default. */
export const algorithmSchema = z.discriminatedUnion("method", [
  z.strictObject({
    method: z.literal("mtf"),
    bgPercent: fraction,
    sigma: z.number().min(0),
    linked: z.boolean(),
  }),
  z.strictObject({
    method: z.literal("arcsinh"),
    factor: z.number().positive(),
  }),
  z.strictObject({ method: z.literal("log"), factor: z.number().positive() }),
  z
    .strictObject({ method: z.literal("linear"), ...percentiles })
    .refine(ordered),
  z
    .strictObject({
      method: z.literal("statistical"),
      targetMedian: fraction,
      ...percentiles,
    })
    .refine(ordered),
]);

/**
 * Highlight protection: the output level above which a stretch rolls off
 * logarithmically, so a bright core keeps its structure instead of running
 * into white. Absent: none.
 */
const shoulder = z.number().min(0.5).max(0.99);

const channelView = z.strictObject({
  id: z.string(),
  enabled: z.boolean(),
  color: z.tuple([z.number(), z.number(), z.number()]),
  auto: z.boolean(),
  black: z.number(),
  white: z.number(),
  mid: fraction,
  curve,
});

/** The per-channel view document (stretchinator's), as a recipe carries it. */
export const viewSchema = z.strictObject({
  channels: z.array(channelView).min(1),
  linked: z.boolean(),
  master: curve,
  saturation: z.number().min(0).max(4),
  greenRemoval: z.number().min(0).max(1),
  background: fraction,
  shoulder: shoulder.optional(),
});

const enabled = { enabled: z.boolean().default(true) };

/** One step. Defaults are processinator's, so `{op: "gradient"}` is whole. */
export const stepSchema = z.discriminatedUnion("op", [
  z
    .strictObject({
      op: z.literal("whiteBalanceStars"),
      starSigma: z.number().positive().default(10),
      minStarPixels: z.number().int().min(0).default(50),
      gainRange: pair.default([0.5, 4]),
      fallbackGains: pair.default([1, 1]),
      ...enabled,
    })
    .refine((s) => s.gainRange[0] <= s.gainRange[1]),
  z.strictObject({
    op: z.literal("gradient"),
    order: z.number().int().min(1).max(3).default(2),
    sigma: z.number().positive().default(2.5),
    ...enabled,
  }),
  z.strictObject({ op: z.literal("colorCalibrate"), ...enabled }),
  z.strictObject({
    op: z.literal("stretch"),
    algorithm: algorithmSchema,
    shadowRule: shadowRule.default("quietest"),
    shoulder: shoulder.optional(),
    ...enabled,
  }),
  z.strictObject({
    op: z.literal("view"),
    view: viewSchema,
    sigma: z.number().min(0).default(2),
    shadowRule: shadowRule.default("quietest"),
    ...enabled,
  }),
  z.strictObject({
    op: z.literal("denoise"),
    scales: z.number().int().min(1).max(8).default(4),
    threshold: z.number().positive().default(3),
    mode: z.enum(["hard", "soft"]).default("hard"),
    ...enabled,
  }),
  z.strictObject({
    op: z.literal("contrast"),
    amount: z.number().min(1).max(5),
    /** Compress the bright end instead of clipping it: what a contrast
     *  step after a stretch with a `shoulder` has to do, or it clips the
     *  highlights the stretch kept. */
    keepHighlights: z.boolean().optional(),
    ...enabled,
  }),
  z.strictObject({
    op: z.literal("starReduction"),
    threshold: z.number().min(0).max(1).default(0.8),
    ...enabled,
  }),
  z.strictObject({
    op: z.literal("greenRemoval"),
    amount: z.number().min(0).max(1),
    ...enabled,
  }),
  z.strictObject({
    op: z.literal("saturation"),
    amount: z.number().min(0).max(4),
    ...enabled,
  }),
  z.strictObject({ op: z.literal("curve"), points: curve, ...enabled }),
]);

export type RecipeStep = z.infer<typeof stepSchema>;
export type StepOp = RecipeStep["op"];

const LINEAR: StepOp[] = ["whiteBalanceStars", "gradient", "colorCalibrate"];
const TONE: StepOp[] = ["stretch", "view"];

/** The order rules processinator's `Recipe::validate` enforces. */
function orderProblem(steps: RecipeStep[]): string | null {
  const on = steps.map((s, i) => ({ s, i })).filter(({ s }) => s.enabled);
  let tone: number | null = null;
  for (const [position, { s, i }] of on.entries()) {
    if (s.op === "whiteBalanceStars" && position !== 0) {
      return `step ${i} (${s.op}): must be the first step`;
    }
    if (TONE.includes(s.op)) {
      if (tone !== null)
        return `step ${i} (${s.op}): step ${tone} already stretched the image`;
      tone = i;
    } else if (LINEAR.includes(s.op)) {
      if (tone !== null) return `step ${i} (${s.op}): works on linear data`;
    } else if (tone === null) {
      return `step ${i} (${s.op}): works on the stretched picture`;
    }
  }
  return tone === null ? "recipe has no enabled stretch or view step" : null;
}

/** processinator's `MAX_RECIPE_STEPS`: switched-off steps count. */
export const MAX_RECIPE_STEPS = 32;

export const recipeSchema = z
  .strictObject({
    version: z.literal(1),
    name: z.string().optional(),
    autocrop: z.boolean().default(true),
    linkedNormalization: z.boolean().default(false),
    steps: z.array(stepSchema).max(MAX_RECIPE_STEPS),
  })
  .superRefine((recipe, ctx) => {
    const problem = orderProblem(recipe.steps);
    if (problem)
      ctx.addIssue({ code: "custom", message: problem, path: ["steps"] });
  });

export type Recipe = z.infer<typeof recipeSchema>;

/** A valid recipe, or null. Never throws: stored data is read with this. */
export function parseRecipe(value: unknown): Recipe | null {
  const parsed = recipeSchema.safeParse(value);
  return parsed.success ? parsed.data : null;
}

// ── what the editors start from ─────────────────────────────────────────

/** The live stretch's four sliders and, when the last run had curves or a
 *  stretch per channel, the view it was drawn with. */
export interface StretchStart {
  bgPercent: number;
  sigma: number;
  greenRemoval: number;
  saturation: number;
  /** The stretchinator view of a `view` step, as stored. */
  view?: z.infer<typeof viewSchema>;
  /** That run's highlight protection (the stretch step's or the view's
   *  `shoulder`); absent means none. */
  shoulder?: number;
  /** Whether that run removed the background gradient: the editor's
   *  gradient switch. A gradient step that is there but switched off is how
   *  the editor stores "off"; a recipe without the step is off too. */
  gradient: boolean;
  /** The editor's contrast slider: the amount of that run's `contrast`
   *  step, 1 (off) when it had none. The editor puts the step last. */
  contrast: number;
}

/** The processing dialog's form. */
export interface DialogStart {
  stretchMethod: "statistical" | "arcsinh" | "log";
  stretchFactor: number;
  backgroundRemoval: boolean;
  starReduction: boolean;
  colorCalibration: boolean;
  noiseReduction: number;
  contrast: number;
  /** Whether that run's stretch rolled its highlights off (`shoulder`). */
  protectHighlights: boolean;
}

/**
 * Where an editor should open, from an image's last in-app processing.
 * `complete` is false when that processing had something the editor cannot
 * show (a curve, a reordered or disabled step, another stretch): applying
 * from the editor then replaces it, and the editor says so.
 */
export interface Start<T> {
  values: T;
  complete: boolean;
  processedAt: string | null;
}

interface StoredProcessing {
  engine?: string;
  processed_at?: string;
  params?: Record<string, unknown>;
  recipe?: unknown;
}

function storedProcessing(
  metadata: string | null | undefined,
): StoredProcessing | null {
  if (!metadata) return null;
  try {
    const processing = JSON.parse(metadata)?.processing;
    // An externally attached rendition was not made by any recipe of ours
    if (
      !processing ||
      typeof processing !== "object" ||
      processing.engine === "external"
    ) {
      return null;
    }
    return processing as StoredProcessing;
  } catch {
    return null;
  }
}

/** The recipe of an image's last in-app processing, if it has one. */
export function storedRecipe(
  metadata: string | null | undefined,
): Recipe | null {
  return parseRecipe(storedProcessing(metadata)?.recipe);
}

const num = (v: unknown): number | null =>
  typeof v === "number" && Number.isFinite(v) ? v : null;

function onlyOps(steps: RecipeStep[], allowed: StepOp[]): boolean {
  // In the allowed order, each at most once, none switched off
  let at = -1;
  for (const s of steps) {
    const i = allowed.indexOf(s.op);
    if (!s.enabled || i <= at) return false;
    at = i;
  }
  return true;
}

/** The live stretch's start: the last run, if it was a linked MTF stretch
 *  or a view (what the live stretch sends when it has curves or a stretch
 *  per channel). */
export function stretchStart(
  metadata: string | null | undefined,
): Start<StretchStart> | null {
  const processing = storedProcessing(metadata);
  if (!processing) return null;
  const processedAt = processing.processed_at ?? null;

  const recipe = parseRecipe(processing.recipe);
  if (recipe) {
    const on = recipe.steps.filter((s) => s.enabled);
    const gradient = on.some((s) => s.op === "gradient");
    // The editor stores "no gradient removal" as the gradient step switched
    // off, and can show that; any other switched-off step it cannot
    const shown = recipe.steps.filter((s) => s.enabled || s.op !== "gradient");
    const contrastStep = on.find((s) => s.op === "contrast");
    const contrast = contrastStep?.op === "contrast" ? contrastStep.amount : 1;
    const viewStep = on.find((s) => s.op === "view");
    if (viewStep?.op === "view") {
      const v = viewStep.view;
      return {
        values: {
          bgPercent: v.background,
          sigma: viewStep.sigma,
          greenRemoval: v.greenRemoval,
          saturation: v.saturation,
          view: v,
          shoulder: v.shoulder,
          gradient,
          contrast,
        },
        complete:
          onlyOps(shown, ["gradient", "view", "contrast"]) &&
          recipe.steps.some((s) => s.op === "gradient") &&
          viewStep.shadowRule === "quietest" &&
          recipe.autocrop &&
          !recipe.linkedNormalization,
        processedAt,
      };
    }
    const tone = on.find((s) => s.op === "stretch");
    if (!tone || tone.op !== "stretch") return null;
    const a = tone.algorithm;
    if (a.method !== "mtf" || !a.linked) return null;
    const green = on.find((s) => s.op === "greenRemoval");
    const sat = on.find((s) => s.op === "saturation");
    return {
      values: {
        bgPercent: a.bgPercent,
        sigma: a.sigma,
        // No step means the step's no-op value, which is what the slider shows
        greenRemoval: green?.op === "greenRemoval" ? green.amount : 0,
        saturation: sat?.op === "saturation" ? sat.amount : 1,
        shoulder: tone.shoulder,
        gradient,
        contrast,
      },
      complete:
        onlyOps(shown, [
          "gradient",
          "stretch",
          "greenRemoval",
          "saturation",
          "contrast",
        ]) &&
        recipe.steps.some((s) => s.op === "gradient") &&
        tone.shadowRule === "quietest" &&
        recipe.autocrop &&
        !recipe.linkedNormalization,
      processedAt,
    };
  }

  // Processed before recipes were stored: the flat summary is all there is
  const p = processing.params;
  if (!p || p.stretchMethod !== "mtf") return null;
  const bgPercent = num(p.bgPercent);
  const sigma = num(p.sigma);
  if (bgPercent === null || sigma === null) return null;
  return {
    values: {
      bgPercent,
      sigma,
      greenRemoval: num(p.greenRemoval) ?? 0.5,
      saturation: num(p.saturation) ?? 1.25,
      // That path always removed the gradient, and had no contrast
      gradient: true,
      contrast: 1,
    },
    complete: true,
    processedAt,
  };
}

const DIALOG_METHODS = ["statistical", "arcsinh", "log"] as const;

/** The processing dialog's start: the last run, if the dialog made it or could have. */
export function dialogStart(
  metadata: string | null | undefined,
): Start<DialogStart> | null {
  const processing = storedProcessing(metadata);
  if (!processing) return null;
  const processedAt = processing.processed_at ?? null;

  const recipe = parseRecipe(processing.recipe);
  if (recipe) {
    const on = recipe.steps.filter((s) => s.enabled);
    const tone = on.find((s) => s.op === "stretch");
    if (!tone || tone.op !== "stretch") return null;
    const a = tone.algorithm;
    let stretchFactor: number;
    if (a.method === "statistical") stretchFactor = a.targetMedian;
    else if (a.method === "arcsinh" || a.method === "log")
      stretchFactor = a.factor;
    else return null;
    const denoise = on.find((s) => s.op === "denoise");
    const contrast = on.find((s) => s.op === "contrast");
    return {
      values: {
        stretchMethod: a.method,
        stretchFactor,
        backgroundRemoval: on.some((s) => s.op === "gradient"),
        starReduction: on.some((s) => s.op === "starReduction"),
        colorCalibration: on.some((s) => s.op === "colorCalibrate"),
        // The inverse of the daemon's strength-to-threshold map (2 + 3 × strength)
        noiseReduction:
          denoise?.op === "denoise"
            ? Math.min(1, Math.max(0, (denoise.threshold - 2) / 3))
            : 0,
        contrast: contrast?.op === "contrast" ? contrast.amount : 1,
        protectHighlights: tone.shoulder !== undefined,
      },
      // The dialog always adds the pipeline's default green removal and
      // saturation; a recipe with other amounts there has something it
      // cannot show
      complete:
        onlyOps(recipe.steps, [
          "gradient",
          "colorCalibrate",
          "stretch",
          "denoise",
          "contrast",
          "starReduction",
          "greenRemoval",
          "saturation",
        ]) &&
        on.every(
          (s) =>
            (s.op !== "greenRemoval" || s.amount === 0.5) &&
            (s.op !== "saturation" || s.amount === 1.25),
        ) &&
        recipe.autocrop &&
        !recipe.linkedNormalization,
      processedAt,
    };
  }

  const p = processing.params;
  if (!p) return null;
  const method = DIALOG_METHODS.find((m) => m === p.stretchMethod);
  const stretchFactor = num(p.stretchFactor);
  if (!method || stretchFactor === null || stretchFactor <= 0) return null;
  return {
    values: {
      stretchMethod: method,
      stretchFactor,
      backgroundRemoval: p.backgroundRemoval === true,
      starReduction: p.starReduction === true,
      colorCalibration: p.colorCalibration === true,
      noiseReduction: num(p.noiseReduction) ?? 0,
      contrast: num(p.contrast) ?? 1,
      protectHighlights: num(p.shoulder) !== null,
    },
    complete: true,
    processedAt,
  };
}

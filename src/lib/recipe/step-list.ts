/**
 * The live stretch editor's recipe, as a list of steps: no React.
 *
 * The editor has controls for one shape of recipe: gradient removal (a
 * switch), a stretch (linked, or a view with curves and a stretch per
 * channel), green removal, saturation and contrast. That is also exactly
 * what its canvas draws. A stored recipe can hold more: a `denoise` after
 * the stretch, colour calibration before it, a step switched off. This
 * module splits a recipe into the part the editor's controls own and the
 * steps it only carries, and puts the two back together for Apply, so that
 * opening an image and applying no longer drops what the editor cannot show.
 *
 * `recipeFromList` for the editor's own shape is the recipe the daemon
 * builds from the same numbers (`processing::stretch_recipe`,
 * `view_recipe`); `live-recipes.json`, written by a Rust test, pins that.
 */
import type { View } from "stretchinator";
import { hasCurves } from "@/lib/stretch/view-state";
import {
  parseRecipe,
  storedRecipe,
  stretchStart,
  type Recipe,
  type RecipeStep,
  type StepOp,
  type StretchStart,
} from "./recipe";

/** The steps the editor carries around its own, and the recipe's settings. */
export interface StepList {
  name?: string;
  autocrop: boolean;
  linkedNormalization: boolean;
  /** Steps before the stretch, as stored. A `gradient` step here is the
   *  editor's gradient switch: its numbers are kept, `enabled` is the
   *  switch's. */
  before: RecipeStep[];
  /** Whether the stored stretch was a `view` step. A view is sent again as
   *  a view, even one the plain sliders could say. */
  storedAsView: boolean;
  shadowRule: "quietest" | "noisiest";
  /** Steps after the stretch that the editor has no control for (or that
   *  sit where its controls cannot put them), as stored. */
  after: RecipeStep[];
}

/** What the editor's controls hold when Apply is pressed. */
export interface EditorValues {
  bgPercent: number;
  sigma: number;
  /** The editor's view: the stretch per channel, curves, green removal and
   *  saturation. */
  view: View;
  gradient: boolean;
  contrast: number;
}

/** The list of a fresh editor: gradient removal and nothing else to carry. */
export function defaultList(): StepList {
  return {
    name: "Live stretch",
    autocrop: true,
    linkedNormalization: false,
    before: [{ op: "gradient", order: 2, sigma: 2.5, enabled: true }],
    storedAsView: false,
    shadowRule: "quietest",
    after: [],
  };
}

/** Where the editor opens, and the list it carries. */
export interface ListStart {
  values: StretchStart;
  list: StepList;
}

/**
 * Splits a stored recipe. Null when its stretch is not one this editor can
 * edit (arcsinh, log, an unlinked MTF `stretch` step, ...): the editor then
 * opens on its defaults, as before.
 */
export function listFromRecipe(recipe: Recipe): ListStart | null {
  const at = recipe.steps.findIndex(
    (s) => s.enabled && (s.op === "stretch" || s.op === "view"),
  );
  if (at < 0) return null;
  const tone = recipe.steps[at];
  const before = recipe.steps.slice(0, at);
  let after = recipe.steps.slice(at + 1);
  const gradient = before.some((s) => s.op === "gradient" && s.enabled);

  // The steps right after the stretch that the editor's sliders are: in the
  // order its canvas draws them, each at most once, switched on
  const fold = (op: "greenRemoval" | "saturation" | "contrast") => {
    const next = after[0];
    if (!next || next.op !== op || !next.enabled) return null;
    after = after.slice(1);
    return next.amount;
  };

  const base = {
    name: recipe.name,
    autocrop: recipe.autocrop,
    linkedNormalization: recipe.linkedNormalization,
    before,
  };
  if (tone.op === "view") {
    // Green removal and saturation are inside a view
    const contrast = fold("contrast") ?? 1;
    return {
      values: {
        bgPercent: tone.view.background,
        sigma: tone.sigma,
        greenRemoval: tone.view.greenRemoval,
        saturation: tone.view.saturation,
        view: tone.view,
        gradient,
        contrast,
      },
      list: {
        ...base,
        storedAsView: true,
        shadowRule: tone.shadowRule,
        after,
      },
    };
  }
  if (tone.op !== "stretch") return null;
  const a = tone.algorithm;
  if (a.method !== "mtf" || !a.linked) return null;
  // No step means the step's no-op value, which is what the slider shows
  const greenRemoval = fold("greenRemoval") ?? 0;
  const saturation = fold("saturation") ?? 1;
  const contrast = fold("contrast") ?? 1;
  return {
    values: {
      bgPercent: a.bgPercent,
      sigma: a.sigma,
      greenRemoval,
      saturation,
      gradient,
      contrast,
    },
    list: {
      ...base,
      storedAsView: false,
      shadowRule: tone.shadowRule,
      after,
    },
  };
}

/**
 * The editor's start from an image's metadata: the stored recipe's, or, for
 * a run made before recipes were stored, the flat summary with nothing to
 * carry. Null when there is no last run this editor can open on.
 */
export function listStart(
  metadata: string | null | undefined,
): (ListStart & { processedAt: string | null }) | null {
  const legacy = stretchStart(metadata);
  const recipe = storedRecipe(metadata);
  if (recipe) {
    const start = listFromRecipe(recipe);
    return start
      ? { ...start, processedAt: legacy?.processedAt ?? null }
      : null;
  }
  return legacy
    ? {
        values: legacy.values,
        list: defaultList(),
        processedAt: legacy.processedAt,
      }
    : null;
}

/** Whether the four sliders say the whole stretch: linked, no curves. */
const isPlain = (view: View) => view.linked && !hasCurves(view);

/** The steps before the stretch, with the gradient switch applied. */
function beforeSteps(list: StepList, gradient: boolean): RecipeStep[] {
  if (list.before.some((s) => s.op === "gradient")) {
    // Every gradient step follows the switch; there is normally one
    return list.before.map((s) =>
      s.op === "gradient" ? { ...s, enabled: gradient } : s,
    );
  }
  if (!gradient) return list.before;
  // None stored and the switch is on: it goes first, or right after star
  // white balance, which has to stay the first step
  const step: RecipeStep = {
    op: "gradient",
    order: 2,
    sigma: 2.5,
    enabled: true,
  };
  const head = list.before[0]?.op === "whiteBalanceStars" ? 1 : 0;
  return [...list.before.slice(0, head), step, ...list.before.slice(head)];
}

/** The steps the editor's own controls make, from the stretch on. */
function editorSteps(list: StepList, values: EditorValues): RecipeStep[] {
  const steps: RecipeStep[] = [];
  const { view } = values;
  if (list.storedAsView || !isPlain(view)) {
    steps.push({
      op: "view",
      // The editor's slider is the authority on where the background goes
      view: { ...view, background: values.bgPercent },
      sigma: values.sigma,
      shadowRule: list.shadowRule,
      enabled: true,
    });
  } else {
    steps.push({
      op: "stretch",
      algorithm: {
        method: "mtf",
        bgPercent: values.bgPercent,
        sigma: values.sigma,
        linked: true,
      },
      shadowRule: list.shadowRule,
      enabled: true,
    });
    // As the library does: no step at the value that does nothing
    if (view.greenRemoval > 0) {
      steps.push({
        op: "greenRemoval",
        amount: view.greenRemoval,
        enabled: true,
      });
    }
    if (view.saturation !== 1) {
      steps.push({ op: "saturation", amount: view.saturation, enabled: true });
    }
  }
  if (values.contrast > 1) {
    steps.push({ op: "contrast", amount: values.contrast, enabled: true });
  }
  return steps;
}

/** The recipe Apply sends: the carried steps around the editor's own. */
export function recipeFromList(list: StepList, values: EditorValues): Recipe {
  const recipe = {
    version: 1 as const,
    ...(list.name === undefined ? {} : { name: list.name }),
    autocrop: list.autocrop,
    linkedNormalization: list.linkedNormalization,
    steps: [
      ...beforeSteps(list, values.gradient),
      ...editorSteps(list, values),
      ...list.after,
    ],
  };
  // Through the schema: what leaves here is a recipe the route accepts, or
  // this throws where the mistake is
  const parsed = parseRecipe(recipe);
  if (!parsed) throw new Error("the editor made an invalid recipe");
  return parsed;
}

/** One row of the list as the editor shows it. */
export interface StepRow {
  group: "before" | "stretch" | "after";
  op: StepOp;
  label: string;
  /** The step's numbers, in words. */
  detail: string;
  enabled: boolean;
  /** Whether the editor's canvas draws this step. */
  previewed: boolean;
  /** Whether one of the editor's own controls sets it. */
  editable: boolean;
}

const LABELS: Record<StepOp, string> = {
  whiteBalanceStars: "White balance from stars",
  gradient: "Remove gradient",
  colorCalibrate: "Colour calibration",
  stretch: "Stretch",
  view: "Stretch",
  denoise: "Noise reduction",
  contrast: "Contrast",
  starReduction: "Star reduction",
  greenRemoval: "Green removal (SCNR)",
  saturation: "Saturation",
  curve: "Curve",
};

const percent = (v: number) => `${Math.round(v * 100)}%`;

function detail(step: RecipeStep): string {
  switch (step.op) {
    case "gradient":
      return `order ${step.order}, ${step.sigma}σ`;
    case "stretch": {
      const a = step.algorithm;
      return a.method === "mtf"
        ? `linked, background ${percent(a.bgPercent)}, shadows ${a.sigma}σ`
        : a.method;
    }
    case "view": {
      const v = step.view;
      const parts = [
        v.linked
          ? `linked, background ${percent(v.background)}, shadows ${step.sigma}σ`
          : "per channel",
      ];
      if (hasCurves(v as View)) parts.push("curves");
      if (v.greenRemoval > 0) parts.push(`SCNR ${percent(v.greenRemoval)}`);
      if (v.saturation !== 1)
        parts.push(`saturation ${v.saturation.toFixed(2)}`);
      return parts.join(", ");
    }
    case "denoise":
      return `${step.scales} scales, threshold ${step.threshold}, ${step.mode}`;
    case "contrast":
      return step.amount.toFixed(2);
    case "starReduction":
      return `threshold ${step.threshold}`;
    case "greenRemoval":
      return percent(step.amount);
    case "saturation":
      return step.amount.toFixed(2);
    case "curve":
      return `${step.points.length} points`;
    case "whiteBalanceStars":
    case "colorCalibrate":
      return "";
  }
}

/**
 * The recipe as rows, in order, for showing. The payload the canvas draws
 * was made with gradient removal and nothing else before the stretch, so
 * any other step before the stretch is not in the preview; after the
 * stretch, only the editor's own steps are.
 */
export function rows(list: StepList, values: EditorValues): StepRow[] {
  const row = (
    group: StepRow["group"],
    step: RecipeStep,
    own: boolean,
  ): StepRow => ({
    group,
    op: step.op,
    label: LABELS[step.op],
    detail: detail(step),
    enabled: step.enabled,
    // A switched-off step is not in the picture either way; do not flag it
    previewed: own || !step.enabled,
    editable: own,
  });
  return [
    ...beforeSteps(list, values.gradient).map((s) =>
      row("before", s, s.op === "gradient"),
    ),
    ...editorSteps(list, values).map((s) =>
      row(s.op === "stretch" || s.op === "view" ? "stretch" : "after", s, true),
    ),
    ...list.after.map((s) => row("after", s, false)),
  ];
}

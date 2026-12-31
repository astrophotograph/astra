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
  MAX_RECIPE_STEPS,
  parseRecipe,
  stepSchema,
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
   *  switch's. The same goes for a `colorCalibrate` step and the
   *  calibration switch, when the editor owns it (`ownsCalibrate`). */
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
  /** The colour-calibration switch. It says something only while the
   *  editor owns the step (`ownsCalibrate`). */
  calibrate: boolean;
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
  /** `calibrate`: whether that run calibrated colour, where the editor's
   *  switch can say so. */
  values: StretchStart & { calibrate: boolean };
  list: StepList;
}

/**
 * Whether the calibration switch owns the recipe's `colorCalibrate` step.
 * The preview's payload is gradient removal, then calibration; a recipe
 * that calibrates before a gradient step, or twice, is not that, so its
 * steps are carried as they are and marked as missing from the preview.
 */
export function ownsCalibrate(list: Pick<StepList, "before">): boolean {
  const at = list.before
    .map((s, i) => (s.op === "colorCalibrate" ? i : -1))
    .filter((i) => i >= 0);
  if (at.length === 0) return true;
  if (at.length > 1) return false;
  return !list.before.slice(at[0] + 1).some((s) => s.op === "gradient");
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
  const calibrate =
    ownsCalibrate({ before }) &&
    before.some((s) => s.op === "colorCalibrate" && s.enabled);

  // The steps right after the stretch that the editor's sliders are: in the
  // order its canvas draws them, each at most once, switched on
  // The editor's contrast keeps highlights exactly when its stretch
  // protects them; a contrast step that does otherwise is not the slider's
  const keeps =
    (tone.op === "view"
      ? tone.view.shoulder
      : tone.op === "stretch"
        ? tone.shoulder
        : undefined) !== undefined;
  const fold = (op: "greenRemoval" | "saturation" | "contrast") => {
    const next = after[0];
    if (!next || next.op !== op || !next.enabled) return null;
    if (next.op === "contrast" && !!next.keepHighlights !== keeps) return null;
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
        shoulder: tone.view.shoulder,
        gradient,
        calibrate,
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
      shoulder: tone.shoulder,
      gradient,
      calibrate,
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
        values: { ...legacy.values, calibrate: false },
        list: defaultList(),
        processedAt: legacy.processedAt,
      }
    : null;
}

/** Whether the four sliders say the whole stretch: linked, no curves, no
 *  highlight protection (a view carries that, as `shoulder`). */
const isPlain = (view: View) =>
  view.linked && !hasCurves(view) && view.shoulder === undefined;

/** A step before the stretch as the recipe has it, and where it is from. */
interface BeforeItem {
  step: RecipeStep;
  /** The switch that owns it, when one does. */
  owner: "gradient" | "calibrate" | null;
  /** Its index in `list.before`; null for a step a switch added. */
  stored: number | null;
}

/** The steps before the stretch, with the editor's two switches applied. */
function beforeItems(
  list: StepList,
  values: Pick<EditorValues, "gradient" | "calibrate">,
): BeforeItem[] {
  const owned = ownsCalibrate(list);
  const items: BeforeItem[] = list.before.map((step, stored) => {
    // Every gradient step follows the switch; there is normally one
    if (step.op === "gradient") {
      return {
        step: { ...step, enabled: values.gradient },
        owner: "gradient",
        stored,
      };
    }
    if (step.op === "colorCalibrate" && owned) {
      return {
        step: { ...step, enabled: values.calibrate },
        owner: "calibrate",
        stored,
      };
    }
    return { step, owner: null, stored };
  });
  if (values.gradient && !items.some((i) => i.owner === "gradient")) {
    // None stored and the switch is on: it goes first, or right after star
    // white balance, which has to stay the first step
    const head = items[0]?.step.op === "whiteBalanceStars" ? 1 : 0;
    items.splice(head, 0, {
      step: { op: "gradient", order: 2, sigma: 2.5, enabled: true },
      owner: "gradient",
      stored: null,
    });
  }
  if (
    owned &&
    values.calibrate &&
    !items.some((i) => i.owner === "calibrate")
  ) {
    // After the gradient steps, as the payload has it; with none, where a
    // gradient step would go
    const last = items.map((i) => i.owner).lastIndexOf("gradient");
    const head = items[0]?.step.op === "whiteBalanceStars" ? 1 : 0;
    items.splice(last >= 0 ? last + 1 : head, 0, {
      step: { op: "colorCalibrate", enabled: true },
      owner: "calibrate",
      stored: null,
    });
  }
  return items;
}

const beforeSteps = (
  list: StepList,
  values: Pick<EditorValues, "gradient" | "calibrate">,
): RecipeStep[] => beforeItems(list, values).map((i) => i.step);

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
    steps.push({
      op: "contrast",
      amount: values.contrast,
      // Over protected highlights, contrast compresses the bright end: the
      // plain step would clip what the stretch kept, and the canvas draws
      // it this way too
      ...(view.shoulder !== undefined ? { keepHighlights: true } : {}),
      enabled: true,
    });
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
      ...beforeSteps(list, values),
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

/** One row of the list as the editor shows it. Row `i` is step `i` of the
 *  recipe Apply sends, which is also how the route names a step at fault. */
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
  /** The step itself, for a form over its numbers. */
  step: RecipeStep;
  /** What the list lets the user do with this row. */
  can: {
    toggle: boolean;
    remove: boolean;
    up: boolean;
    down: boolean;
  };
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
      const text =
        a.method === "mtf"
          ? `linked, background ${percent(a.bgPercent)}, shadows ${a.sigma}σ`
          : a.method;
      return step.shoulder === undefined
        ? text
        : `${text}, highlights from ${percent(step.shoulder)}`;
    }
    case "view": {
      const v = step.view;
      const parts = [
        v.linked
          ? `linked, background ${percent(v.background)}, shadows ${step.sigma}σ`
          : "per channel",
      ];
      if (hasCurves(v as View)) parts.push("curves");
      if (v.shoulder !== undefined)
        parts.push(`highlights from ${percent(v.shoulder)}`);
      if (v.greenRemoval > 0) parts.push(`SCNR ${percent(v.greenRemoval)}`);
      if (v.saturation !== 1)
        parts.push(`saturation ${v.saturation.toFixed(2)}`);
      return parts.join(", ");
    }
    case "denoise":
      return `${step.scales} scales, threshold ${step.threshold}, ${step.mode}`;
    case "contrast":
      return step.keepHighlights
        ? `${step.amount.toFixed(2)}, keeps highlights`
        : step.amount.toFixed(2);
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
 * was made with the steps the editor's two switches own, gradient removal
 * and colour calibration, so any other step before the stretch is not in
 * the preview; after the stretch, only the editor's own steps are.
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
    step,
    can: { toggle: false, remove: false, up: false, down: false },
  });
  const all = [
    ...beforeItems(list, values).map((i) =>
      row("before", i.step, i.owner !== null),
    ),
    ...editorSteps(list, values).map((s) =>
      row(s.op === "stretch" || s.op === "view" ? "stretch" : "after", s, true),
    ),
    ...list.after.map((s) => row("after", s, false)),
  ];
  const firstAfter = all.findIndex((r) => r.group === "after");
  return all.map((r, i) => ({
    ...r,
    can:
      r.group === "after"
        ? {
            toggle: true,
            remove: true,
            up: i > firstAfter,
            down: i < all.length - 1,
          }
        : {
            // Star white balance is for raw frames and has to stay first:
            // shown, not touched. The stretch is the one step a recipe
            // cannot be without
            toggle: r.group === "before" && r.op !== "whiteBalanceStars",
            remove: false,
            up: false,
            down: false,
          },
  }));
}

// ── editing the list ────────────────────────────────────────────────────

/** The steps that can be added after the stretch. */
export const ADDABLE = [
  "denoise",
  "starReduction",
  "curve",
  "contrast",
  "saturation",
  "greenRemoval",
] as const;
export type AddableOp = (typeof ADDABLE)[number];

/** The label a step goes by in the list. */
export const stepLabel = (op: StepOp): string => LABELS[op];

/**
 * A step as it is added: processinator's defaults where the format has
 * them, and for the three that are one required number, a value that does
 * something visible.
 */
function fresh(op: AddableOp): RecipeStep {
  switch (op) {
    case "denoise":
      return stepSchema.parse({ op });
    case "starReduction":
      return stepSchema.parse({ op });
    case "curve":
      return {
        op,
        points: [
          [0, 0],
          [1, 1],
        ],
        enabled: true,
      };
    case "contrast":
      return { op, amount: 1.2, enabled: true };
    case "saturation":
      return { op, amount: 1.25, enabled: true };
    case "greenRemoval":
      return { op, amount: 0.5, enabled: true };
  }
}

/**
 * The list after an edit, and what the editor's own controls now hold: an
 * edit can hand a step to a slider or take it from one. Switching the
 * contrast row off, for one, leaves a switched-off `contrast` step in the
 * carried steps and the slider at 1.
 */
export interface ListEdit {
  list: StepList;
  gradient: boolean;
  calibrate: boolean;
  greenRemoval: number;
  saturation: number;
  contrast: number;
}

/** Where row `index` sits. */
type Place =
  | { group: "before"; at: number }
  | { group: "stretch" }
  | { group: "after"; at: number };

function place(list: StepList, values: EditorValues, index: number): Place {
  const before = beforeSteps(list, values).length;
  if (index < before) return { group: "before", at: index };
  if (index === before) return { group: "stretch" };
  return { group: "after", at: index - before - 1 };
}

/** Everything after the stretch, in order: the sliders' steps, then the
 *  carried ones. */
const afterSteps = (list: StepList, values: EditorValues): RecipeStep[] => [
  ...editorSteps(list, values).slice(1),
  ...list.after,
];

/**
 * Splits the steps after the stretch again into the sliders' and the
 * carried, by the rule `listFromRecipe` reads a stored recipe with: the
 * steps right after the stretch, in the order the canvas draws them, each
 * at most once and switched on, are the sliders; a slider without a step
 * goes to the value that does nothing.
 */
function resplit(
  list: StepList,
  values: EditorValues,
  steps: RecipeStep[],
): ListEdit {
  let after = steps;
  const keeps = values.view.shoulder !== undefined;
  const fold = (op: "greenRemoval" | "saturation" | "contrast") => {
    const next = after[0];
    if (!next || next.op !== op || !next.enabled) return null;
    if (next.op === "contrast" && !!next.keepHighlights !== keeps) return null;
    after = after.slice(1);
    return next.amount;
  };
  // Inside a view, green removal and saturation are the view's own numbers
  // and no step of theirs is the slider's
  const inView = list.storedAsView || !isPlain(values.view);
  const greenRemoval = inView
    ? values.view.greenRemoval
    : (fold("greenRemoval") ?? 0);
  const saturation = inView
    ? values.view.saturation
    : (fold("saturation") ?? 1);
  const contrast = fold("contrast") ?? 1;
  return {
    list: { ...list, after },
    gradient: values.gradient,
    calibrate: values.calibrate,
    greenRemoval,
    saturation,
    contrast,
  };
}

/** How many steps the recipe would have with these after the stretch. */
const countWith = (
  list: StepList,
  values: EditorValues,
  after: RecipeStep[],
): number => beforeSteps(list, values).length + 1 + after.length;

/**
 * Switches row `index` on or off. Null when that row cannot be switched:
 * the stretch, and star white balance.
 */
export function toggleStep(
  list: StepList,
  values: EditorValues,
  index: number,
): ListEdit | null {
  const at = place(list, values, index);
  const same = {
    gradient: values.gradient,
    calibrate: values.calibrate,
    greenRemoval: values.view.greenRemoval,
    saturation: values.view.saturation,
    contrast: values.contrast,
  };
  if (at.group === "stretch") return null;
  if (at.group === "before") {
    const item = beforeItems(list, values)[at.at];
    // The rows the switches own are the switches
    if (item.owner === "gradient")
      return { ...same, list, gradient: !values.gradient };
    if (item.owner === "calibrate")
      return { ...same, list, calibrate: !values.calibrate };
    if (item.stored === null || item.step.op === "whiteBalanceStars")
      return null;
    const before = list.before.map((s, i) =>
      i === item.stored ? { ...s, enabled: !s.enabled } : s,
    );
    return { ...same, list: { ...list, before } };
  }
  const steps = afterSteps(list, values);
  if (!steps[at.at]) return null;
  return resplit(
    list,
    values,
    steps.map((s, i) => (i === at.at ? { ...s, enabled: !s.enabled } : s)),
  );
}

/** Takes row `index` out. Null unless it is a step after the stretch. */
export function removeStep(
  list: StepList,
  values: EditorValues,
  index: number,
): ListEdit | null {
  const at = place(list, values, index);
  if (at.group !== "after") return null;
  const steps = afterSteps(list, values);
  if (!steps[at.at]) return null;
  return resplit(
    list,
    values,
    steps.filter((_, i) => i !== at.at),
  );
}

/**
 * Adds a step at the end. Null when the recipe is full
 * (`MAX_RECIPE_STEPS`, switched-off steps counted).
 */
export function addStep(
  list: StepList,
  values: EditorValues,
  op: AddableOp,
): ListEdit | null {
  const steps = [...afterSteps(list, values), fresh(op)];
  if (countWith(list, values, steps) > MAX_RECIPE_STEPS) return null;
  return resplit(list, values, steps);
}

/**
 * Moves row `index` one place up (-1) or down (+1). Null when that would
 * take it out of the steps after the stretch, or the row is not one of
 * them: an order the format refuses cannot be made here.
 */
export function moveStep(
  list: StepList,
  values: EditorValues,
  index: number,
  by: -1 | 1,
): ListEdit | null {
  const at = place(list, values, index);
  if (at.group !== "after") return null;
  const steps = afterSteps(list, values);
  const to = at.at + by;
  if (!steps[at.at] || to < 0 || to >= steps.length) return null;
  const moved = [...steps];
  [moved[at.at], moved[to]] = [moved[to], moved[at.at]];
  return resplit(list, values, moved);
}

/**
 * Sets numbers of row `index`, a step after the stretch. Null when the
 * step would no longer be one the format accepts (a number out of range, a
 * curve with two points at one x): the control keeps what it had.
 */
export function setStepParams(
  list: StepList,
  values: EditorValues,
  index: number,
  patch: Record<string, unknown>,
): ListEdit | null {
  const at = place(list, values, index);
  if (at.group !== "after") return null;
  const steps = afterSteps(list, values);
  const step = steps[at.at];
  if (!step || "op" in patch || "enabled" in patch) return null;
  const parsed = stepSchema.safeParse({ ...step, ...patch });
  if (!parsed.success) return null;
  return resplit(
    list,
    values,
    steps.map((s, i) => (i === at.at ? parsed.data : s)),
  );
}

/**
 * Why the editor's recipe cannot be sent, in words, or null when it can.
 * The edits above keep the list valid; what is left is the count, which a
 * slider can push past the limit by making one more step.
 */
export function recipeProblem(
  list: StepList,
  values: EditorValues,
): string | null {
  const count = countWith(list, values, afterSteps(list, values));
  if (count > MAX_RECIPE_STEPS) {
    return `A recipe holds at most ${MAX_RECIPE_STEPS} steps; this one has ${count}. Remove a step.`;
  }
  try {
    recipeFromList(list, values);
    return null;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
}

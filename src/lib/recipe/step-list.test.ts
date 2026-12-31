import { describe, expect, it } from "vitest";
import type { View } from "stretchinator";
import live from "./live-recipes.json";
import { recipeSchema, type Recipe } from "./recipe";
import {
  addStep,
  defaultList,
  listFromRecipe,
  listStart,
  moveStep,
  ownsCalibrate,
  recipeFromList,
  recipeProblem,
  removeStep,
  rows,
  setStepParams,
  toggleStep,
  type EditorValues,
  type ListEdit,
  type StepList,
} from "./step-list";

const ID: [number, number][] = [
  [0, 0],
  [1, 1],
];

/** The view the editor holds for a plain linked stretch: no curves. */
function plainView(greenRemoval: number, saturation: number): View {
  return {
    channels: ["R", "G", "B"].map((id, c) => ({
      id,
      enabled: true,
      color: [0, 1, 2].map((k) => (k === c ? 1 : 0)) as [
        number,
        number,
        number,
      ],
      auto: false,
      black: 0.01,
      white: 0.9,
      mid: 0.2,
      curve: ID,
    })),
    linked: true,
    master: ID,
    saturation,
    greenRemoval,
    background: 0.15,
  };
}

/** The editor's values after opening on `recipe` and touching nothing. */
function untouched(recipe: Recipe): {
  list: ReturnType<typeof defaultList>;
  values: EditorValues;
} {
  const start = listFromRecipe(recipe);
  if (!start) throw new Error("not a recipe the editor opens on");
  const v = start.values;
  return {
    list: start.list,
    values: {
      bgPercent: v.bgPercent,
      sigma: v.sigma,
      view: (v.view as View) ?? plainView(v.greenRemoval, v.saturation),
      gradient: v.gradient,
      calibrate: v.calibrate,
      contrast: v.contrast,
    },
  };
}

const stretch = (bgPercent = 0.2, sigma = 2.5) => ({
  op: "stretch",
  algorithm: { method: "mtf", bgPercent, sigma, linked: true },
});
const recipe = (steps: unknown[], extra: object = {}) =>
  recipeSchema.parse({ version: 1, steps, ...extra });

describe("recipeFromList makes the daemon's recipes", () => {
  it.each(live.map((c) => [c.name, c] as const))("%s", (_name, c) => {
    const values: EditorValues = {
      bgPercent: c.bgPercent,
      sigma: c.sigma,
      view: (c.view as View | null) ?? plainView(c.greenRemoval, c.saturation),
      gradient: c.gradient,
      calibrate: false,
      contrast: c.contrast,
    };
    expect(recipeFromList(defaultList(), values)).toEqual(
      recipeSchema.parse(c.recipe),
    );
  });

  it("carries highlight protection in a view, though nothing else needs one", () => {
    const protectedView = { ...plainView(0.5, 1.25), shoulder: 0.85 };
    const made = recipeFromList(defaultList(), {
      bgPercent: 0.15,
      sigma: 3,
      view: protectedView,
      gradient: true,
      calibrate: false,
      contrast: 1,
    });
    const tone = made.steps.find((s) => s.op === "view");
    expect(tone?.op === "view" && tone.view.shoulder).toBe(0.85);
    expect(made.steps.some((s) => s.op === "stretch")).toBe(false);
    // and the list says so
    const row = rows(defaultList(), {
      bgPercent: 0.15,
      sigma: 3,
      view: protectedView,
      gradient: true,
      calibrate: false,
      contrast: 1,
    }).find((r) => r.step.op === "view");
    expect(row?.detail).toContain("highlights from 85%");
    // The fixture the daemon's builders make has the case too
    expect(
      live.some((c) => (c.view as { shoulder?: number } | null)?.shoulder),
    ).toBe(true);
  });

  it("makes contrast keep highlights over a protected stretch, and only there", () => {
    const values = (shoulder?: number): EditorValues => ({
      bgPercent: 0.15,
      sigma: 3,
      view: { ...plainView(0.5, 1.25), ...(shoulder ? { shoulder } : {}) },
      gradient: true,
      calibrate: false,
      contrast: 1.4,
    });
    const contrastOf = (r: Recipe) => r.steps.find((s) => s.op === "contrast");
    expect(contrastOf(recipeFromList(defaultList(), values()))).toEqual({
      op: "contrast",
      amount: 1.4,
      enabled: true,
    });
    const kept = recipeFromList(defaultList(), values(0.85));
    expect(contrastOf(kept)).toEqual({
      op: "contrast",
      amount: 1.4,
      keepHighlights: true,
      enabled: true,
    });
    // Opened again, that step is the slider's: nothing is carried
    const again = listFromRecipe(kept);
    expect(again?.values.contrast).toBe(1.4);
    expect(again?.list.after).toEqual([]);
    expect(
      rows(defaultList(), values(0.85)).find((r) => r.step.op === "contrast")
        ?.detail,
    ).toBe("1.40, keeps highlights");
  });

  it("carries a contrast step that does not do what the editor's would", () => {
    // A plain (clipping) contrast after a protected stretch: not the slider's
    const start = listFromRecipe(
      recipe([
        { op: "gradient" },
        { ...stretch(), shoulder: 0.85 },
        { op: "contrast", amount: 1.4 },
      ]),
    );
    expect(start?.values.contrast).toBe(1);
    expect(start?.list.after).toHaveLength(1);
    expect(start?.list.after[0].op).toBe("contrast");
  });

  it("opens on a plain stretch step's shoulder", () => {
    const start = listFromRecipe(
      recipe([{ op: "gradient" }, { ...stretch(), shoulder: 0.9 }]),
    );
    expect(start?.values.shoulder).toBe(0.9);
    expect(
      listFromRecipe(recipe([{ op: "gradient" }, stretch()]))?.values.shoulder,
    ).toBeUndefined();
  });

  it("has plain, view, gradient-off and contrast cases", () => {
    expect(live.some((c) => c.view === null)).toBe(true);
    expect(live.some((c) => c.view !== null)).toBe(true);
    expect(live.some((c) => !c.gradient)).toBe(true);
    expect(live.some((c) => c.contrast > 1)).toBe(true);
  });
});

describe("opening on a recipe and applying, untouched, gives it back", () => {
  it.each(live.map((c) => [c.name, c.recipe] as const))("%s", (_name, r) => {
    const stored = recipeSchema.parse(r);
    const { list, values } = untouched(stored);
    expect(recipeFromList(list, values)).toEqual(stored);
  });

  it("keeps steps the editor has no control for", () => {
    const stored = recipe(
      [
        { op: "gradient", order: 3, sigma: 2 },
        { op: "colorCalibrate" },
        { ...stretch(), shadowRule: "noisiest" },
        { op: "greenRemoval", amount: 0.3 },
        { op: "saturation", amount: 1.4 },
        { op: "denoise", scales: 5 },
        { op: "starReduction", enabled: false },
        {
          op: "curve",
          points: [
            [0, 0],
            [0.5, 0.6],
            [1, 1],
          ],
        },
      ],
      { name: "Mine", autocrop: false, linkedNormalization: true },
    );
    const { list, values } = untouched(stored);
    expect(values.view.greenRemoval).toBe(0.3);
    expect(values.view.saturation).toBe(1.4);
    expect(list.before.map((s) => s.op)).toEqual([
      "gradient",
      "colorCalibrate",
    ]);
    expect(list.after.map((s) => s.op)).toEqual([
      "denoise",
      "starReduction",
      "curve",
    ]);
    expect(list.shadowRule).toBe("noisiest");
    expect(recipeFromList(list, values)).toEqual(stored);
  });

  it("keeps contrast where the batch pipeline put it, and what follows", () => {
    // Recipe::from_config: contrast right after the stretch
    const stored = recipe([
      { op: "gradient" },
      stretch(),
      { op: "contrast", amount: 1.3 },
      { op: "greenRemoval", amount: 0.5 },
      { op: "saturation", amount: 1.25 },
    ]);
    const { list, values } = untouched(stored);
    expect(values.contrast).toBe(1.3);
    // Green removal and saturation come after it there, where the editor's
    // sliders cannot put them: they are carried, and the sliders read "none"
    expect(values.view.greenRemoval).toBe(0);
    expect(values.view.saturation).toBe(1);
    expect(list.after.map((s) => s.op)).toEqual(["greenRemoval", "saturation"]);
    expect(recipeFromList(list, values)).toEqual(stored);
  });

  it("keeps a view as a view, with contrast after it", () => {
    const view = { ...plainView(0.3, 1.4), background: 0.25 };
    const stored = recipe([
      { op: "gradient" },
      { op: "view", view, sigma: 2 },
      { op: "contrast", amount: 1.35 },
      { op: "denoise" },
    ]);
    const { list, values } = untouched(stored);
    expect(list.storedAsView).toBe(true);
    expect(values.contrast).toBe(1.35);
    expect(list.after.map((s) => s.op)).toEqual(["denoise"]);
    expect(recipeFromList(list, values)).toEqual(stored);
  });

  it("does not fold a switched-off slider step", () => {
    const stored = recipe([
      { op: "gradient" },
      stretch(),
      { op: "greenRemoval", amount: 0.3, enabled: false },
      { op: "saturation", amount: 1.4 },
    ]);
    const { list, values } = untouched(stored);
    expect(values.view.greenRemoval).toBe(0);
    expect(list.after.map((s) => [s.op, s.enabled])).toEqual([
      ["greenRemoval", false],
      ["saturation", true],
    ]);
    expect(recipeFromList(list, values)).toEqual(stored);
  });
});

describe("the editor's controls", () => {
  const stored = recipe([
    { op: "gradient", order: 3, sigma: 2 },
    stretch(),
    { op: "saturation", amount: 1.4 },
    { op: "denoise" },
  ]);

  it("the gradient switch keeps the step and its numbers", () => {
    const { list, values } = untouched(stored);
    const off = recipeFromList(list, { ...values, gradient: false });
    expect(off.steps[0]).toEqual({
      op: "gradient",
      order: 3,
      sigma: 2,
      enabled: false,
    });
    expect(off.steps.slice(1)).toEqual(stored.steps.slice(1));
  });

  it("switched on where the recipe had none, it goes first", () => {
    const none = recipe([{ op: "colorCalibrate" }, stretch()]);
    const { list, values } = untouched(none);
    expect(values.gradient).toBe(false);
    expect(recipeFromList(list, values)).toEqual(none);
    const on = recipeFromList(list, { ...values, gradient: true });
    expect(on.steps.map((s) => s.op)).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
    ]);
  });

  it("but after star white balance, which must stay first", () => {
    const raw = recipe([{ op: "whiteBalanceStars" }, stretch()]);
    const { list, values } = untouched(raw);
    const on = recipeFromList(list, { ...values, gradient: true });
    expect(on.steps.map((s) => s.op)).toEqual([
      "whiteBalanceStars",
      "gradient",
      "stretch",
    ]);
  });

  it("the sliders change their own steps and leave the carried ones", () => {
    const { list, values } = untouched(stored);
    const changed = recipeFromList(list, {
      ...values,
      bgPercent: 0.3,
      contrast: 1.5,
      view: { ...values.view, greenRemoval: 0.6, saturation: 1 },
    });
    expect(changed.steps.map((s) => s.op)).toEqual([
      "gradient",
      "stretch",
      "greenRemoval",
      "contrast",
      "denoise",
    ]);
    expect(changed.steps[1]).toMatchObject({
      algorithm: { bgPercent: 0.3, sigma: 2.5 },
    });
  });

  it("curves turn the stretch into a view, carried steps kept", () => {
    const { list, values } = untouched(stored);
    const master: [number, number][] = [
      [0, 0],
      [0.5, 0.6],
      [1, 1],
    ];
    const curved = recipeFromList(list, {
      ...values,
      view: { ...values.view, master },
    });
    expect(curved.steps.map((s) => s.op)).toEqual([
      "gradient",
      "view",
      "denoise",
    ]);
    const step = curved.steps[1];
    expect(step.op === "view" && step.view.saturation).toBe(1.4);
    expect(step.op === "view" && step.view.background).toBe(0.2);
  });
});

describe("what the editor cannot open on", () => {
  it.each([
    [
      "an arcsinh stretch",
      { op: "stretch", algorithm: { method: "arcsinh", factor: 0.1 } },
    ],
    [
      "an unlinked MTF stretch",
      {
        op: "stretch",
        algorithm: { method: "mtf", bgPercent: 0.2, sigma: 2, linked: false },
      },
    ],
  ])("%s", (_name, tone) => {
    expect(listFromRecipe(recipe([{ op: "gradient" }, tone]))).toBeNull();
  });
});

describe("listStart", () => {
  const meta = (processing: object) => JSON.stringify({ processing });

  it("reads the stored recipe", () => {
    const start = listStart(
      meta({
        engine: "processinator-native",
        processed_at: "2026-12-19T20:00:00Z",
        recipe: {
          version: 1,
          steps: [{ op: "gradient" }, stretch(), { op: "denoise" }],
        },
      }),
    );
    expect(start?.processedAt).toBe("2026-12-19T20:00:00Z");
    expect(start?.values.bgPercent).toBe(0.2);
    expect(start?.list.after.map((s) => s.op)).toEqual(["denoise"]);
  });

  it("falls back to the flat summary of a run made before recipes", () => {
    const start = listStart(
      meta({
        engine: "processinator-native",
        params: { stretchMethod: "mtf", bgPercent: 0.25, sigma: 2 },
      }),
    );
    expect(start?.values.bgPercent).toBe(0.25);
    expect(start?.list).toEqual(defaultList());
  });

  it("has nothing for an image never processed, or processed elsewhere", () => {
    expect(listStart(null)).toBeNull();
    expect(listStart(meta({ engine: "external" }))).toBeNull();
  });
});

describe("rows", () => {
  it("lists every step in order and says which the canvas draws", () => {
    const stored = recipe([
      { op: "gradient" },
      { op: "colorCalibrate" },
      stretch(),
      { op: "greenRemoval", amount: 0.3 },
      { op: "contrast", amount: 1.5 },
      { op: "denoise" },
      { op: "starReduction", enabled: false },
    ]);
    const { list, values } = untouched(stored);
    const got = rows(list, values).map((r) => [
      r.group,
      r.op,
      r.enabled,
      r.previewed,
      r.editable,
    ]);
    expect(got).toEqual([
      ["before", "gradient", true, true, true],
      // The calibration switch's step: in the payload the canvas draws
      ["before", "colorCalibrate", true, true, true],
      ["stretch", "stretch", true, true, true],
      ["after", "greenRemoval", true, true, true],
      ["after", "contrast", true, true, true],
      ["after", "denoise", true, false, false],
      // Off: nothing to flag
      ["after", "starReduction", false, true, false],
    ]);
  });

  it("describes a step's numbers", () => {
    const { list, values } = untouched(
      recipe([{ op: "gradient" }, stretch(0.2, 2.5), { op: "denoise" }]),
    );
    const byOp = Object.fromEntries(
      rows(list, values).map((r) => [r.op, r.detail]),
    );
    expect(byOp.gradient).toBe("order 2, 2.5σ");
    expect(byOp.stretch).toBe("linked, background 20%, shadows 2.5σ");
    expect(byOp.denoise).toBe("4 scales, threshold 3, hard");
  });
});

// ── editing ─────────────────────────────────────────────────────────────

interface Held {
  list: StepList;
  values: EditorValues;
}

/** What the editor holds after an edit: the list, and its controls set to
 *  what the edit handed them. */
function after(held: Held, edit: ListEdit | null): Held {
  if (!edit) throw new Error("the edit was refused");
  return {
    list: edit.list,
    values: {
      ...held.values,
      gradient: edit.gradient,
      calibrate: edit.calibrate,
      contrast: edit.contrast,
      view: {
        ...held.values.view,
        greenRemoval: edit.greenRemoval,
        saturation: edit.saturation,
      },
    },
  };
}

const ops = (held: Held) =>
  recipeFromList(held.list, held.values).steps.map((s) =>
    s.enabled ? s.op : `${s.op} (off)`,
  );
/** The ops of the rows the canvas does not draw. */
const unseen = (held: Held) =>
  rows(held.list, held.values)
    .filter((r) => !r.previewed)
    .map((r) => r.op);
const index = (held: Held, op: string, nth = 0) =>
  rows(held.list, held.values)
    .map((r, i) => (r.op === op ? i : -1))
    .filter((i) => i >= 0)[nth];

describe("adding a step", () => {
  const start = () =>
    untouched(
      recipe([
        { op: "gradient" },
        stretch(),
        { op: "saturation", amount: 1.4 },
      ]),
    );

  it("puts it last, with the format's defaults, and marks it", () => {
    const held = after(
      start(),
      addStep(start().list, start().values, "denoise"),
    );
    const sent = recipeFromList(held.list, held.values);
    expect(sent.steps.map((s) => s.op)).toEqual([
      "gradient",
      "stretch",
      "saturation",
      "denoise",
    ]);
    expect(sent.steps[3]).toEqual({
      op: "denoise",
      scales: 4,
      threshold: 3,
      mode: "hard",
      enabled: true,
    });
    expect(unseen(held)).toEqual(["denoise"]);
    // The slider it did not touch is where it was
    expect(held.values.view.saturation).toBe(1.4);
  });

  it("a contrast step added where the slider would put one is the slider", () => {
    const first = start();
    const held = after(first, addStep(first.list, first.values, "contrast"));
    expect(held.values.contrast).toBe(1.2);
    expect(held.list.after).toEqual([]);
    expect(unseen(held)).toEqual([]);
  });

  it("a second one is a step of its own", () => {
    let held = start();
    held = after(held, addStep(held.list, held.values, "contrast"));
    held = after(held, addStep(held.list, held.values, "denoise"));
    held = after(held, addStep(held.list, held.values, "contrast"));
    expect(ops(held)).toEqual([
      "gradient",
      "stretch",
      "saturation",
      "contrast",
      "denoise",
      "contrast",
    ]);
    expect(held.values.contrast).toBe(1.2);
    expect(unseen(held)).toEqual(["denoise", "contrast"]);
  });

  it("is refused when the recipe is full", () => {
    let held = start();
    // gradient, stretch and saturation are three of the 32
    for (let i = 0; i < 29; i++) {
      held = after(held, addStep(held.list, held.values, "denoise"));
    }
    expect(recipeFromList(held.list, held.values).steps).toHaveLength(32);
    expect(addStep(held.list, held.values, "denoise")).toBeNull();
    expect(recipeProblem(held.list, held.values)).toBeNull();
    // A slider can still make a 33rd step: Apply says so instead of sending
    const over = { ...held.values, contrast: 1.5 };
    expect(recipeProblem(held.list, over)).toMatch(/at most 32 steps/);
  });

  it("every step that can be added makes a recipe the route accepts", () => {
    for (const op of [
      "denoise",
      "starReduction",
      "curve",
      "contrast",
      "saturation",
      "greenRemoval",
    ] as const) {
      let held = start();
      held = after(held, addStep(held.list, held.values, "denoise"));
      held = after(held, addStep(held.list, held.values, op));
      expect(ops(held).at(-1)).toBe(op);
    }
  });
});

describe("switching a step off and on", () => {
  const stored = recipe([
    { op: "gradient" },
    { op: "colorCalibrate" },
    stretch(),
    { op: "saturation", amount: 1.4 },
    { op: "contrast", amount: 1.5 },
    { op: "denoise" },
  ]);

  it("a carried step keeps its place and its numbers", () => {
    const held = untouched(stored);
    const off = after(held, toggleStep(held.list, held.values, 5));
    expect(ops(off)).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
      "saturation",
      "contrast",
      "denoise (off)",
    ]);
    expect(unseen(off)).toEqual([]);
    const on = after(off, toggleStep(off.list, off.values, 5));
    expect(recipeFromList(on.list, on.values)).toEqual(stored);
  });

  it("a slider's step is kept, switched off, and the slider lets go", () => {
    const held = untouched(stored);
    const off = after(held, toggleStep(held.list, held.values, 3));
    // Saturation is off where it was; the canvas draws none, as the run will
    expect(ops(off)).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
      "saturation (off)",
      "contrast",
      "denoise",
    ]);
    expect(off.values.view.saturation).toBe(1);
    // Contrast now sits after a step the slider cannot be before
    expect(off.values.contrast).toBe(1);
    expect(unseen(off)).toEqual(["contrast", "denoise"]);
    // Back on: the same recipe, and the sliders have their steps again
    const on = after(off, toggleStep(off.list, off.values, 3));
    expect(recipeFromList(on.list, on.values)).toEqual(stored);
    expect(on.values.view.saturation).toBe(1.4);
    expect(on.values.contrast).toBe(1.5);
  });

  it("the gradient row is the gradient switch", () => {
    const held = untouched(stored);
    const off = after(held, toggleStep(held.list, held.values, 0));
    expect(off.values.gradient).toBe(false);
    expect(ops(off)[0]).toBe("gradient (off)");
  });

  it("the colour calibration row is the calibration switch", () => {
    const held = untouched(stored);
    expect(held.values.calibrate).toBe(true);
    const off = after(held, toggleStep(held.list, held.values, 1));
    expect(off.values.calibrate).toBe(false);
    // The step stays where it was, switched off, as the gradient step does
    expect(ops(off).slice(0, 3)).toEqual([
      "gradient",
      "colorCalibrate (off)",
      "stretch",
    ]);
    expect(off.list.before).toEqual(held.list.before);
    expect(unseen(off)).toEqual(["denoise"]);
  });

  it("also behind a gradient step that the switch added", () => {
    const held = untouched(recipe([{ op: "colorCalibrate" }, stretch()]));
    const withGradient = {
      ...held,
      values: { ...held.values, gradient: true },
    };
    expect(ops(withGradient)).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
    ]);
    const off = after(
      withGradient,
      toggleStep(withGradient.list, withGradient.values, 1),
    );
    expect(ops(off)).toEqual(["gradient", "colorCalibrate (off)", "stretch"]);
  });

  it("the stretch and star white balance cannot be switched", () => {
    const held = untouched(
      recipe([{ op: "whiteBalanceStars" }, { op: "gradient" }, stretch()]),
    );
    expect(toggleStep(held.list, held.values, 0)).toBeNull();
    expect(toggleStep(held.list, held.values, 2)).toBeNull();
    expect(toggleStep(held.list, held.values, 9)).toBeNull();
    const can = rows(held.list, held.values).map((r) => r.can.toggle);
    expect(can).toEqual([false, true, false]);
  });
});

describe("removing a step", () => {
  const stored = recipe([
    { op: "gradient" },
    stretch(),
    { op: "contrast", amount: 1.5 },
    { op: "denoise" },
    { op: "starReduction" },
  ]);

  it("takes a carried step out", () => {
    const held = untouched(stored);
    const gone = after(held, removeStep(held.list, held.values, 3));
    expect(ops(gone)).toEqual([
      "gradient",
      "stretch",
      "contrast",
      "starReduction",
    ]);
  });

  it("of a slider's step, puts the slider where it does nothing", () => {
    const held = untouched(stored);
    const gone = after(held, removeStep(held.list, held.values, 2));
    expect(ops(gone)).toEqual([
      "gradient",
      "stretch",
      "denoise",
      "starReduction",
    ]);
    expect(gone.values.contrast).toBe(1);
  });

  it("is refused for the stretch and for steps before it", () => {
    const held = untouched(stored);
    expect(removeStep(held.list, held.values, 0)).toBeNull();
    expect(removeStep(held.list, held.values, 1)).toBeNull();
    expect(removeStep(held.list, held.values, 5)).toBeNull();
    const can = rows(held.list, held.values).map((r) => r.can.remove);
    expect(can).toEqual([false, false, true, true, true]);
  });
});

describe("moving a step", () => {
  const stored = recipe([
    { op: "gradient" },
    stretch(),
    { op: "saturation", amount: 1.4 },
    { op: "contrast", amount: 1.5 },
    { op: "denoise" },
    { op: "starReduction" },
  ]);

  it("swaps two carried steps", () => {
    const held = untouched(stored);
    const moved = after(held, moveStep(held.list, held.values, 5, -1));
    expect(ops(moved)).toEqual([
      "gradient",
      "stretch",
      "saturation",
      "contrast",
      "starReduction",
      "denoise",
    ]);
    const back = after(moved, moveStep(moved.list, moved.values, 4, 1));
    expect(recipeFromList(back.list, back.values)).toEqual(stored);
  });

  it("contrast above saturation: the canvas still draws contrast, not the saturation after it", () => {
    const held = untouched(stored);
    const moved = after(held, moveStep(held.list, held.values, 3, -1));
    expect(ops(moved)).toEqual([
      "gradient",
      "stretch",
      "contrast",
      "saturation",
      "denoise",
      "starReduction",
    ]);
    // Contrast right after the stretch is the slider's; the saturation
    // after it is a step the canvas has no place for
    expect(moved.values.contrast).toBe(1.5);
    expect(moved.values.view.saturation).toBe(1);
    expect(unseen(moved)).toEqual(["saturation", "denoise", "starReduction"]);
    const sent = recipeFromList(moved.list, moved.values);
    expect(sent.steps[3]).toEqual({
      op: "saturation",
      amount: 1.4,
      enabled: true,
    });
    // And back: the sliders own both again
    const back = after(moved, moveStep(moved.list, moved.values, 3, -1));
    expect(recipeFromList(back.list, back.values)).toEqual(stored);
    expect(unseen(back)).toEqual(["denoise", "starReduction"]);
  });

  it("denoise above contrast: contrast becomes a step of its own", () => {
    const held = untouched(stored);
    const moved = after(held, moveStep(held.list, held.values, 4, -1));
    expect(ops(moved)).toEqual([
      "gradient",
      "stretch",
      "saturation",
      "denoise",
      "contrast",
      "starReduction",
    ]);
    expect(moved.values.contrast).toBe(1);
    expect(moved.values.view.saturation).toBe(1.4);
    expect(unseen(moved)).toEqual(["denoise", "contrast", "starReduction"]);
  });

  it("is refused across the stretch, off the end, and for rows that do not move", () => {
    const held = untouched(stored);
    // The first step after the stretch cannot go above it
    expect(moveStep(held.list, held.values, 2, -1)).toBeNull();
    // The last cannot go further
    expect(moveStep(held.list, held.values, 5, 1)).toBeNull();
    // The stretch and the steps before it stay
    expect(moveStep(held.list, held.values, 1, 1)).toBeNull();
    expect(moveStep(held.list, held.values, 0, 1)).toBeNull();
    const can = rows(held.list, held.values).map((r) => [r.can.up, r.can.down]);
    expect(can).toEqual([
      [false, false],
      [false, false],
      [false, true],
      [true, true],
      [true, true],
      [true, false],
    ]);
  });
});

describe("setting a step's numbers", () => {
  const stored = recipe([
    { op: "gradient" },
    stretch(),
    { op: "denoise" },
    { op: "contrast", amount: 1.5 },
    {
      op: "curve",
      points: [
        [0, 0],
        [1, 1],
      ],
    },
  ]);

  it("changes that step and nothing else", () => {
    const held = untouched(stored);
    const set = after(
      held,
      setStepParams(held.list, held.values, 2, { scales: 6, mode: "soft" }),
    );
    const sent = recipeFromList(set.list, set.values);
    expect(sent.steps[2]).toEqual({
      op: "denoise",
      scales: 6,
      threshold: 3,
      mode: "soft",
      enabled: true,
    });
    expect(sent.steps.filter((_, i) => i !== 2)).toEqual(
      stored.steps.filter((_, i) => i !== 2),
    );
  });

  it("sets a curve's points", () => {
    const held = untouched(stored);
    const points = [
      [0, 0],
      [0.5, 0.7],
      [1, 1],
    ];
    const set = after(
      held,
      setStepParams(held.list, held.values, 4, { points }),
    );
    expect(recipeFromList(set.list, set.values).steps[4]).toEqual({
      op: "curve",
      points,
      enabled: true,
    });
  });

  it("refuses a number the format refuses, and keeps what was there", () => {
    const held = untouched(stored);
    for (const [at, patch] of [
      [2, { scales: 9 }],
      [2, { scales: 2.5 }],
      [2, { threshold: 0 }],
      [2, { mode: "medium" }],
      [3, { amount: 0.5 }],
      [3, { amount: 6 }],
      [3, { amount: Number.NaN }],
      [
        4,
        {
          points: [
            [0.5, 0],
            [0.5, 1],
          ],
        },
      ],
      [
        4,
        {
          points: [
            [0, 0],
            [1, 1.5],
          ],
        },
      ],
      // Not a number of the step
      [2, { amount: 2 }],
      // Not through here: the switch and the kind have their own edits
      [2, { enabled: false }],
      [2, { op: "contrast" }],
    ] as [number, Record<string, unknown>][]) {
      expect(setStepParams(held.list, held.values, at, patch)).toBeNull();
    }
    // The stretch and the steps before it have the editor's controls
    expect(setStepParams(held.list, held.values, 1, { sigma: 1 })).toBeNull();
    expect(setStepParams(held.list, held.values, 0, { order: 3 })).toBeNull();
  });
});

describe("edits inside a view", () => {
  // A stored view owns green removal and saturation; only contrast is a
  // slider's step after it
  const view = { ...plainView(0.3, 1.2), linked: false };
  const stored = recipe([
    { op: "gradient" },
    { op: "view", view, sigma: 2.5 },
    { op: "contrast", amount: 1.5 },
    { op: "denoise" },
  ]);

  it("a saturation step added after a view is carried, and the view keeps its own", () => {
    let held = untouched(stored);
    held = after(held, removeStep(held.list, held.values, 3));
    held = after(held, addStep(held.list, held.values, "saturation"));
    expect(ops(held)).toEqual(["gradient", "view", "contrast", "saturation"]);
    expect(held.values.view.saturation).toBe(1.2);
    expect(held.values.view.greenRemoval).toBe(0.3);
    expect(held.values.contrast).toBe(1.5);
    expect(unseen(held)).toEqual(["saturation"]);
  });

  it("moving denoise above contrast takes contrast from the slider", () => {
    const held = untouched(stored);
    const moved = after(held, moveStep(held.list, held.values, 3, -1));
    expect(ops(moved)).toEqual(["gradient", "view", "denoise", "contrast"]);
    expect(moved.values.contrast).toBe(1);
    expect(moved.values.view.saturation).toBe(1.2);
    expect(index(moved, "contrast")).toBe(3);
  });
});

describe("every edit leaves a recipe the route accepts", () => {
  it("over a sequence of edits on a stored recipe", () => {
    let held = untouched(
      recipe([
        { op: "gradient" },
        { op: "colorCalibrate" },
        stretch(),
        { op: "greenRemoval", amount: 0.3 },
        { op: "saturation", amount: 1.4 },
        { op: "contrast", amount: 1.5 },
        { op: "denoise" },
      ]),
    );
    const edits: ((h: Held) => ListEdit | null)[] = [
      (h) => addStep(h.list, h.values, "curve"),
      (h) => moveStep(h.list, h.values, 7, -1),
      (h) => toggleStep(h.list, h.values, 4),
      (h) => moveStep(h.list, h.values, 3, 1),
      (h) => removeStep(h.list, h.values, 5),
      (h) => addStep(h.list, h.values, "greenRemoval"),
      (h) => toggleStep(h.list, h.values, 0),
      (h) => moveStep(h.list, h.values, 4, -1),
      (h) => toggleStep(h.list, h.values, 1),
    ];
    for (const edit of edits) {
      held = after(held, edit(held));
      const sent = recipeFromList(held.list, held.values);
      expect(recipeSchema.safeParse(sent).success).toBe(true);
      // The rows are the recipe's steps, one for one
      expect(rows(held.list, held.values).map((r) => r.step)).toEqual(
        sent.steps,
      );
    }
  });
});

describe("the colour calibration switch", () => {
  const values = (calibrate: boolean): EditorValues => ({
    bgPercent: 0.2,
    sigma: 2.5,
    view: plainView(0, 1),
    gradient: true,
    calibrate,
    contrast: 1,
  });

  it("is off in a fresh editor, and on adds the step after gradient removal", () => {
    const list = defaultList();
    expect(ownsCalibrate(list)).toBe(true);
    expect(recipeFromList(list, values(false)).steps.map((s) => s.op)).toEqual([
      "gradient",
      "stretch",
    ]);
    const on = recipeFromList(list, values(true));
    expect(on.steps.map((s) => s.op)).toEqual([
      "gradient",
      "colorCalibrate",
      "stretch",
    ]);
    expect(on.steps[1]).toEqual({ op: "colorCalibrate", enabled: true });
    // The canvas draws it: the payload was asked for with calibration
    expect(rows(list, values(true)).map((r) => r.previewed)).toEqual([
      true,
      true,
      true,
    ]);
  });

  it("opens on what the stored recipe did", () => {
    const on = listFromRecipe(
      recipe([{ op: "gradient" }, { op: "colorCalibrate" }, stretch()]),
    )!;
    expect(on.values.calibrate).toBe(true);
    const off = listFromRecipe(
      recipe([
        { op: "gradient" },
        { op: "colorCalibrate", enabled: false },
        stretch(),
      ]),
    )!;
    expect(off.values.calibrate).toBe(false);
    const none = listFromRecipe(recipe([{ op: "gradient" }, stretch()]))!;
    expect(none.values.calibrate).toBe(false);
  });

  it("goes after star white balance when there is no gradient step", () => {
    const start = listFromRecipe(
      recipe([{ op: "whiteBalanceStars" }, stretch()]),
    )!;
    const sent = recipeFromList(start.list, {
      ...values(true),
      gradient: false,
    });
    expect(sent.steps.map((s) => s.op)).toEqual([
      "whiteBalanceStars",
      "colorCalibrate",
      "stretch",
    ]);
    // And with the gradient switch on as well: gradient, then calibration
    const both = recipeFromList(start.list, values(true));
    expect(both.steps.map((s) => s.op)).toEqual([
      "whiteBalanceStars",
      "gradient",
      "colorCalibrate",
      "stretch",
    ]);
  });

  it("does not own a recipe that calibrates before a gradient step, or twice", () => {
    for (const before of [
      [{ op: "colorCalibrate" }, { op: "gradient" }],
      [{ op: "gradient" }, { op: "colorCalibrate" }, { op: "colorCalibrate" }],
    ]) {
      const stored = recipe([...before, stretch()]);
      const held = untouched(stored);
      expect(ownsCalibrate(held.list)).toBe(false);
      // The switch says nothing; the steps are carried and say so
      expect(held.values.calibrate).toBe(false);
      expect(recipeFromList(held.list, held.values)).toEqual(stored);
      expect(unseen(held)).toEqual(
        before.filter((s) => s.op === "colorCalibrate").map((s) => s.op),
      );
      // Whatever the switch holds, the recipe is the stored one
      expect(
        recipeFromList(held.list, { ...held.values, calibrate: true }),
      ).toEqual(stored);
      // A carried calibration step still switches off in the list
      const at = index(held, "colorCalibrate");
      const off = after(held, toggleStep(held.list, held.values, at));
      expect(ops(off)[at]).toBe("colorCalibrate (off)");
      expect(off.values.calibrate).toBe(false);
    }
  });
});

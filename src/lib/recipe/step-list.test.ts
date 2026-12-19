import { describe, expect, it } from "vitest";
import type { View } from "stretchinator";
import live from "./live-recipes.json";
import { recipeSchema, type Recipe } from "./recipe";
import {
  defaultList,
  listFromRecipe,
  listStart,
  recipeFromList,
  rows,
  type EditorValues,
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
      contrast: c.contrast,
    };
    expect(recipeFromList(defaultList(), values)).toEqual(
      recipeSchema.parse(c.recipe),
    );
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
      ["before", "colorCalibrate", true, false, false],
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

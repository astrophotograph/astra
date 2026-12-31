import { describe, it, expect } from "vitest";
import examples from "./recipe-examples.json";
import {
  dialogStart,
  parseRecipe,
  recipeSchema,
  storedRecipe,
  stretchStart,
} from "./recipe";

const meta = (processing: unknown) =>
  JSON.stringify({ object_name: "M 42", processing });
const stretch = (algorithm: unknown, extra: object = {}) => ({
  op: "stretch",
  algorithm,
  ...extra,
});
const mtf = { method: "mtf", bgPercent: 0.2, sigma: 2.5, linked: true };

describe("the recipe format (processinator's examples)", () => {
  it.each(examples.valid.map((c) => [c.name, c.recipe] as const))(
    "accepts: %s",
    (_name, recipe) => {
      const parsed = recipeSchema.safeParse(recipe);
      expect(parsed.error?.issues).toBeUndefined();
      // what it parses to is itself a recipe, and stable
      expect(recipeSchema.parse(parsed.data)).toEqual(parsed.data);
    },
  );

  it.each(examples.invalid.map((c) => [c.name, c.recipe] as const))(
    "refuses: %s",
    (_name, recipe) => {
      expect(parseRecipe(recipe)).toBeNull();
    },
  );

  it("has both kinds of example", () => {
    expect(examples.valid.length).toBeGreaterThanOrEqual(7);
    expect(examples.invalid.length).toBeGreaterThanOrEqual(21);
    // The step limit is there, from both sides
    const lengths = [...examples.valid, ...examples.invalid].map(
      (c) => c.recipe.steps?.length ?? 0,
    );
    expect(lengths).toContain(32);
    expect(lengths).toContain(33);
  });

  it("fills in processinator's defaults", () => {
    const r = recipeSchema.parse({
      version: 1,
      steps: [
        { op: "gradient" },
        stretch({ method: "arcsinh", factor: 0.1 }),
        { op: "denoise" },
      ],
    });
    expect(r.autocrop).toBe(true);
    expect(r.linkedNormalization).toBe(false);
    expect(r.steps[0]).toEqual({
      op: "gradient",
      order: 2,
      sigma: 2.5,
      enabled: true,
    });
    expect(r.steps[2]).toEqual({
      op: "denoise",
      scales: 4,
      threshold: 3,
      mode: "hard",
      enabled: true,
    });
  });
});

describe("storedRecipe", () => {
  const recipe = { version: 1, steps: [stretch(mtf)] };

  it("reads the recipe of the last in-app processing", () => {
    expect(
      storedRecipe(meta({ engine: "processinator-native", recipe }))?.steps,
    ).toHaveLength(1);
  });

  it("is null without one, for bad JSON, and for a broken recipe", () => {
    expect(storedRecipe(null)).toBeNull();
    expect(storedRecipe("{not json")).toBeNull();
    expect(storedRecipe(JSON.stringify({ object_name: "M 42" }))).toBeNull();
    expect(
      storedRecipe(meta({ engine: "processinator-native", params: {} })),
    ).toBeNull();
    expect(
      storedRecipe(
        meta({
          engine: "processinator-native",
          recipe: { version: 9, steps: [] },
        }),
      ),
    ).toBeNull();
  });

  it("ignores an externally attached rendition", () => {
    expect(storedRecipe(meta({ engine: "external", recipe }))).toBeNull();
  });
});

describe("stretchStart", () => {
  const liveStretch = {
    version: 1,
    name: "Live stretch",
    autocrop: true,
    linkedNormalization: false,
    steps: [
      { op: "gradient", order: 2, sigma: 2.5 },
      stretch(mtf, { shadowRule: "quietest" }),
      { op: "greenRemoval", amount: 0.3 },
      { op: "saturation", amount: 1.4 },
    ],
  };
  const stored = (recipe: unknown) =>
    meta({
      engine: "processinator-native",
      processed_at: "2026-12-18T20:00:00Z",
      recipe,
    });

  it("opens at the last live stretch", () => {
    expect(stretchStart(stored(liveStretch))).toEqual({
      values: {
        bgPercent: 0.2,
        sigma: 2.5,
        greenRemoval: 0.3,
        saturation: 1.4,
        gradient: true,
        contrast: 1,
      },
      complete: true,
      processedAt: "2026-12-18T20:00:00Z",
    });
  });

  it("opens with the run's highlight protection, from a stretch step or a view", () => {
    const steps = liveStretch.steps.map((s) =>
      s.op === "stretch" ? { ...s, shoulder: 0.9 } : s,
    );
    const start = stretchStart(stored({ ...liveStretch, steps }));
    expect(start?.values.shoulder).toBe(0.9);
    expect(start?.complete).toBe(true);
    expect(stretchStart(stored(liveStretch))?.values.shoulder).toBeUndefined();
  });

  it("reads a missing cosmetic step as its no-op value", () => {
    // green removal 0 and saturation 1 are stored as no step at all
    const r = { ...liveStretch, steps: liveStretch.steps.slice(0, 2) };
    expect(stretchStart(stored(r))?.values).toEqual({
      bgPercent: 0.2,
      sigma: 2.5,
      greenRemoval: 0,
      saturation: 1,
      gradient: true,
      contrast: 1,
    });
    expect(stretchStart(stored(r))?.complete).toBe(true);
  });

  it("says so when the recipe has more than the sliders show", () => {
    const withCurve = {
      ...liveStretch,
      steps: [
        ...liveStretch.steps,
        {
          op: "curve",
          points: [
            [0, 0],
            [0.5, 0.7],
            [1, 1],
          ],
        },
      ],
    };
    expect(stretchStart(stored(withCurve))).toMatchObject({
      values: { bgPercent: 0.2 },
      complete: false,
    });

    const reordered = {
      ...liveStretch,
      steps: [0, 1, 3, 2].map((i) => liveStretch.steps[i]),
    };
    expect(stretchStart(stored(reordered))?.complete).toBe(false);

    const noGradient = { ...liveStretch, steps: liveStretch.steps.slice(1) };
    expect(stretchStart(stored(noGradient))?.complete).toBe(false);
    expect(stretchStart(stored(noGradient))?.values.gradient).toBe(false);

    // The editor's gradient switch, off: the step is kept, switched off.
    // That is something the editor shows, so the start is still complete
    const gradientOff = {
      ...liveStretch,
      steps: [
        { ...liveStretch.steps[0], enabled: false },
        ...liveStretch.steps.slice(1),
      ],
    };
    expect(stretchStart(stored(gradientOff))?.values.gradient).toBe(false);
    expect(stretchStart(stored(gradientOff))?.complete).toBe(true);
    // Any other step switched off is not
    const stretchOff = {
      ...liveStretch,
      steps: liveStretch.steps.map((step, i) =>
        i === 2 ? { ...step, enabled: false } : step,
      ),
    };
    expect(stretchStart(stored(stretchOff))?.complete).toBe(false);

    // The editor's contrast: a contrast step at the very end
    const withContrast = {
      ...liveStretch,
      steps: [...liveStretch.steps, { op: "contrast", amount: 1.6 }],
    };
    expect(stretchStart(stored(withContrast))?.values.contrast).toBe(1.6);
    expect(stretchStart(stored(withContrast))?.complete).toBe(true);
    // Anywhere else (the batch pipeline puts it right after the stretch) it
    // is read, but it is not the order the editor draws
    const contrastEarly = {
      ...liveStretch,
      steps: [
        ...liveStretch.steps.slice(0, 2),
        { op: "contrast", amount: 1.6 },
        ...liveStretch.steps.slice(2),
      ],
    };
    expect(stretchStart(stored(contrastEarly))?.values.contrast).toBe(1.6);
    expect(stretchStart(stored(contrastEarly))?.complete).toBe(false);

    const noisiest = {
      ...liveStretch,
      steps: [liveStretch.steps[0], stretch(mtf, { shadowRule: "noisiest" })],
    };
    expect(stretchStart(stored(noisiest))?.complete).toBe(false);
  });

  it("skips a disabled step, and reports the recipe as more than the sliders show", () => {
    const r = {
      ...liveStretch,
      steps: [
        ...liveStretch.steps.slice(0, 3),
        { op: "saturation", amount: 1.4, enabled: false },
      ],
    };
    expect(stretchStart(stored(r))).toMatchObject({
      values: { saturation: 1 },
      complete: false,
    });
  });

  it("opens on the view when the last run had curves or a stretch per channel", () => {
    const channel = (id: string, color: number[]) => ({
      id,
      enabled: true,
      color,
      auto: false,
      black: 0.02,
      white: 0.9,
      mid: 0.1,
      curve: [
        [0, 0],
        [0.5, 0.6],
        [1, 1],
      ],
    });
    const view = {
      channels: [
        channel("R", [1, 0, 0]),
        channel("G", [0, 1, 0]),
        channel("B", [0, 0, 1]),
      ],
      linked: false,
      master: [
        [0, 0],
        [1, 1],
      ],
      saturation: 1.4,
      greenRemoval: 0.3,
      background: 0.25,
    };
    const recipe = {
      version: 1,
      autocrop: true,
      steps: [
        { op: "gradient", order: 2, sigma: 2.5 },
        { op: "view", view, sigma: 2, shadowRule: "quietest" },
      ],
    };
    const start = stretchStart(stored(recipe));
    expect(start?.values).toEqual({
      bgPercent: 0.25,
      sigma: 2,
      greenRemoval: 0.3,
      saturation: 1.4,
      view,
      gradient: true,
      contrast: 1,
    });
    expect(start?.complete).toBe(true);

    // A step after the view is something the editor does not show
    const more = {
      ...recipe,
      steps: [...recipe.steps, { op: "denoise" }],
    };
    expect(stretchStart(stored(more))?.complete).toBe(false);
    expect(stretchStart(stored(more))?.values.view).toEqual(view);

    // Except contrast, which the editor has a slider for
    const contrasted = {
      ...recipe,
      steps: [...recipe.steps, { op: "contrast", amount: 1.35 }],
    };
    expect(stretchStart(stored(contrasted))?.values.contrast).toBe(1.35);
    expect(stretchStart(stored(contrasted))?.complete).toBe(true);
  });

  it("has nothing to offer when the last run was another kind of stretch", () => {
    const dialog = {
      version: 1,
      steps: [stretch({ method: "arcsinh", factor: 0.1 })],
    };
    expect(stretchStart(stored(dialog))).toBeNull();
    const unlinked = {
      version: 1,
      steps: [stretch({ ...mtf, linked: false })],
    };
    expect(stretchStart(stored(unlinked))).toBeNull();
    expect(stretchStart(null)).toBeNull();
  });

  it("falls back to the flat summary of a run made before recipes were stored", () => {
    const legacy = meta({
      engine: "processinator-native",
      processed_at: "2026-11-01T00:00:00Z",
      params: {
        targetType: "manual",
        stretchMethod: "mtf",
        bgPercent: 0.25,
        sigma: 2,
        greenRemoval: 0,
        saturation: 2,
      },
    });
    expect(stretchStart(legacy)).toEqual({
      values: {
        bgPercent: 0.25,
        sigma: 2,
        greenRemoval: 0,
        saturation: 2,
        gradient: true,
        contrast: 1,
      },
      complete: true,
      processedAt: "2026-11-01T00:00:00Z",
    });
    // a dialog run has no live-stretch numbers
    expect(
      stretchStart(
        meta({
          engine: "processinator-native",
          params: { stretchMethod: "statistical" },
        }),
      ),
    ).toBeNull();
  });
});

describe("dialogStart", () => {
  // What the daemon stores for the dialog's defaults plus noise reduction 0.5
  const dialogRecipe = {
    version: 1,
    name: "Processing (emission_nebula)",
    steps: [
      { op: "gradient", order: 2, sigma: 2.5 },
      { op: "colorCalibrate" },
      stretch({
        method: "statistical",
        targetMedian: 0.18,
        lowPercentile: 0.5,
        highPercentile: 99.9,
      }),
      { op: "denoise", scales: 4, threshold: 3.5, mode: "hard" },
      { op: "contrast", amount: 1.3 },
      { op: "starReduction", threshold: 0.8 },
      { op: "greenRemoval", amount: 0.5 },
      { op: "saturation", amount: 1.25 },
    ],
  };
  const stored = (recipe: unknown) =>
    meta({ engine: "processinator-native", recipe });

  it("opens at the last dialog run", () => {
    expect(dialogStart(stored(dialogRecipe))).toEqual({
      values: {
        stretchMethod: "statistical",
        stretchFactor: 0.18,
        backgroundRemoval: true,
        starReduction: true,
        colorCalibration: true,
        noiseReduction: 0.5,
        contrast: 1.3,
        protectHighlights: false,
      },
      complete: true,
      processedAt: null,
    });
  });

  it("opens with highlight protection when that run's stretch had a shoulder", () => {
    const steps = dialogRecipe.steps.map((s) =>
      s.op === "stretch" ? { ...s, shoulder: 0.85 } : s,
    );
    const start = dialogStart(stored({ ...dialogRecipe, steps }));
    expect(start?.values.protectHighlights).toBe(true);
    expect(start?.complete).toBe(true);
    // and from the flat summary of such a run
    expect(
      dialogStart(
        meta({
          engine: "processinator-native",
          params: {
            stretchMethod: "statistical",
            stretchFactor: 0.15,
            shoulder: 0.85,
          },
        }),
      )?.values.protectHighlights,
    ).toBe(true);
  });

  it("reads absent steps as switched off", () => {
    const bare = {
      version: 1,
      steps: [stretch({ method: "log", factor: 0.2 })],
    };
    expect(dialogStart(stored(bare))?.values).toEqual({
      stretchMethod: "log",
      stretchFactor: 0.2,
      backgroundRemoval: false,
      starReduction: false,
      colorCalibration: false,
      noiseReduction: 0,
      contrast: 1,
      protectHighlights: false,
    });
  });

  it("says so when the recipe has more than the form shows", () => {
    const saturated = {
      ...dialogRecipe,
      steps: dialogRecipe.steps.map((s) =>
        s.op === "saturation" ? { ...s, amount: 2 } : s,
      ),
    };
    expect(dialogStart(stored(saturated))?.complete).toBe(false);
    const curved = {
      ...dialogRecipe,
      steps: [
        ...dialogRecipe.steps,
        {
          op: "curve",
          points: [
            [0, 0],
            [1, 1],
          ],
        },
      ],
    };
    expect(dialogStart(stored(curved))?.complete).toBe(false);
  });

  it("has nothing to offer after a live stretch or a per-channel view", () => {
    expect(
      dialogStart(stored({ version: 1, steps: [stretch(mtf)] })),
    ).toBeNull();
    expect(
      dialogStart(
        stored({
          version: 1,
          steps: [
            stretch({ method: "linear", lowPercentile: 1, highPercentile: 99 }),
          ],
        }),
      ),
    ).toBeNull();
  });

  it("falls back to the flat summary of a run made before recipes were stored", () => {
    const legacy = meta({
      engine: "processinator-native",
      params: {
        targetType: "galaxy",
        stretchMethod: "arcsinh",
        stretchFactor: 0.12,
        backgroundRemoval: true,
        starReduction: false,
        colorCalibration: true,
        noiseReduction: 0.3,
        contrast: 1.5,
      },
    });
    expect(dialogStart(legacy)?.values).toEqual({
      stretchMethod: "arcsinh",
      stretchFactor: 0.12,
      backgroundRemoval: true,
      starReduction: false,
      colorCalibration: true,
      noiseReduction: 0.3,
      contrast: 1.5,
      protectHighlights: false,
    });
    // the live stretch's summary has a stretch factor of 0: not a dialog run
    expect(
      dialogStart(
        meta({
          engine: "processinator-native",
          params: { stretchMethod: "mtf", stretchFactor: 0 },
        }),
      ),
    ).toBeNull();
  });
});

import { describe, expect, it } from "vitest";
import {
  canTweak,
  editorRecipe,
  linearBase,
  metadataForTweak,
  kindLabel,
  madeAgo,
  parseVersion,
  parseVersionList,
  placeTwo,
  recipeSummary,
  versionSummary,
  versionTitle,
} from "./versions";
import { parseRecipe } from "@/lib/recipe/recipe";

const base = "/api/images/img-1/versions";

/** A version as the daemon gives it. */
const version = (over: Record<string, unknown> = {}) => ({
  id: "v-2",
  seq: 2,
  kind: "processed",
  name: null,
  description: null,
  recipe: {
    version: 1,
    name: "Live stretch",
    autocrop: true,
    linkedNormalization: false,
    steps: [
      { op: "gradient", order: 2, sigma: 2.5 },
      {
        op: "stretch",
        algorithm: { method: "mtf", bgPercent: 0.2, sigma: 2.5, linked: true },
        shadowRule: "quietest",
      },
      { op: "greenRemoval", amount: 0.5 },
      { op: "saturation", amount: 1.25 },
    ],
  },
  crop: null,
  parent_id: "v-1",
  width: 6224,
  height: 4168,
  created_at: "2026-12-31T18:00:00+00:00",
  is_default: true,
  stale: false,
  preview_url: `${base}/v-2/preview`,
  thumbnail_url: `${base}/v-2/thumbnail`,
  full_url: `${base}/v-2/full`,
  ...over,
});

describe("the daemon's answer", () => {
  it("is read", () => {
    const list = parseVersionList({
      default_version_id: "v-2",
      pinned: false,
      versions: [
        version(),
        version({
          id: "v-1",
          seq: 1,
          kind: "fast",
          recipe: null,
          parent_id: null,
          width: 0,
          height: 0,
          is_default: false,
          full_url: null,
        }),
      ],
    });
    expect(list?.versions.map((v) => v.seq)).toEqual([2, 1]);
    expect(list?.versions[1].full_url).toBeNull();
    expect(parseVersion(version())?.id).toBe("v-2");
  });

  it("is refused when it is not what was expected", () => {
    expect(parseVersionList({ versions: [version()] })).toBeNull();
    expect(
      parseVersionList({
        pinned: false,
        versions: [version({ kind: "magic" })],
      }),
    ).toBeNull();
    expect(parseVersion(version({ seq: 0 }))).toBeNull();
    expect(parseVersion(version({ crop: { x: 1, y: 2 } }))).toBeNull();
    expect(parseVersionList(null)).toBeNull();
  });
});

describe("what a version is called", () => {
  it("has its kind in words", () => {
    expect(kindLabel("external")).toBe("From a file");
    expect(kindLabel("fast")).toBe("Fast");
  });

  it("goes by its number, and its name when it has one", () => {
    expect(versionTitle({ seq: 3, name: null })).toBe("v3");
    expect(versionTitle({ seq: 3, name: "Punchy" })).toBe("v3 Punchy");
  });

  it("summarises a recipe by its steps in order", () => {
    const recipe = parseRecipe(version().recipe);
    expect(recipe).not.toBeNull();
    expect(recipeSummary(recipe!)).toBe(
      "Gradient removal, MTF stretch, green removal 0.5, saturation 1.25",
    );
  });

  it("says when a stretch protects its highlights", () => {
    const stretch = {
      op: "stretch",
      algorithm: { method: "mtf", bgPercent: 0.15, sigma: 3, linked: true },
    };
    const channel = (id: string, color: number[]) => ({
      id,
      enabled: true,
      color,
      auto: false,
      black: 0,
      white: 1,
      mid: 0.1,
      curve: [
        [0, 0],
        [1, 1],
      ],
    });
    const view = {
      channels: [
        channel("R", [1, 0, 0]),
        channel("G", [0, 1, 0]),
        channel("B", [0, 0, 1]),
      ],
      linked: true,
      master: [
        [0, 0],
        [1, 1],
      ],
      saturation: 1,
      greenRemoval: 0,
      background: 0.15,
    };
    const summary = (steps: unknown[]) =>
      recipeSummary(parseRecipe({ version: 1, steps })!);
    expect(summary([{ ...stretch, shoulder: 0.85 }])).toBe(
      "MTF stretch, highlights protected",
    );
    // What the editor stores: a view with a shoulder and no curves
    expect(summary([{ op: "view", view: { ...view, shoulder: 0.85 } }])).toBe(
      "MTF stretch, highlights protected",
    );
    expect(summary([{ op: "view", view }])).toBe("MTF stretch");
    expect(
      summary([
        {
          op: "view",
          view: {
            ...view,
            master: [
              [0, 0],
              [0.5, 0.6],
              [1, 1],
            ],
          },
        },
      ]),
    ).toBe("Stretch with curves");
  });

  it("says how each kind was made", () => {
    expect(versionSummary(parseVersion(version())!)).toBe(
      "Gradient removal, MTF stretch, green removal 0.5, saturation 1.25",
    );
    expect(
      versionSummary({
        kind: "processed",
        recipe: { nonsense: true },
        crop: null,
      }),
    ).toBe("Processed here");
    expect(
      versionSummary({
        kind: "fast",
        recipe: null,
        crop: { x: 0, y: 0, w: 80, h: 90 },
      }),
    ).toBe("The look from the upload, cropped");
    expect(
      versionSummary({
        kind: "refined",
        recipe: { gradient: "full" },
        crop: null,
      }),
    ).toBe("Full gradient removal");
    expect(
      versionSummary({
        kind: "refined",
        recipe: { gradient: "off", shoulder: 0.85 },
        crop: { x: 0, y: 0, w: 80, h: 90 },
      }),
    ).toBe("No gradient removal, highlights protected, cropped");
    expect(versionSummary({ kind: "refined", recipe: null, crop: null })).toBe(
      "Refined pass",
    );
    expect(versionSummary({ kind: "external", recipe: null, crop: null })).toBe(
      "Processed outside Astra",
    );
  });

  it("says when it was made", () => {
    const now = new Date("2026-12-31T18:00:00Z");
    expect(madeAgo("2026-12-31T17:59:40Z", now)).toBe("just now");
    expect(madeAgo("2026-12-31T17:48:00Z", now)).toBe("12 min ago");
    expect(madeAgo("2026-12-31T13:00:00Z", now)).toBe("5 h ago");
    expect(madeAgo("2026-12-30T12:00:00Z", now)).toBe("yesterday");
    expect(madeAgo("2026-12-28T12:00:00Z", now)).toBe("3 days ago");
    expect(madeAgo("not a date", now)).toBe("");
  });
});

describe("two versions in one box", () => {
  const frame = { width: 1000, height: 800 };

  it("fill it when they cover the same part of the frame", () => {
    const crop = { x: 100, y: 50, w: 600, h: 400 };
    for (const placed of [
      placeTwo(frame, null, null),
      placeTwo(frame, crop, { ...crop }),
    ]) {
      expect(placed.same).toBe(true);
      expect(placed.a).toEqual({ left: 0, top: 0, width: 1, height: 1 });
      expect(placed.b).toEqual(placed.a);
    }
    expect(placeTwo(frame, null, null).aspect).toBe(1.25);
  });

  it("put a crop where it sits inside the whole frame", () => {
    const placed = placeTwo(frame, null, { x: 100, y: 200, w: 500, h: 400 });
    expect(placed.same).toBe(false);
    expect(placed.aspect).toBe(1.25);
    expect(placed.a).toEqual({ left: 0, top: 0, width: 1, height: 1 });
    expect(placed.b).toEqual({ left: 0.1, top: 0.25, width: 0.5, height: 0.5 });
  });

  it("hold two crops that do not touch", () => {
    const placed = placeTwo(
      frame,
      { x: 0, y: 0, w: 200, h: 200 },
      { x: 600, y: 400, w: 200, h: 400 },
    );
    expect(placed.aspect).toBe(1);
    expect(placed.a).toEqual({ left: 0, top: 0, width: 0.25, height: 0.25 });
    expect(placed.b).toEqual({
      left: 0.75,
      top: 0.5,
      width: 0.25,
      height: 0.5,
    });
  });

  it("cannot line up a crop with a whole frame of unknown size", () => {
    const placed = placeTwo(null, null, { x: 10, y: 10, w: 100, h: 100 });
    expect(placed.aspect).toBeNull();
    expect(placed.same).toBe(false);
    expect(placed.a).toEqual(placed.b);
    expect(placeTwo(null, null, null).same).toBe(true);
  });
});

describe("tweaking a version", () => {
  it("is for one made here by a recipe", () => {
    expect(canTweak(parseVersion(version())!)).toBe(true);
    expect(
      canTweak(parseVersion(version({ kind: "fast", recipe: null }))!),
    ).toBe(false);
    expect(
      canTweak(
        parseVersion(
          version({ kind: "refined", recipe: { gradient: "full" } }),
        )!,
      ),
    ).toBe(false);
    expect(
      canTweak(parseVersion(version({ recipe: { nonsense: true } }))!),
    ).toBe(false);
    expect(canTweak(parseVersion(version({ stale: true }))!)).toBe(false);
  });

  it("gives the editors the version's recipe in place of the last run's", () => {
    const made = parseVersion(version())!;
    const metadata = JSON.stringify({
      object_name: "M 42",
      processing: { engine: "refined", processed_at: "2026-12-30T00:00:00Z" },
    });
    const forEditors = JSON.parse(metadataForTweak(metadata, made));
    expect(forEditors.object_name).toBe("M 42");
    expect(forEditors.processing.recipe).toEqual(made.recipe);
    expect(parseRecipe(forEditors.processing.recipe)).not.toBeNull();
    // Metadata that cannot be read carries nothing over, and still works
    expect(
      JSON.parse(metadataForTweak("not json", made)).processing.recipe,
    ).toEqual(made.recipe);
    expect(JSON.parse(metadataForTweak(null, made)).processing.engine).toBe(
      "processinator-native",
    );
  });

  describe("from a refined version's linear data", () => {
    const pass = (over: Record<string, unknown> = {}) =>
      parseVersion(
        version({
          kind: "refined",
          recipe: {
            state: "done",
            gradient: "plane",
            chain: ["suite:calibrate"],
          },
          has_linear: true,
          ...over,
        }),
      )!;
    const stretch = {
      version: 1,
      linkedNormalization: true,
      steps: [
        { op: "gradient", order: 2, sigma: 2.5, enabled: false },
        {
          op: "stretch",
          algorithm: {
            method: "mtf",
            bgPercent: 0.2,
            sigma: 2.5,
            linked: true,
          },
        },
        { op: "saturation", amount: 1.25 },
      ],
    };
    const again = pass({
      id: "v-5",
      seq: 5,
      recipe: {
        state: "done",
        gradient: "plane",
        chain: ["astra:recipe", "suite:denoise"],
        tweak: {
          parent: "v-2",
          parent_seq: 2,
          recipe: stretch,
          denoise: "suite",
        },
      },
    });

    it("can be tweaked when the pass kept its linear data", () => {
      expect(canTweak(pass())).toBe(true);
      expect(canTweak(pass({ has_linear: false }))).toBe(false);
      expect(canTweak(pass({ stale: true }))).toBe(false);
      expect(linearBase(pass())).toEqual({
        versionId: "v-2",
        title: versionTitle(pass()),
        gradientRemoved: true,
      });
      expect(
        linearBase(pass({ recipe: { gradient: "off" } }))?.gradientRemoved,
      ).toBe(false);
      expect(linearBase(pass({ has_linear: false }))).toBeNull();
      // A pass whose own stretch protected highlights: the editor is told
      // the level, so it opens with the same protection ...
      expect(
        linearBase(pass({ recipe: { gradient: "off", shoulder: 0.85 } })),
      ).toMatchObject({ gradientRemoved: false, shoulder: 0.85 });
      // ... and a new stretch says it in its own recipe, not here
      expect(
        linearBase(
          pass({
            recipe: {
              gradient: "off",
              shoulder: 0.85,
              tweak: { parent_seq: 2, recipe: stretch, denoise: "suite" },
            },
          }),
        )?.shoulder,
      ).toBeUndefined();
      // A processed version is tweaked from the original, as before
      expect(linearBase(parseVersion(version())!)).toBeNull();
    });

    it("opens the editor on its defaults for a pass, and on the stretch for a new stretch", () => {
      const metadata = JSON.stringify({
        object_name: "M 42",
        processing: {
          engine: "processinator-native",
          recipe: { version: 1, steps: [] },
        },
      });
      expect(editorRecipe(pass())).toBeNull();
      const forPass = JSON.parse(metadataForTweak(metadata, pass()));
      expect(forPass.object_name).toBe("M 42");
      expect(forPass.processing).toBeUndefined();

      expect(editorRecipe(again)).toEqual(stretch);
      const forAgain = JSON.parse(metadataForTweak(metadata, again));
      expect(forAgain.processing.recipe).toEqual(stretch);
      expect(parseRecipe(forAgain.processing.recipe)).not.toBeNull();
    });

    it("says in one line what a new stretch was", () => {
      expect(versionSummary(again)).toBe(
        "Refined data of v2 stretched again: mtf stretch, saturation 1.25, suite denoise (gpu)",
      );
      expect(versionSummary(pass())).not.toContain("stretched again");
    });
  });
});

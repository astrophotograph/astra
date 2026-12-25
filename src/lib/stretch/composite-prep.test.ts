import { describe, expect, it } from "vitest";

import {
  customChannels,
  parsePrep,
  prepKey,
  readChannel,
  setChannelPrep,
  setEveryChannelPrep,
  shared,
  startPrep,
  writeChannel,
  type Prep,
} from "./composite-prep";

const gradient = (order: number, more: Record<string, unknown> = {}) => ({
  op: "gradient",
  order,
  sigma: 2.5,
  ...more,
});
const denoise = (scales: number, threshold: number, mode = "hard") => ({
  op: "denoise",
  scales,
  threshold,
  mode,
});

describe("a channel's steps as the two controls", () => {
  it("reads what the controls can say", () => {
    expect(readChannel(undefined)).toEqual({ gradient: null, denoise: null });
    expect(readChannel([])).toEqual({ gradient: null, denoise: null });
    expect(readChannel([gradient(1)])).toEqual({ gradient: 1, denoise: null });
    expect(readChannel([gradient(3), denoise(4, 3)])).toEqual({
      gradient: 3,
      denoise: "medium",
    });
    expect(readChannel([denoise(3, 2)])).toEqual({
      gradient: null,
      denoise: "light",
    });
    // Sigma and mode left to the daemon's defaults are the defaults
    expect(
      readChannel([
        { op: "gradient", order: 2 },
        { op: "denoise", scales: 5, threshold: 4 },
      ]),
    ).toEqual({ gradient: 2, denoise: "strong" });
  });

  it("calls the rest custom", () => {
    for (const steps of [
      [gradient(1), gradient(2)],
      [denoise(4, 3), gradient(1)],
      [gradient(1, { sigma: 3 })],
      [gradient(4)],
      [gradient(1, { enabled: false })],
      [denoise(4, 3, "soft")],
      [denoise(6, 3)],
      [denoise(4, 2.5)],
      [{ op: "saturation", amount: 2 }],
      [gradient(1), denoise(4, 3), denoise(4, 3)],
    ]) {
      expect(readChannel(steps), JSON.stringify(steps)).toBe("custom");
    }
  });

  it("writes the steps the daemon accepts, and reads them back", () => {
    expect(writeChannel({ gradient: null, denoise: null })).toEqual([]);
    expect(writeChannel({ gradient: 2, denoise: "strong" })).toEqual([
      gradient(2),
      denoise(5, 4),
    ]);
    for (const order of [null, 1, 2, 3] as const) {
      for (const strength of [null, "light", "medium", "strong"] as const) {
        const channel = { gradient: order, denoise: strength };
        expect(readChannel(writeChannel(channel))).toEqual(channel);
      }
    }
  });
});

describe("a composite's preparation", () => {
  const ids = ["S", "H", "O"];

  it("reads what is stored, and nothing from what is not that shape", () => {
    expect(parsePrep({ H: [gradient(1)] })).toEqual({ H: [gradient(1)] });
    expect(parsePrep(undefined)).toEqual({});
    expect(parsePrep(null)).toEqual({});
    expect(parsePrep("gradient")).toEqual({});
    expect(parsePrep({ H: [{ order: 1 }] })).toEqual({});
  });

  it("opens with every channel named, in one written form", () => {
    const custom = [gradient(1), gradient(2)];
    const prep = startPrep(
      { H: [{ op: "gradient", order: 1 }], O: custom },
      ids,
    );
    expect(prep).toEqual({ S: [], H: [gradient(1)], O: custom });
    // The same preparation written two ways is the same
    expect(prepKey(prep, ids)).toBe(
      prepKey(startPrep({ S: [], H: [gradient(1)], O: custom }, ids), ids),
    );
    expect(prepKey(prep, ids)).not.toBe(
      prepKey(startPrep({ H: [gradient(2)], O: custom }, ids), ids),
    );
  });

  it("changes one channel and leaves the others", () => {
    const start = startPrep({ S: [gradient(1)], H: [gradient(1)] }, ids);
    const next = setChannelPrep(start, "H", { denoise: "light" });
    expect(next).toEqual({
      S: [gradient(1)],
      H: [gradient(1), denoise(3, 2)],
      O: [],
    });
    expect(setChannelPrep(next, "H", { gradient: null }).H).toEqual([
      denoise(3, 2),
    ]);
    // Back to where it started is the start
    expect(prepKey(setChannelPrep(next, "H", { denoise: null }), ids)).toBe(
      prepKey(start, ids),
    );
  });

  it("starts a custom channel from the default when its controls are used", () => {
    const start: Prep = { H: [gradient(1), gradient(2)] };
    expect(setChannelPrep(start, "H", { denoise: "medium" }).H).toEqual([
      gradient(1),
      denoise(4, 3),
    ]);
  });

  it("changes every channel at once, except the custom ones", () => {
    const custom = [gradient(1, { sigma: 4 })];
    const start = startPrep({ S: [gradient(1)], H: [], O: custom }, ids);
    expect(customChannels(start, ids)).toEqual(["O"]);
    const next = setEveryChannelPrep(start, ids, { gradient: 2 });
    expect(next).toEqual({ S: [gradient(2)], H: [gradient(2)], O: custom });
  });

  it("says what the channels share", () => {
    const prep = startPrep(
      {
        S: [gradient(1)],
        H: [gradient(1), denoise(4, 3)],
        O: [gradient(1, { sigma: 4 })],
      },
      ids,
    );
    expect(shared(prep, ids, "gradient")).toBe(1);
    expect(shared(prep, ids, "denoise")).toBe("mixed");
    expect(shared(prep, ["S"], "denoise")).toBeNull();
    expect(shared(prep, ["O"], "gradient")).toBeNull();
  });
});

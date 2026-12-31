import { describe, expect, it } from "vitest";
import {
  applyStretch,
  computeMtfSolution,
  parseView,
  type LinkedSolverInput,
} from "stretchinator";

import {
  applyRequest,
  autoChannel,
  hasCurves,
  isPlain,
  linkedStretches,
  MIN_RANGE,
  resetCurves,
  setChannel,
  setColour,
  setLinked,
  setLinkedParams,
  setMaster,
  setShoulder,
  SHOULDER_DEFAULT,
  startState,
  stretchedHistogram32,
} from "./view-state";

const BINS = 1024;

/** A colour solver input with three different channels, and a histogram of
 *  the green one peaked at its median. */
function colour(): LinkedSolverInput {
  const histogram = new Uint32Array(BINS);
  for (let i = 0; i < BINS; i++) {
    const x = (i + 0.5) / BINS;
    histogram[i] = Math.round(10000 * Math.exp(-(((x - 0.12) / 0.03) ** 2)));
  }
  return {
    channels: 3,
    stats: [
      { median: 0.1, p25: 0.09, mad: 0.012, count: 1000 },
      { median: 0.12, p25: 0.105, mad: 0.015, count: 1000 },
      { median: 0.08, p25: 0.07, mad: 0.01, count: 1000 },
    ],
    histogram,
    refChannel: 1,
  };
}

function mono(): LinkedSolverInput {
  return {
    channels: 1,
    stats: [{ median: 0.1, p25: 0.09, mad: 0.012, count: 1000 }],
    histogram: null,
    refChannel: 0,
  };
}

const START = {
  bgPercent: 0.2,
  sigma: 2.5,
  greenRemoval: 0.5,
  saturation: 1.25,
};
const BENT: [number, number][] = [
  [0, 0],
  [0.5, 0.7],
  [1, 1],
];

describe("the linked stretch", () => {
  it("writes the solver's stretch into every channel", () => {
    const solver = colour();
    const state = startState(solver, START);
    const solution = computeMtfSolution(solver, 0.2, 2.5);

    expect(state.view.linked).toBe(true);
    expect(state.view.channels.map((c) => c.id)).toEqual(["R", "G", "B"]);
    state.view.channels.forEach((ch, c) => {
      expect(ch.auto).toBe(false);
      expect(ch.black).toBe(solution.shadows[c]);
      expect(ch.white).toBeCloseTo(
        solution.shadows[c] + 1 / solution.scale,
        12,
      );
      expect(ch.mid).toBe(solution.midtone);
    });
    // One transfer function: the same range and midtone for all three
    const widths = state.view.channels.map((c) => c.white - c.black);
    expect(widths[0]).toBeCloseTo(widths[1], 12);
    expect(widths[1]).toBeCloseTo(widths[2], 12);
    expect(state.view.background).toBe(0.2);
  });

  it("follows the background and sigma sliders", () => {
    const solver = colour();
    const start = startState(solver, START);
    const moved = setLinkedParams(start, solver, { bgPercent: 0.3 });
    const expected = linkedStretches(solver, 0.3, 2.5);

    expect(moved.bgPercent).toBe(0.3);
    expect(moved.view.background).toBe(0.3);
    expect(moved.view.channels[1].mid).toBe(expected[1].mid);
    expect(moved.view.channels[1].mid).not.toBe(start.view.channels[1].mid);

    const clipped = setLinkedParams(moved, solver, { sigma: 0.5 });
    expect(clipped.view.channels[0].black).toBe(
      linkedStretches(solver, 0.3, 0.5)[0].black,
    );
    expect(clipped.view.channels[0].black).not.toBe(
      moved.view.channels[0].black,
    );
  });

  it("gives a mono image one grey channel", () => {
    const state = startState(mono(), START);
    expect(state.view.channels.map((c) => [c.id, c.color])).toEqual([
      ["L", [1, 1, 1]],
    ]);
    expect(state.view.channels[0].white).toBeLessThanOrEqual(1);
  });

  it("is a view stretchinator accepts", () => {
    for (const solver of [colour(), mono()]) {
      expect(parseView(startState(solver, START).view)).not.toBeNull();
    }
  });
});

describe("per channel", () => {
  it("starts from the linked numbers, so the picture does not jump", () => {
    const solver = colour();
    const linked = startState(solver, START);
    const unlinked = setLinked(linked, solver, false);

    expect(unlinked.view.linked).toBe(false);
    expect(unlinked.view.channels).toEqual(linked.view.channels);
  });

  it("changes one channel and leaves the others", () => {
    const solver = colour();
    const unlinked = setLinked(startState(solver, START), solver, false);
    const edited = setChannel(unlinked, "R", { black: 0.01, mid: 0.3 });

    expect(edited.view.channels[0].black).toBe(0.01);
    expect(edited.view.channels[0].mid).toBe(0.3);
    expect(edited.view.channels[1]).toEqual(unlinked.view.channels[1]);
    expect(edited.view.channels[2]).toEqual(unlinked.view.channels[2]);
  });

  it("keeps black below white", () => {
    const solver = colour();
    const unlinked = setLinked(startState(solver, START), solver, false);
    const white = unlinked.view.channels[0].white;

    const high = setChannel(unlinked, "R", { black: 2 }).view.channels[0];
    expect(high.black).toBeCloseTo(white - MIN_RANGE, 12);
    const low = setChannel(unlinked, "R", { white: 0 }).view.channels[0];
    expect(low.white).toBeCloseTo(low.black + MIN_RANGE, 12);
    const mid = setChannel(unlinked, "R", { mid: 5 }).view.channels[0];
    expect(mid.mid).toBeLessThan(1);
  });

  it("ignores the background and sigma sliders but remembers them", () => {
    const solver = colour();
    const unlinked = setLinked(startState(solver, START), solver, false);
    const moved = setLinkedParams(unlinked, solver, { bgPercent: 0.4 });

    expect(moved.view.channels).toEqual(unlinked.view.channels);
    // Going back to linked solves with the remembered number
    const relinked = setLinked(moved, solver, true);
    expect(relinked.view.channels[1].mid).toBe(
      linkedStretches(solver, 0.4, 2.5)[1].mid,
    );
  });

  it("does not let a stretch number through in linked mode", () => {
    const solver = colour();
    const linked = startState(solver, START);
    const tried = setChannel(linked, "R", { black: 0.5, curve: BENT });

    expect(tried.view.channels[0].black).toBe(linked.view.channels[0].black);
    expect(tried.view.channels[0].curve).toEqual(BENT);
  });

  it("auto-stretches one channel from its own statistics", () => {
    const solver = colour();
    const unlinked = setLinked(startState(solver, START), solver, false);
    const auto = autoChannel(unlinked, "B", { median: 0.08, mad: 0.01 });

    const b = auto.view.channels[2];
    expect(b.white).toBe(1);
    expect(b.black).toBeGreaterThan(0);
    expect(b.black).toBeLessThan(0.08);
    expect(b).not.toEqual(unlinked.view.channels[2]);
    expect(auto.view.channels[0]).toEqual(unlinked.view.channels[0]);
  });
});

describe("curves", () => {
  it("survive a move of the linked sliders and a switch of mode", () => {
    const solver = colour();
    let state = setChannel(startState(solver, START), "G", { curve: BENT });
    state = setMaster(state, BENT);
    state = setLinkedParams(state, solver, { sigma: 1 });
    state = setLinked(state, solver, false);
    state = setLinked(state, solver, true);

    expect(state.view.channels[1].curve).toEqual(BENT);
    expect(state.view.master).toEqual(BENT);
    expect(hasCurves(state.view)).toBe(true);
    expect(hasCurves(resetCurves(state).view)).toBe(false);
  });
});

describe("what Apply sends", () => {
  it("is the four sliders alone for a linked stretch without curves", () => {
    const state = startState(colour(), START);
    expect(isPlain(state.view)).toBe(true);
    expect(applyRequest(state, true)).toEqual({
      bgPercent: 0.2,
      sigma: 2.5,
      greenRemoval: 0.5,
      saturation: 1.25,
    });
    // Mono: no colour numbers, as before
    expect(applyRequest(startState(mono(), START), false)).toEqual({
      bgPercent: 0.2,
      sigma: 2.5,
    });
  });

  it("carries the view once there is a curve or a stretch per channel", () => {
    const solver = colour();
    const start = startState(solver, START);

    const curved = setMaster(start, BENT);
    expect(isPlain(curved.view)).toBe(false);
    expect(applyRequest(curved, true).view).toEqual(curved.view);

    const channelCurve = setChannel(start, "R", { curve: BENT });
    expect(applyRequest(channelCurve, true).view).toBeDefined();

    const unlinked = setLinked(start, solver, false);
    expect(isPlain(unlinked.view)).toBe(false);
    const request = applyRequest(
      setColour(unlinked, { saturation: 1.5 }),
      true,
    );
    expect(request.view?.linked).toBe(false);
    expect(request.view?.saturation).toBe(1.5);
    expect(request.saturation).toBe(1.5);

    // Back to linked with the curves reset: the plain request again
    expect(
      applyRequest(resetCurves(setLinked(curved, solver, true)), true).view,
    ).toBeUndefined();
  });
});

describe("opening on a stored view", () => {
  it("restores a per-channel view as it was", () => {
    const solver = colour();
    let was = setLinked(startState(solver, START), solver, false);
    was = setChannel(was, "R", { black: 0.02, curve: BENT });
    const stored = JSON.parse(JSON.stringify(was.view));

    const state = startState(solver, { ...START, view: stored });
    expect(state.view).toEqual(was.view);
  });

  it("solves a linked view again and keeps its curves", () => {
    const solver = colour();
    const was = setMaster(startState(solver, START), BENT);
    const stored = JSON.parse(JSON.stringify(was.view));
    // Numbers from some other image: they must not be used
    stored.channels[0].black = 0.4;
    stored.channels[0].white = 0.6;

    const state = startState(solver, { ...START, view: stored });
    expect(state.view).toEqual(was.view);
  });

  it("ignores a view for other channels, or anything that is not a view", () => {
    const solver = colour();
    const fresh = startState(solver, START);
    const monoView = startState(mono(), START).view;

    expect(startState(solver, { ...START, view: monoView })).toEqual(fresh);
    expect(startState(solver, { ...START, view: { channels: 3 } })).toEqual(
      fresh,
    );
    expect(startState(solver, { ...START, view: null })).toEqual(fresh);
  });
});

describe("the histogram behind a curve", () => {
  it("puts the samples where the stretch puts them", () => {
    const plane = new Float32Array(700).fill(0.25);
    // Identity stretch: every sample lands in the bin for 0.25
    const h = stretchedHistogram32(
      plane,
      { black: 0, white: 1, mid: 0.5 },
      4,
      1,
    );
    expect(Array.from(h)).toEqual([0, 1, 0, 0]);
    // Black at 0.25 sends them all to the first bin
    const clipped = stretchedHistogram32(
      plane,
      { black: 0.25, white: 1, mid: 0.5 },
      4,
      1,
    );
    expect(Array.from(clipped)).toEqual([1, 0, 0, 0]);
    // A low midtone lifts them
    const lifted = stretchedHistogram32(
      plane,
      { black: 0, white: 1, mid: 0.05 },
      4,
      1,
    );
    expect(Array.from(lifted)).toEqual([0, 0, 0, 1]);
  });
});

describe("highlight protection", () => {
  it("is off until it is switched on, and is part of the view", () => {
    const state = startState(colour(), START);
    expect(state.view.shoulder).toBeUndefined();
    expect("shoulder" in state.view).toBe(false);
    const on = setShoulder(state, SHOULDER_DEFAULT);
    expect(on.view.shoulder).toBe(0.85);
    // a view stretchinator accepts, so its canvas draws the roll-off
    expect(parseView(on.view)).toEqual(on.view);
    const off = setShoulder(on, null);
    expect(off.view).toEqual(state.view);
  });

  it("stays inside what a recipe accepts", () => {
    const state = startState(colour(), START);
    expect(setShoulder(state, 0.2).view.shoulder).toBe(0.5);
    expect(setShoulder(state, 1).view.shoulder).toBe(0.99);
  });

  it("survives the sliders, a switch of mode and new pixels", () => {
    const solver = colour();
    let state = setShoulder(startState(solver, START), 0.8);
    state = setLinkedParams(state, solver, { bgPercent: 0.3 });
    state = setColour(state, { saturation: 1.5 });
    state = setLinked(state, solver, false);
    state = setLinked(state, solver, true);
    expect(state.view.shoulder).toBe(0.8);
    // The gradient switch fetches new pixels and starts again from the view
    const again = startState(solver, {
      bgPercent: state.bgPercent,
      sigma: state.sigma,
      greenRemoval: state.view.greenRemoval,
      saturation: state.view.saturation,
      view: state.view,
    });
    expect(again.view.shoulder).toBe(0.8);
  });

  it("opens with the last run's when that was a plain stretch", () => {
    const state = startState(colour(), { ...START, shoulder: 0.9 });
    expect(state.view.shoulder).toBe(0.9);
    // a level no recipe could hold is not opened on
    expect(
      startState(colour(), { ...START, shoulder: 0.2 }).view.shoulder,
    ).toBeUndefined();
  });

  it("is sent: the view goes with Apply, though there are no curves", () => {
    const state = startState(colour(), START);
    expect(isPlain(state.view)).toBe(true);
    expect(applyRequest(state, true).view).toBeUndefined();
    const on = setShoulder(state, 0.85);
    expect(isPlain(on.view)).toBe(false);
    expect(applyRequest(on, true).view).toEqual(on.view);
    expect(
      (applyRequest(on, true).view as { shoulder?: number }).shoulder,
    ).toBe(0.85);
  });

  it("shows in the histogram behind a curve", () => {
    // Samples a strong stretch sends to the very top
    const plane = new Float32Array(700).fill(0.5);
    const stretch = { black: 0, white: 1, mid: 0.01 };
    const plain = stretchedHistogram32(plane, stretch, 20, 1);
    expect(plain[19]).toBe(1);
    const rolled = stretchedHistogram32(
      plane,
      { ...stretch, shoulder: 0.8 },
      20,
      1,
    );
    const at = applyStretch(0.5, { ...stretch, shoulder: 0.8 });
    expect(at).toBeLessThan(0.99);
    expect(rolled[Math.floor(at * 20)]).toBe(1);
    expect(Array.from(rolled).filter((v) => v > 0)).toHaveLength(1);
  });
});

import { describe, it, expect } from "vitest";
import {
  parseStretchPayload,
  computeMtfSolution,
  type StretchPayload,
  type MtfChannelStats,
} from "./mtf-solution";

/** Builds a little-endian `[u32 headerLen][JSON][u32 hist][f32 pixels]` payload. */
function makePayload(
  header: Record<string, unknown>,
  hist: number[] = [],
  pixels: number[] = [],
): ArrayBuffer {
  const json = new TextEncoder().encode(JSON.stringify(header));
  const headerLen = Math.ceil(json.length / 4) * 4;
  const buf = new ArrayBuffer(4 + headerLen + hist.length * 4 + pixels.length * 4);
  const view = new DataView(buf);
  view.setUint32(0, headerLen, true);
  new Uint8Array(buf, 4).set(json);
  let offset = 4 + headerLen;
  for (const h of hist) {
    view.setUint32(offset, h, true);
    offset += 4;
  }
  for (const p of pixels) {
    view.setFloat32(offset, p, true);
    offset += 4;
  }
  return buf;
}

const BASE_HEADER = {
  version: 1,
  width: 2,
  height: 2,
  channels: 1,
  fullWidth: 8,
  fullHeight: 8,
  histBins: 0,
  refChannel: 0,
  greenRemoval: 0,
  saturation: 1,
};

describe("parseStretchPayload", () => {
  it("throws on a buffer shorter than the header length field", () => {
    expect(() => parseStretchPayload(new ArrayBuffer(7))).toThrow(
      "stretch payload truncated",
    );
    expect(() => parseStretchPayload(new ArrayBuffer(0))).toThrow(
      "stretch payload truncated",
    );
  });

  it("throws on an unsupported version", () => {
    const buf = makePayload({ ...BASE_HEADER, version: 2 });
    expect(() => parseStretchPayload(buf)).toThrow(
      "unsupported stretch payload version 2",
    );
  });

  it("reads every header field back from a well-formed mono payload", () => {
    const pixels = [0.25, 0.5, 0.75, 1];
    const payload = parseStretchPayload(makePayload(BASE_HEADER, [], pixels));
    expect(payload.version).toBe(1);
    expect(payload.width).toBe(2);
    expect(payload.height).toBe(2);
    expect(payload.channels).toBe(1);
    expect(payload.fullWidth).toBe(8);
    expect(payload.fullHeight).toBe(8);
    expect(payload.histBins).toBe(0);
    expect(payload.refChannel).toBe(0);
    expect(payload.greenRemoval).toBe(0);
    expect(payload.saturation).toBe(1);
    expect(payload.histogram).toBeNull();
    expect(Array.from(payload.pixels)).toEqual(pixels);
  });

  it("reads the little-endian histogram when histBins is positive", () => {
    const buf = makePayload({ ...BASE_HEADER, histBins: 2 }, [7, 9], [0.5, 0, 0, 0]);
    const payload = parseStretchPayload(buf);
    expect(payload.histBins).toBe(2);
    expect(payload.histogram).not.toBeNull();
    expect(Array.from(payload.histogram as Uint32Array)).toEqual([7, 9]);
  });

  it("throws when the pixel data is shorter than the header claims", () => {
    // Header claims 2×2×1 = 4 float pixels but only 2 follow.
    const buf = makePayload(BASE_HEADER, [], [0.25, 0.5]);
    expect(() => parseStretchPayload(buf)).toThrow(/truncated: need \d+ bytes, got \d+/);
  });

  it("accepts a payload whose pixel data ends exactly at the buffer end", () => {
    const buf = makePayload(BASE_HEADER, [], [0.25, 0.5, 0.75, 1]);
    expect(Array.from(parseStretchPayload(buf).pixels)).toEqual([0.25, 0.5, 0.75, 1]);
  });
});

function monoPayload(stat: MtfChannelStats, channels = 1): StretchPayload {
  return {
    version: 1,
    width: 0,
    height: 0,
    channels,
    fullWidth: 0,
    fullHeight: 0,
    histBins: 0,
    refChannel: 0,
    greenRemoval: 0,
    saturation: 1,
    stats: [stat],
    histogram: null,
    pixels: new Float32Array(0),
  };
}

function colorPayload(
  stats: MtfChannelStats[],
  histogram: Uint32Array,
  refChannel = 0,
  channels = 3,
): StretchPayload {
  return {
    version: 1,
    width: 0,
    height: 0,
    channels,
    fullWidth: 0,
    fullHeight: 0,
    histBins: histogram.length,
    refChannel,
    greenRemoval: 0,
    saturation: 1,
    stats,
    histogram,
    pixels: new Float32Array(0),
  };
}

function stats(median: number, p25: number, mad = 0, count = 100): MtfChannelStats {
  return { median, p25, mad, count };
}

describe("computeMtfSolution — mono", () => {
  it("is the identity when the channel has no valid samples", () => {
    const sol = computeMtfSolution(monoPayload(stats(0.5, 0.25, 0, 0)), 0.25, 0);
    expect(sol).toEqual({ shadows: [0, 0, 0], scale: 1, midtone: 0.5 });
  });

  it("clips at p25 and balances the median to bgPercent (sigma 0)", () => {
    // median 0.5, p25 0.25 → shadow 0.25, scale 4/3, medianNorm 1/3,
    // m = (1/3)(0.25−1)/(2·0.25·(1/3)−0.25−1/3) = 0.6
    const sol = computeMtfSolution(monoPayload(stats(0.5, 0.25)), 0.25, 0);
    expect(sol.shadows[0]).toBe(0.25);
    expect(sol.shadows[1]).toBe(0.25);
    expect(sol.shadows[2]).toBe(0.25);
    expect(sol.scale).toBeCloseTo(4 / 3, 12);
    expect(sol.midtone).toBeCloseTo(0.6, 12);
  });

  it("pushes the shadow to 0 when sigma pulls p25 below zero", () => {
    // p25 − 1·1·1.4826 = 0.1 − 1.4826 < 0 → shadow 0, scale 1, medianNorm 0.5,
    // m = 0.5(0.25−1)/(0.25−0.75) = 0.75
    const sol = computeMtfSolution(monoPayload(stats(0.5, 0.1, 1)), 0.25, 1);
    expect(sol.shadows).toEqual([0, 0, 0]);
    expect(sol.scale).toBe(1);
    expect(sol.midtone).toBeCloseTo(0.75, 12);
  });

  it("returns a neutral midtone when bgPercent is 0", () => {
    const sol = computeMtfSolution(monoPayload(stats(0.5, 0.25)), 0, 0);
    expect(sol.midtone).toBe(0.5);
  });

  it("returns a neutral midtone when the normalized median is 0", () => {
    // median 0, shadow 0 → medianNorm 0, outside the open interval
    const sol = computeMtfSolution(monoPayload(stats(0, 0)), 0.25, 0);
    expect(sol.midtone).toBe(0.5);
  });

  it("clamps a very small bgPercent to the 0.9999 midtone ceiling", () => {
    // medianNorm 0.5, bg 0.00005 → m = 0.5(0.00005−1)/(0.00005−0.5) ≈ 1.00005
    const sol = computeMtfSolution(monoPayload(stats(0.5, 0)), 0.00005, 0);
    expect(sol.midtone).toBeCloseTo(0.9999, 12);
  });

  it("clamps a bgPercent near 1 to the 0.0001 midtone floor", () => {
    // medianNorm 0.5, bg 0.999999 → m = 0.5(−0.000001)/(−0.5) = 1e-6
    const sol = computeMtfSolution(monoPayload(stats(0.5, 0)), 0.999999, 0);
    expect(sol.midtone).toBeCloseTo(0.0001, 10);
  });
});

describe("computeMtfSolution — color", () => {
  it("throws when a color payload has no histogram", () => {
    const payload = {
      ...colorPayload([stats(0.5, 0.4)], new Uint32Array(10)),
      histogram: null,
    };
    expect(() => computeMtfSolution(payload, 0.25, 0)).toThrow(
      "color payload missing histogram",
    );
  });

  it("offset-neutralizes shadows, links the scale, and balances the reference median", () => {
    // residual = min(0.1, 0.2, 0.2) = 0.1 → shadows [0.4, 0.3, 0.5], scale 2.
    // Histogram: 100 counts in bin 5 of 10, threshold 0.3 → mc 0.55,
    // refMedian = (0.55−0.3)·2 = 0.5, m = 0.5(0.25−1)/(0.25−0.75) = 0.75
    const hist = new Uint32Array(10);
    hist[5] = 100;
    const sol = computeMtfSolution(
      colorPayload([stats(0.5, 0.4), stats(0.4, 0.2), stats(0.6, 0.5)], hist, 1),
      0.25,
      0,
    );
    expect(sol.shadows[0]).toBe(0.4);
    expect(sol.shadows[1]).toBeCloseTo(0.3, 12);
    expect(sol.shadows[2]).toBe(0.5);
    expect(sol.scale).toBeCloseTo(2, 12);
    expect(sol.midtone).toBeCloseTo(0.75, 12);
  });

  it("weights the shadow offset by sigma × 1.4826 × mad", () => {
    // residual = min(0.05 + 1·0.1·1.4826, 0.2, 0.2) = 0.19826
    const hist = new Uint32Array(10);
    const sol = computeMtfSolution(
      colorPayload([stats(0.4, 0.35, 0.1), stats(0.5, 0.3), stats(0.8, 0.6)], hist, 0),
      0.25,
      1,
    );
    expect(sol.shadows[0]).toBeCloseTo(0.20174, 12);
    expect(sol.shadows[1]).toBeCloseTo(0.30174, 12);
    expect(sol.shadows[2]).toBeCloseTo(0.60174, 12);
    expect(sol.scale).toBeCloseTo(1 / 0.39826, 3);
    expect(sol.midtone).toBe(0.5); // histogram empty → mc null → refMedian 0
  });

  it("interpolates inside the first non-empty histogram bin", () => {
    // residual 0.1 → shadows [0.35, 0.4, 0.6], scale 2.5.
    // Threshold 0.35 sits inside bin 3 (0.3–0.4): fracAbove 0.5 of 10 counts,
    // first 5 ≥ target 2.5 → mc = 0.35 + (2.5/5)·0.05 = 0.375.
    // refMedian = (0.375−0.35)·2.5 = 0.0625, m = 0.0625(−0.75)/(−0.28125) = 1/6
    const hist = new Uint32Array(10);
    hist[3] = 10;
    const sol = computeMtfSolution(
      colorPayload([stats(0.45, 0.35), stats(0.5, 0.3), stats(0.7, 0.5)], hist, 0),
      0.25,
      0,
    );
    expect(sol.midtone).toBeCloseTo(1 / 6, 12);
  });

  it("falls back to a neutral midtone when nothing lies above the shadow", () => {
    const hist = new Uint32Array(10);
    const sol = computeMtfSolution(
      colorPayload([stats(0.5, 0.4), stats(0.4, 0.2), stats(0.6, 0.5)], hist, 1),
      0.25,
      0,
    );
    expect(sol.midtone).toBe(0.5);
  });

  it("falls back to the last-half-bin median when counts stop short of the target", () => {
    // shadows [1, 0.5, 0.5], scale 1e6. Threshold 1 → last bin, fracAbove 0,
    // total 10 counts in bin 9: the walk never crosses target 5, so the
    // fallback (9.5)/10 = 0.95 is used; refMedian clamps to 0.
    const hist = new Uint32Array(10);
    hist[9] = 10;
    const sol = computeMtfSolution(
      colorPayload([stats(1, 1), stats(0.5, 0.3), stats(0.5, 0.3)], hist, 0),
      0.25,
      0,
    );
    expect(sol.scale).toBe(1e6);
    expect(sol.shadows[0]).toBe(1);
    expect(sol.shadows[1]).toBe(0.5);
    expect(sol.shadows[2]).toBe(0.5);
    expect(sol.midtone).toBe(0.5);
  });

  it("uses the first channel's shadow for a missing third channel (2-channel payloads)", () => {
    // residual = min(0.1, 0.05) = 0.05 → shadows [0.45, 0.55], shadows[2] falls
    // back to 0.45, scale 1/0.45. Histogram bin 6 (0.6–0.7) → mc 0.65,
    // refMedian = (0.65−0.45)·(1/0.45) = 0.2/0.45, m = 12/17.
    const hist = new Uint32Array(10);
    hist[6] = 100;
    const sol = computeMtfSolution(
      colorPayload([stats(0.5, 0.4), stats(0.6, 0.55)], hist, 0, 2),
      0.25,
      0,
    );
    expect(sol.shadows[0]).toBeCloseTo(0.45, 12);
    expect(sol.shadows[1]).toBeCloseTo(0.55, 12);
    expect(sol.shadows[2]).toBeCloseTo(0.45, 12);
    expect(sol.scale).toBeCloseTo(1 / 0.45, 12);
    expect(sol.midtone).toBeCloseTo(12 / 17, 12);
  });
});

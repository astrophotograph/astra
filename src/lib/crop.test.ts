import { describe, expect, it } from "vitest";
import {
  MIN_SIDE,
  WHOLE,
  dragSelection,
  frameSize,
  isWholeFrame,
  minFractions,
  parseCropRect,
  shownRegion,
  toFrameRect,
  type CropRect,
} from "./crop";

const frame = { width: 6224, height: 4168 };
const whole: CropRect = { x: 0, y: 0, w: 6224, h: 4168 };

describe("parseCropRect", () => {
  it("reads what the daemon stores", () => {
    expect(parseCropRect('{"x":58,"y":0,"w":6166,"h":4158}')).toEqual({
      x: 58,
      y: 0,
      w: 6166,
      h: 4158,
    });
  });

  it("reads anything else as no crop", () => {
    for (const text of [
      null,
      undefined,
      "",
      "not json",
      "null",
      '{"x":1,"y":2,"w":3}',
      '{"x":-1,"y":0,"w":64,"h":64}',
      '{"x":0.5,"y":0,"w":64,"h":64}',
      '{"x":0,"y":0,"w":0,"h":64}',
      "[0,0,64,64]",
    ]) {
      expect(parseCropRect(text), String(text)).toBeNull();
    }
  });
});

describe("frameSize", () => {
  it("reads NAXIS1 and NAXIS2 in either stored form", () => {
    expect(
      frameSize(
        JSON.stringify({
          NAXIS1: "Some(IntegerNumber(6224))",
          NAXIS2: "Some(IntegerNumber(4168))",
        }),
      ),
    ).toEqual(frame);
    // A composite's are numbers
    expect(frameSize(JSON.stringify({ NAXIS1: 6166, NAXIS2: 4158 }))).toEqual({
      width: 6166,
      height: 4158,
    });
    expect(
      frameSize(JSON.stringify({ NAXIS1: "6224", NAXIS2: "4168" })),
    ).toEqual(frame);
  });

  it("is null when the size is not there", () => {
    expect(frameSize(null)).toBeNull();
    expect(frameSize("{}")).toBeNull();
    expect(frameSize(JSON.stringify({ NAXIS1: 6224 }))).toBeNull();
    expect(
      frameSize(JSON.stringify({ NAXIS1: "", NAXIS2: "4168" })),
    ).toBeNull();
    expect(frameSize("not json")).toBeNull();
  });
});

describe("shownRegion", () => {
  it("is the crop, or the whole frame without one", () => {
    const crop = { x: 58, y: 0, w: 6166, h: 4158 };
    expect(shownRegion(frame, crop)).toEqual(crop);
    expect(shownRegion(frame, null)).toEqual(whole);
    expect(isWholeFrame(shownRegion(frame, null), frame)).toBe(true);
    expect(isWholeFrame(crop, frame)).toBe(false);
  });

  it("does not trust a crop that is not of this frame", () => {
    expect(shownRegion(frame, { x: 100, y: 0, w: 6224, h: 4168 })).toEqual(
      whole,
    );
  });
});

describe("toFrameRect", () => {
  it("is the whole region for the whole picture", () => {
    expect(toFrameRect(WHOLE, whole)).toEqual(whole);
    const crop = { x: 58, y: 10, w: 6166, h: 4148 };
    expect(toFrameRect(WHOLE, crop)).toEqual(crop);
  });

  it("scales a selection to frame pixels whatever size the picture is shown at", () => {
    // The picture's left 10% and bottom 25% trimmed
    const selection = { left: 0.1, top: 0, right: 1, bottom: 0.75 };
    expect(toFrameRect(selection, whole)).toEqual({
      x: 622,
      y: 0,
      w: 5602,
      h: 3126,
    });
    // Fractions carry no display size: 400 px wide or 1900, the same
    const fromScreen = (displayWidth: number, displayHeight: number) =>
      toFrameRect(
        {
          left: (0.1 * displayWidth) / displayWidth,
          top: 0,
          right: 1,
          bottom: (0.75 * displayHeight) / displayHeight,
        },
        whole,
      );
    expect(fromScreen(400, 268)).toEqual(fromScreen(1900, 1272));
  });

  it("composes with the crop the picture already has", () => {
    const crop = { x: 58, y: 10, w: 6000, h: 4000 };
    expect(
      toFrameRect({ left: 0.5, top: 0.25, right: 1, bottom: 1 }, crop),
    ).toEqual({
      x: 58 + 3000,
      y: 10 + 1000,
      w: 3000,
      h: 3000,
    });
  });

  it("stays inside the region and keeps the smallest size", () => {
    const outside = toFrameRect(
      { left: -0.2, top: -1, right: 1.4, bottom: 2 },
      whole,
    );
    expect(outside).toEqual(whole);
    const sliver = toFrameRect(
      { left: 0.5, top: 0.5, right: 0.5, bottom: 0.5 },
      whole,
    );
    expect(sliver.w).toBe(MIN_SIDE);
    expect(sliver.h).toBe(MIN_SIDE);
    // At the far edge the smallest rectangle is pushed back inside
    const corner = toFrameRect({ left: 1, top: 1, right: 1, bottom: 1 }, whole);
    expect(corner).toEqual({ x: 6224 - 32, y: 4168 - 32, w: 32, h: 32 });
    // Edges given the wrong way round are still a rectangle
    expect(
      toFrameRect({ left: 1, top: 0.75, right: 0.1, bottom: 0 }, whole),
    ).toEqual({
      x: 622,
      y: 0,
      w: 5602,
      h: 3126,
    });
  });
});

describe("dragSelection", () => {
  const min = { x: 0.05, y: 0.05 };

  it("moves one edge for an edge handle and two for a corner", () => {
    expect(dragSelection(WHOLE, "w", 0.1, 0.3, min)).toEqual({
      ...WHOLE,
      left: 0.1,
    });
    expect(dragSelection(WHOLE, "s", 0.3, -0.25, min)).toEqual({
      ...WHOLE,
      bottom: 0.75,
    });
    expect(dragSelection(WHOLE, "se", -0.2, -0.25, min)).toEqual({
      left: 0,
      top: 0,
      right: 0.8,
      bottom: 0.75,
    });
    expect(dragSelection(WHOLE, "nw", 0.1, 0.2, min)).toEqual({
      left: 0.1,
      top: 0.2,
      right: 1,
      bottom: 1,
    });
  });

  it("never leaves the picture", () => {
    expect(dragSelection(WHOLE, "w", -0.5, 0, min).left).toBe(0);
    expect(dragSelection(WHOLE, "e", 0.5, 0, min).right).toBe(1);
    expect(dragSelection(WHOLE, "n", 0, -3, min).top).toBe(0);
    expect(dragSelection(WHOLE, "s", 0, 3, min).bottom).toBe(1);
  });

  it("stops an edge before it meets the one opposite", () => {
    const start = { left: 0.2, top: 0.2, right: 0.6, bottom: 0.6 };
    expect(dragSelection(start, "w", 0.9, 0, min).left).toBeCloseTo(0.55);
    expect(dragSelection(start, "e", -0.9, 0, min).right).toBeCloseTo(0.25);
    expect(dragSelection(start, "n", 0, 0.9, min).top).toBeCloseTo(0.55);
    expect(dragSelection(start, "s", 0, -0.9, min).bottom).toBeCloseTo(0.25);
  });

  it("moves the selection whole and stops it at the edges", () => {
    const start = { left: 0.2, top: 0.2, right: 0.6, bottom: 0.5 };
    const moved = dragSelection(start, "move", 0.1, -0.1, min);
    expect(moved.left).toBeCloseTo(0.3);
    expect(moved.right).toBeCloseTo(0.7);
    expect(moved.top).toBeCloseTo(0.1);
    expect(moved.bottom).toBeCloseTo(0.4);
    const pushed = dragSelection(start, "move", 5, 5, min);
    expect(pushed.right).toBe(1);
    expect(pushed.bottom).toBe(1);
    expect(pushed.right - pushed.left).toBeCloseTo(0.4);
    expect(pushed.bottom - pushed.top).toBeCloseTo(0.3);
  });
});

describe("minFractions", () => {
  it("is 32 frame pixels of the region shown", () => {
    expect(minFractions(whole)).toEqual({ x: 32 / 6224, y: 32 / 4168 });
    expect(minFractions({ x: 0, y: 0, w: 20, h: 64 })).toEqual({
      x: 1,
      y: 0.5,
    });
  });
});

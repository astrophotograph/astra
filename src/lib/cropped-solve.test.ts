import { describe, expect, it } from "vitest";
import {
  cropOf,
  croppedPixel,
  croppedSolve,
  shownSolve,
} from "./cropped-solve";

/** A 6000 x 4000 frame at 3.6 arcsec a pixel (0.001 degrees), north up
 *  and east left, in the top-left pixel frame the daemon's solver writes.
 *  The same numbers as the tests of `composite::store::cropped_plate_solve`
 *  in the daemon: the two must agree. */
const solve = () => ({
  success: true,
  center_ra: 60.0,
  center_dec: 36.0,
  pixel_scale: 3.6,
  rotation: 0.0,
  width_deg: 6.0,
  height_deg: 4.0,
  image_width: 6000,
  image_height: 4000,
  solver: "tetra3",
  wcs: {
    crpix: [3000.0, 2000.0],
    crval: [60.0, 36.0],
    cd: [
      [-0.001, 0.0],
      [0.0, -0.001],
    ],
    pixel_origin: "top-left",
  },
});

// The left 58 columns and bottom 10 rows gone
const crop = { x: 58, y: 0, w: 5942, h: 3990 };

describe("croppedSolve", () => {
  it("keeps the sky and describes the smaller picture", () => {
    const cropped = croppedSolve(solve(), crop);
    expect(cropped.image_width).toBe(5942);
    expect(cropped.image_height).toBe(3990);
    expect(cropped.width_deg).toBeCloseTo(5.942, 9);
    expect(cropped.height_deg).toBeCloseTo(3.99, 9);
    // The same pixel of sky is the reference, 58 columns nearer the edge
    expect(cropped.wcs.crpix).toEqual([2942.0, 2000.0]);
    expect(cropped.wcs.crval).toEqual(solve().wcs.crval);
    expect(cropped.wcs.cd).toEqual(solve().wcs.cd);
    expect(cropped.wcs.pixel_origin).toBe("top-left");
    // The middle moved 29 px right (west: RA falls) and 5 px up (north)
    const west = (29.0 * 0.001) / Math.cos((36 * Math.PI) / 180);
    expect(cropped.center_ra).toBeCloseTo(60.0 - west, 4);
    expect(cropped.center_dec).toBeCloseTo(36.0 + 0.005, 4);
    // What it does not touch is as it was
    for (const key of [
      "pixel_scale",
      "rotation",
      "solver",
      "success",
    ] as const) {
      expect(cropped[key]).toEqual(solve()[key]);
    }
  });

  it("does not change the solution it was given", () => {
    const stored = solve();
    croppedSolve(stored, crop);
    expect(stored).toEqual(solve());
  });

  it("counts rows from the bottom for a solution in a FITS frame", () => {
    const { pixel_origin: _, ...wcs } = solve().wcs;
    const fits = { ...solve(), wcs };
    // The bottom 10 rows gone: the reference pixel is 10 rows lower
    const cropped = croppedSolve(fits, { x: 0, y: 0, w: 6000, h: 3990 });
    expect(cropped.wcs.crpix).toEqual([3000.0, 1990.0]);
    // Without the frame's height in the solution, the one passed is used
    const { image_height: __, ...unsized } = fits;
    expect(
      croppedSolve(unsized, { x: 0, y: 0, w: 6000, h: 3990 }, 4000).wcs.crpix,
    ).toEqual([3000.0, 1990.0]);
    // ... and with neither, the WCS is left alone
    expect(
      croppedSolve(unsized, { x: 0, y: 0, w: 6000, h: 3990 }).wcs.crpix,
    ).toEqual([3000.0, 2000.0]);
  });

  it("gives a solution without a WCS the size and field only", () => {
    const { wcs: _, ...bare } = solve();
    const cropped = croppedSolve(bare, crop);
    expect(cropped.image_width).toBe(5942);
    expect(cropped.width_deg).toBeCloseTo(5.942, 9);
    expect(cropped.center_ra).toBe(60.0);
    expect(cropped.center_dec).toBe(36.0);
    // Without a pixel scale the field shrinks in proportion
    const { pixel_scale: __, ...unscaled } = bare;
    const proportional = croppedSolve(unscaled, crop);
    expect(proportional.width_deg).toBeCloseTo(5.942, 9);
    expect(proportional.height_deg).toBeCloseTo(3.99, 9);
  });
});

describe("shownSolve", () => {
  const metadata = JSON.stringify({
    NAXIS1: "Some(IntegerNumber(6000))",
    NAXIS2: "Some(IntegerNumber(4000))",
  });

  it("is the stored solution for an image without a crop", () => {
    const stored = solve();
    expect(shownSolve(stored, { metadata, crop_rect: null })).toBe(stored);
    expect(shownSolve(stored, { metadata })).toBe(stored);
    // The whole frame is no crop, and a crop of another frame is not trusted
    expect(
      shownSolve(stored, {
        metadata,
        crop_rect: '{"x":0,"y":0,"w":6000,"h":4000}',
      }),
    ).toBe(stored);
    expect(
      shownSolve(stored, {
        metadata,
        crop_rect: '{"x":100,"y":0,"w":6000,"h":4000}',
      }),
    ).toBe(stored);
    // No frame size to check a crop against: left as it is
    expect(
      shownSolve(stored, { metadata: "{}", crop_rect: JSON.stringify(crop) }),
    ).toBe(stored);
  });

  it("is fitted to the crop for an image that has one", () => {
    const shown = shownSolve(solve(), {
      metadata,
      crop_rect: JSON.stringify(crop),
    });
    expect(shown?.image_width).toBe(5942);
    expect(shown?.wcs.crpix).toEqual([2942.0, 2000.0]);
    expect(cropOf({ metadata, crop_rect: JSON.stringify(crop) })).toEqual({
      crop,
      frame: { width: 6000, height: 4000 },
    });
  });

  it("is null when there is no solution", () => {
    expect(shownSolve(null, { metadata })).toBeNull();
    expect(
      shownSolve(undefined, { metadata, crop_rect: JSON.stringify(crop) }),
    ).toBeNull();
  });
});

describe("croppedPixel", () => {
  it("moves a whole-frame position by the crop's corner", () => {
    expect(croppedPixel(1000, 500, { x: 58, y: 10, w: 5942, h: 3990 })).toEqual(
      {
        x: 942,
        y: 490,
      },
    );
    // Left of the crop: outside the picture, for the caller to drop
    expect(
      croppedPixel(20, 500, { x: 58, y: 10, w: 5942, h: 3990 }).x,
    ).toBeLessThan(0);
  });
});

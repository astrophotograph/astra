import { describe, it, expect } from "vitest";
import {
  getImageFootprint,
  calculateBoundingBox,
  calculateCorners,
  pointInPolygon,
  getCollectionColor,
  formatDuration,
  type ImageFootprint,
} from "./sky-map-utils";
import type { Image, Collection } from "@/lib/tauri/commands";

function makeImage(metadata: unknown, overrides: Partial<Image> = {}): Image {
  return {
    id: "img-1",
    user_id: "user-1",
    collection_id: null,
    filename: "m42.fits",
    url: null,
    summary: null,
    description: null,
    content_type: null,
    favorite: false,
    tags: null,
    visibility: null,
    location: null,
    annotations: null,
    // The declared type is string | null, but getImageFootprint also accepts
    // an already-parsed object; cast so the test can use the object form.
    metadata: metadata as string,
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
    thumbnail: null,
    fits_url: null,
    hidden: false,
    ...overrides,
  };
}

const fullPlateSolve = {
  plate_solve: {
    center_ra: 83.6,
    center_dec: -5.4,
    width_deg: 2,
    height_deg: 1.5,
    rotation: 45,
  },
  exposure_time: 120,
};

describe("getImageFootprint", () => {
  it("returns null when the image has no metadata", () => {
    expect(getImageFootprint(makeImage(null))).toBeNull();
  });

  it("returns null when the metadata has no plate_solve", () => {
    expect(getImageFootprint(makeImage({ exposure: 60 }))).toBeNull();
  });

  it("returns null when the metadata string is malformed JSON", () => {
    const image = makeImage(null);
    const bad = { ...image, metadata: "{not json" } as unknown as Image;
    expect(getImageFootprint(bad)).toBeNull();
  });

  it("returns null when center coordinates are missing", () => {
    const image = makeImage({
      plate_solve: { width_deg: 2, height_deg: 1.5 },
    });
    expect(getImageFootprint(image)).toBeNull();
  });

  it("reads a JSON-string metadata field the same as an object", () => {
    const asString = makeImage(JSON.stringify(fullPlateSolve));
    const fp = getImageFootprint(asString);
    expect(fp).not.toBeNull();
    expect(fp!.centerRa).toBe(83.6);
    expect(fp!.widthDeg).toBe(2);
    expect(fp!.exposureSeconds).toBe(120);
  });

  it("extracts center, size, rotation and exposure from a full solution", () => {
    const fp = getImageFootprint(makeImage(fullPlateSolve))!;
    expect(fp.id).toBe("img-1");
    expect(fp.centerRa).toBe(83.6);
    expect(fp.centerDec).toBe(-5.4);
    expect(fp.widthDeg).toBe(2);
    expect(fp.heightDeg).toBe(1.5);
    expect(fp.rotation).toBe(45);
    expect(fp.filename).toBe("m42.fits");
    expect(fp.thumbnail).toBeUndefined();
    expect(fp.exposureSeconds).toBe(120);
  });

  it("returns null when only one of the center coordinates is missing", () => {
    const image = makeImage({ plate_solve: { center_ra: 5 } });
    expect(getImageFootprint(image)).toBeNull();
  });

  it("falls back to ra/dec field names when center_ra is absent", () => {
    const fp = getImageFootprint(
      makeImage({ plate_solve: { ra: 10, dec: 20, width: 2, height: 1 } })
    )!;
    expect(fp.centerRa).toBe(10);
    expect(fp.centerDec).toBe(20);
  });

  it("falls back through the alternate width/height field names", () => {
    const fp = getImageFootprint(
      makeImage({
        plate_solve: {
          center_ra: 1,
          center_dec: 2,
          field_width: 3,
          field_height: 4,
        },
      })
    )!;
    expect(fp.widthDeg).toBe(3);
    expect(fp.heightDeg).toBe(4);
    expect(fp.rotation).toBe(0);
  });

  it("converts arcminute-sized dimensions (>10) to degrees", () => {
    const fp = getImageFootprint(
      makeImage({
        plate_solve: { center_ra: 1, center_dec: 2, width: 120, height: 90 },
      })
    )!;
    expect(fp.widthDeg).toBeCloseTo(2);
    expect(fp.heightDeg).toBeCloseTo(1.5);
  });

  it("does not divide dimensions of 10 or less by 60", () => {
    const fp = getImageFootprint(
      makeImage({
        plate_solve: { center_ra: 1, center_dec: 2, width: 10, height: 10 },
      })
    )!;
    expect(fp.widthDeg).toBe(10);
    expect(fp.heightDeg).toBe(10);
  });

  it("defaults missing dimensions to 1.0 by 0.75 degrees", () => {
    const fp = getImageFootprint(
      makeImage({ plate_solve: { center_ra: 1, center_dec: 2 } })
    )!;
    expect(fp.widthDeg).toBe(1);
    expect(fp.heightDeg).toBeCloseTo(0.75);
  });

  it("passes the collection through to the footprint", () => {
    const collection: Collection = {
      id: "col-1",
      user_id: "user-1",
      name: "Nebulae",
      description: null,
      visibility: "private",
      template: null,
      favorite: false,
      tags: null,
      metadata: null,
      is_synced: true,
      created_at: "2026-01-01T00:00:00Z",
      updated_at: "2026-01-01T00:00:00Z",
      archived: false,
    };
    const fp = getImageFootprint(makeImage(fullPlateSolve), collection)!;
    expect(fp.collectionId).toBe("col-1");
    expect(fp.collectionName).toBe("Nebulae");
  });

  it("uses the image thumbnail when present", () => {
    const fp = getImageFootprint(
      makeImage(fullPlateSolve, { thumbnail: "thumb.png" })
    )!;
    expect(fp.thumbnail).toBe("thumb.png");
  });

  describe("exposure extraction", () => {
    it("prefers total_integration_time over everything else", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        total_integration_time: 500,
        exposure: 10,
        stacked_frames: 20,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(500);
    });

    it("ignores a non-numeric total_integration_time", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        // The type declares a number, but a JSON file can carry a string.
        total_integration_time: "500" as unknown as number,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(0);
    });

    it("multiplies stacked frames by per-frame exposure", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        stacked_frames: 12,
        exposure: 30,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(360);
    });

    it.each([
      ["stackedFrames", "exposure_time", 5, 60, 300],
      ["frames", "exptime", 2, 45.5, 91],
      ["STACKCNT", "exposure", 4, 15, 60],
    ])(
      "reads frames via %s and per-frame via %s",
      (framesKey, exposureKey, frames, perFrame, expected) => {
        const image = makeImage({
          plate_solve: { center_ra: 1, center_dec: 2 },
          [framesKey]: frames,
          [exposureKey]: perFrame,
        });
        expect(getImageFootprint(image)!.exposureSeconds).toBe(expected);
      }
    );

    it("ignores stacked frame counts that are not positive", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        stacked_frames: -5,
        exptime: 30,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(0);
    });

    it("falls back to exposure alone when no frame count is present", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        exposure: 90,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(90);
    });

    it("falls back to exposure_time alone", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        exposure_time: 75,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(75);
    });

    it("ignores zero or negative exposure values", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        exposure: 0,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(0);
      const negative = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        exposure: -5,
      });
      expect(getImageFootprint(negative)!.exposureSeconds).toBe(0);
    });

    it("ignores a non-numeric exposure value", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        exposure: "30" as unknown as number,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(0);
    });

    it("ignores a negative exposure_time value", () => {
      const image = makeImage({
        plate_solve: { center_ra: 1, center_dec: 2 },
        exposure_time: -5,
      });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(0);
    });

    it("parses a Seestar-style stacked filename", () => {
      const image = makeImage(
        { plate_solve: { center_ra: 1, center_dec: 2 } },
        { filename: "Stacked_20_Light_Uranus_30.0s_LP_10.0s Fits.fits" }
      );
      expect(getImageFootprint(image)!.exposureSeconds).toBe(600);
    });

    it("returns 0 when nothing matches", () => {
      const image = makeImage({ plate_solve: { center_ra: 1, center_dec: 2 } });
      expect(getImageFootprint(image)!.exposureSeconds).toBe(0);
    });
  });
});

function fp(ra: number, dec: number, w = 1, h = 1): ImageFootprint {
  return {
    id: "fp",
    centerRa: ra,
    centerDec: dec,
    widthDeg: w,
    heightDeg: h,
    rotation: 0,
    filename: "x.fits",
    exposureSeconds: 1,
  };
}

describe("calculateBoundingBox", () => {
  it("returns the sky centre for an empty list", () => {
    expect(calculateBoundingBox([])).toEqual({ ra: 180, dec: 0, fov: 180 });
  });

  it("centers a single footprint at twice its larger dimension", () => {
    expect(calculateBoundingBox([fp(10, 20, 3, 2)])).toEqual({
      ra: 10,
      dec: 20,
      fov: 6,
    });
  });

  it("centers two footprints midway and pads the span", () => {
    // halfDiag = sqrt(1+1)/2 ~ 0.707, so ra spans 9.2929..30.7071
    const bb = calculateBoundingBox([fp(10, 20), fp(30, 20)]);
    expect(bb.ra).toBeCloseTo(20);
    expect(bb.dec).toBe(20);
    expect(bb.fov).toBeCloseTo((30 + Math.SQRT1_2 - (10 - Math.SQRT1_2)) * 1.5);
  });

  it("caps the field of view at 180 degrees for a 180-degree wrap span", () => {
    // raSpan with padding exceeds 180 (0.707+180.707 = 181.4), so the wrap
    // branch runs. The RA centre is not asserted: the wrap-around centre
    // calculation is under review (see the Forge bug task).
    const bb = calculateBoundingBox([fp(0, 0), fp(180, 0)]);
    expect(bb.fov).toBe(180);
  });

  it("centres footprints straddling RA 0 on the occupied arc, not the gap", () => {
    // sorted [10, 350]: largest gap is 340 (10->350), occupied arc 20 wide
    // starting at 350. Centre = (350 + 20/2) % 360 = 0.
    const bb = calculateBoundingBox([fp(350, 0), fp(10, 0)]);
    expect(((bb.ra % 360) + 360) % 360).toBeCloseTo(0);
    // The wrap branch uses the occupied arc (360 - maxGap = 20) for the span
    expect(bb.fov).toBeCloseTo(30);
  });

  it("centres three footprints straddling RA 0 on the occupied arc", () => {
    // sorted [2, 8, 355]: largest gap is 8->355 (347). Occupied arc is 13
    // wide starting at 355, centre = (355 + 13/2) % 360 = 1.5.
    const bb = calculateBoundingBox([fp(2, 0), fp(8, 0), fp(355, 0)]);
    expect(((bb.ra % 360) + 360) % 360).toBeCloseTo(1.5);
  });

  it("clamps the dec centre to the celestial poles", () => {
    const bb = calculateBoundingBox([fp(10, 120), fp(12, 130)]);
    expect(bb.dec).toBe(90);
  });

  it("clamps fov to at least 1 degree", () => {
    const tiny = [fp(10, 20, 0.01, 0.01), fp(10.001, 20.001, 0.01, 0.01)];
    expect(calculateBoundingBox(tiny).fov).toBeGreaterThanOrEqual(1);
  });

  it("clamps fov to at most 180 degrees", () => {
    const wide = [fp(10, 0, 100, 1), fp(200, 0, 100, 1)];
    expect(calculateBoundingBox(wide).fov).toBe(180);
  });
});

describe("calculateCorners", () => {
  const rad20 = (20 * Math.PI) / 180;
  const k = 1 / Math.cos(rad20); // cos(dec) factor at dec=20

  it("places unrotated corners at centre plus and minus half the size", () => {
    const corners = calculateCorners(10, 20, 4, 2, 0);
    expect(corners[0][0]).toBeCloseTo(10 - 2 * k);
    expect(corners[0][1]).toBe(21);
    expect(corners[1][0]).toBeCloseTo(10 + 2 * k);
    expect(corners[1][1]).toBe(21);
    expect(corners[2][0]).toBeCloseTo(10 + 2 * k);
    expect(corners[2][1]).toBe(19);
    expect(corners[3][0]).toBeCloseTo(10 - 2 * k);
    expect(corners[3][1]).toBe(19);
  });

  it("applies the cos(dec) factor to RA offsets near the pole", () => {
    const corners = calculateCorners(10, 60, 4, 0, 0);
    expect(corners[1][0]).toBeCloseTo(10 + 2 / Math.cos((60 * Math.PI) / 180));
    expect(corners[1][1]).toBe(60);
  });

  it("keeps every corner finite at the celestial pole", () => {
    const corners = calculateCorners(10, 90, 4, 2, 0);
    expect(
      corners.every(([ra]) => Number.isFinite(ra))
    ).toBe(true);
    expect(corners.every(([, dec]) => dec === 89 || dec === 91)).toBe(true);
  });

  it("swaps width and height offsets for a 90 degree rotation", () => {
    const corners = calculateCorners(10, 20, 4, 2, 90);
    const [topLeft, topRight] = corners;
    // (-2, 1) rotated 90 degrees CCW becomes (-1, -2); RA is divided by cos(20)
    expect(topLeft[0]).toBeCloseTo(10 - 1 * k);
    expect(topLeft[1]).toBeCloseTo(18);
    // (2, 1) rotated 90 degrees CCW also becomes (-1, 2)
    expect(topRight[0]).toBeCloseTo(10 - 1 * k);
    expect(topRight[1]).toBeCloseTo(22);
  });
});

describe("pointInPolygon", () => {
  const square: Array<[number, number]> = [
    [0, 0],
    [10, 0],
    [10, 10],
    [0, 10],
  ];

  it("is true for a point inside a square", () => {
    expect(pointInPolygon(5, 5, square)).toBe(true);
  });

  it.each([
    [15, 5],
    [5, 15],
    [-5, 5],
    [5, -5],
  ])("is false for the point (%d, %d) outside the square", (ra, dec) => {
    expect(pointInPolygon(ra, dec, square)).toBe(false);
  });

  it("is false for a point inside a concave notch", () => {
    const concave: Array<[number, number]> = [
      [0, 0],
      [10, 0],
      [10, 10],
      [5, 5],
      [0, 10],
    ];
    expect(pointInPolygon(4, 8, concave)).toBe(false);
    expect(pointInPolygon(2, 5, concave)).toBe(true);
  });

  it("counts an edge point of a square as inside", () => {
    // (5, 0) sits on the bottom edge; ray casting with yi > dec is strict on
    // one side, so the result is well-defined: inside.
    expect(pointInPolygon(5, 0, square)).toBe(true);
  });
});

describe("getCollectionColor", () => {
  it("returns the palette colour at the given index", () => {
    expect(getCollectionColor("c", 0)).toBe("#ff6b6b");
    expect(getCollectionColor("c", 5)).toBe("#dfe6e9");
    expect(getCollectionColor("c", 11)).toBe("#55a3ff");
  });

  it("wraps around the 12-colour palette", () => {
    expect(getCollectionColor("c", 12)).toBe("#ff6b6b");
    expect(getCollectionColor("c", 13)).toBe("#4ecdc4");
    expect(getCollectionColor("c", 24)).toBe("#ff6b6b");
  });

  it("ignores the collection id", () => {
    expect(getCollectionColor("a", 1)).toBe(getCollectionColor("b", 1));
  });
});

describe("formatDuration", () => {
  it("formats zero as 0s", () => {
    expect(formatDuration(0)).toBe("0s");
  });

  it("rounds sub-minute values to whole seconds", () => {
    expect(formatDuration(45)).toBe("45s");
    expect(formatDuration(45.4)).toBe("45s");
  });

  it("formats exactly a minute as 1m", () => {
    expect(formatDuration(60)).toBe("1m");
  });

  it("rounds minute-scale values to whole minutes", () => {
    expect(formatDuration(89)).toBe("1m");
    expect(formatDuration(91)).toBe("2m");
  });

  it("drops whole hours with no leftover minutes", () => {
    expect(formatDuration(3600)).toBe("1h");
    expect(formatDuration(7200)).toBe("2h");
  });

  it("combines hours and minutes", () => {
    expect(formatDuration(3660)).toBe("1h 1m");
    expect(formatDuration(5400)).toBe("1h 30m");
  });

  it("formats days with hours when present", () => {
    expect(formatDuration(86400)).toBe("1d");
    expect(formatDuration(90000)).toBe("1d 1h");
  });

  it("formats days with minutes when there are no whole hours", () => {
    expect(formatDuration(86460)).toBe("1d 1m");
  });
});

describe("getImageFootprint of a cropped image", () => {
  /** A solved 6000 x 4000 stack at 3.6 arcsec a pixel, north up. */
  const solved = (cropRect: string | null): Image =>
    makeImage(
      JSON.stringify({
        NAXIS1: "Some(IntegerNumber(6000))",
        NAXIS2: "Some(IntegerNumber(4000))",
        plate_solve: {
          center_ra: 60.0,
          center_dec: 36.0,
          pixel_scale: 3.6,
          rotation: 0.0,
          width_deg: 6.0,
          height_deg: 4.0,
          image_width: 6000,
          image_height: 4000,
          wcs: {
            crpix: [3000.0, 2000.0],
            crval: [60.0, 36.0],
            cd: [
              [-0.001, 0.0],
              [0.0, -0.001],
            ],
            pixel_origin: "top-left",
          },
        },
      }),
      { crop_rect: cropRect },
    );

  it("is the solved frame without a crop", () => {
    const footprint = getImageFootprint(solved(null));
    expect(footprint?.centerRa).toBe(60.0);
    expect(footprint?.centerDec).toBe(36.0);
    expect(footprint?.widthDeg).toBe(6.0);
    expect(footprint?.heightDeg).toBe(4.0);
  });

  it("is the crop when the image has one", () => {
    // The right half of the frame
    const footprint = getImageFootprint(solved('{"x":3000,"y":0,"w":3000,"h":4000}'));
    expect(footprint?.widthDeg).toBeCloseTo(3.0, 9);
    expect(footprint?.heightDeg).toBeCloseTo(4.0, 9);
    // Its middle is 1500 px right of the frame's: west, so RA falls
    const west = 1.5 / Math.cos((36 * Math.PI) / 180);
    expect(footprint?.centerRa).toBeCloseTo(60.0 - west, 2);
    expect(footprint?.centerDec).toBeCloseTo(36.0, 1);
  });

  it("reads an already-parsed metadata object the same way", () => {
    const image = solved('{"x":3000,"y":0,"w":3000,"h":4000}');
    const parsed = makeImage(JSON.parse(image.metadata as string), {
      crop_rect: image.crop_rect,
    });
    expect(getImageFootprint(parsed)?.widthDeg).toBeCloseTo(3.0, 9);
  });
});

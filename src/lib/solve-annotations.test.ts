import { describe, it, expect } from "vitest";
import {
  angularSeparationDeg,
  isSolveWcs,
  queryObjectsInFovClient,
  wcsPixelScaleArcsec,
  worldToPixel,
  type SolveWcs,
  objectsOfStoredSolve,
} from "./solve-annotations";
import { MESSIER_CATALOG } from "./catalogs";

const m31 = MESSIER_CATALOG.find((e) => e.id === "M31")!;

const diagWcs = (scale = 0.5, center: [number, number] = [100, 30]): SolveWcs => ({
  crpix: [500, 400],
  crval: center,
  // 0.5 deg/px: pixel +x maps east, pixel +y maps north
  cd: [
    [scale, 0],
    [0, scale],
  ],
});

describe("isSolveWcs", () => {
  it("accepts a valid WCS", () => {
    expect(isSolveWcs(diagWcs())).toBe(true);
  });

  it("rejects null, primitives and arrays", () => {
    expect(isSolveWcs(null)).toBe(false);
    expect(isSolveWcs(undefined)).toBe(false);
    expect(isSolveWcs("wcs")).toBe(false);
    expect(isSolveWcs(42)).toBe(false);
    expect(isSolveWcs([500, 400])).toBe(false);
  });

  it("rejects a missing crpix", () => {
    const wcs = diagWcs() as unknown as Record<string, unknown>;
    delete wcs.crpix;
    expect(isSolveWcs(wcs)).toBe(false);
  });

  it("rejects a missing crval", () => {
    const wcs = diagWcs() as unknown as Record<string, unknown>;
    delete wcs.crval;
    expect(isSolveWcs(wcs)).toBe(false);
  });

  it("rejects a missing cd", () => {
    const wcs = diagWcs() as unknown as Record<string, unknown>;
    delete wcs.cd;
    expect(isSolveWcs(wcs)).toBe(false);
  });

  it.each([
    ["wrong length crpix", { crval: [100, 30], cd: [[0, -0.5], [0, 0.5]] } as const],
    ["wrong length crval", { crpix: [500, 400], cd: [[0, -0.5], [0, 0.5]] } as const],
    ["one-element cd row", { crpix: [500, 400], crval: [100, 30], cd: [[0], [0, 0.5]] } as const],
    ["three-element cd row", { crpix: [500, 400], crval: [100, 30], cd: [[0, -0.5, 1], [0, 0.5, 1]] } as const],
    ["one-row cd", { crpix: [500, 400], crval: [100, 30], cd: [[0, -0.5]] } as const],
    ["three-row cd", { crpix: [500, 400], crval: [100, 30], cd: [[0, -0.5], [0, 0.5], [1, 1]] } as const],
  ])("rejects a %s", (_label, partial) => {
    expect(isSolveWcs(partial)).toBe(false);
  });

  it.each([
    ["string", ["a", 400]],
    ["NaN", [NaN, 400]],
    ["Infinity", [500, Infinity]],
    ["-Infinity", [-Infinity, 400]],
  ] as const)("rejects crpix holding a %s", (_label, crpix) => {
    expect(isSolveWcs({ ...diagWcs(), crpix })).toBe(false);
  });

  it.each([
    ["string", ["a", 30]],
    ["NaN", [NaN, 30]],
    ["Infinity", [100, Infinity]],
  ] as const)("rejects crval holding a %s", (_label, crval) => {
    expect(isSolveWcs({ ...diagWcs(), crval })).toBe(false);
  });

  it.each([
    ["string", [["a", -0.5], [0, 0.5]]],
    ["NaN", [[NaN, -0.5], [0, 0.5]]],
    ["Infinity", [[0, Infinity], [0, 0.5]]],
  ] as const)("rejects cd holding a %s", (_label, cd) => {
    expect(isSolveWcs({ ...diagWcs(), cd })).toBe(false);
  });
});

describe("worldToPixel", () => {
  it("lands the reference point on crpix", () => {
    const wcs = diagWcs();
    const px = worldToPixel(wcs, wcs.crval[0], wcs.crval[1])!;
    expect(px.x).toBeCloseTo(500);
    expect(px.y).toBeCloseTo(400);
  });

  it("maps one pixel east to the CD first column with a diagonal CD", () => {
    // dec 0 so a degree of RA is a degree on the sky
    const wcs = diagWcs(0.5, [100, 0]);
    const px = worldToPixel(wcs, wcs.crval[0] + 0.5, wcs.crval[1])!;
    expect(px.x).toBeCloseTo(501);
    expect(px.y).toBeCloseTo(400);
  });

  it("maps one pixel north to the CD second column with a diagonal CD", () => {
    const wcs = diagWcs(0.5, [100, 0]);
    const px = worldToPixel(wcs, wcs.crval[0], wcs.crval[1] + 0.5)!;
    expect(px.x).toBeCloseTo(500);
    expect(px.y).toBeCloseTo(401);
  });

  it("honours a mirrored CD: east lands -x, north lands +y", () => {
    const s = 0.01; // deg per pixel; small so the tangent plane is linear
    const wcs: SolveWcs = {
      crpix: [100, 100],
      crval: [10, 20],
      cd: [
        [-s, 0],
        [0, s],
      ],
    };
    const east = worldToPixel(wcs, 10.01, 20)!;
    // at dec 20 a degree of RA spans cos(20°) on the sky
    const cosDec0 = Math.cos((20 * Math.PI) / 180);
    expect(east.x).toBeCloseTo(100 - cosDec0, 6);
    expect(east.y).toBeCloseTo(100, 4);
    const north = worldToPixel(wcs, 10, 20.01)!;
    expect(north.x).toBeCloseTo(100);
    expect(north.y).toBeCloseTo(101);
  });

  it("applies the full CD matrix, including off-diagonal terms", () => {
    // rotated 90+45 degrees: r = s/sqrt(2) keeps the pixel scale at s
    const r = 0.01;
    const wcs: SolveWcs = {
      crpix: [100, 100],
      crval: [10, 0],
      cd: [
        [-r, -r],
        [r, -r],
      ],
    };
    expect(worldToPixel(wcs, 10, 0)).toEqual({ x: 100, y: 100 });
    // a step east and north splits evenly between both columns of the CD
    const px = worldToPixel(wcs, 10.01, 0.01)!;
    expect(px.x).toBeCloseTo(100, 6);
    expect(px.y).toBeCloseTo(99, 6);
  });

  it("returns null for a point more than 90 degrees from the reference", () => {
    const wcs = diagWcs();
    expect(worldToPixel(wcs, 280, 30)).toBeNull();
    expect(worldToPixel(wcs, 100, -60)).toBeNull();
  });

  it("returns null for a singular CD", () => {
    const wcs: SolveWcs = {
      crpix: [500, 400],
      crval: [100, 30],
      cd: [
        [0, 0],
        [0, 0],
      ],
    };
    expect(worldToPixel(wcs, 100.5, 30)).toBeNull();
  });
});

describe("wcsPixelScaleArcsec", () => {
  it("reads the same scale off a diagonal and a rotated CD of the same size", () => {
    const s = 0.01; // deg/px
    const diag: SolveWcs = {
      crpix: [500, 400],
      crval: [100, 30],
      cd: [
        [s, 0],
        [0, s],
      ],
    };
    const r = Math.SQRT1_2 * s;
    const rotated: SolveWcs = {
      crpix: [500, 400],
      crval: [100, 30],
      cd: [
        [-r, -r],
        [r, -r],
      ],
    };
    expect(wcsPixelScaleArcsec(diag)).toBeCloseTo(wcsPixelScaleArcsec(rotated));
    expect(wcsPixelScaleArcsec(diag)).toBeCloseTo(s * 3600);
  });
});

describe("angularSeparationDeg", () => {
  it("gives 0 for identical points", () => {
    expect(angularSeparationDeg(10.68, 41.27, 10.68, 41.27)).toBeCloseTo(0);
  });

  it("gives 1 for one degree of declination", () => {
    expect(angularSeparationDeg(10, 41, 10, 42)).toBeCloseTo(1, 10);
  });

  it("gives about 0.5 for one degree of RA at Dec 60", () => {
    expect(angularSeparationDeg(10, 60, 11, 60)).toBeCloseTo(0.5, 5);
  });

  it("gives 180 for antipodal points", () => {
    expect(angularSeparationDeg(10, 0, 190, 0)).toBeCloseTo(180, 5);
  });

  it("handles a pair spanning RA 0/360", () => {
    expect(angularSeparationDeg(359.5, 30, 0.5, 30)).toBeCloseTo(Math.cos((30 * Math.PI) / 180), 5);
  });
});

describe("queryObjectsInFovClient", () => {
  it("finds M31 in a field centred on it", () => {
    const objects = queryObjectsInFovClient(m31.ra, m31.dec, 4, 4);
    const m31Hit = objects.find((o) => o.name === "M31");
    expect(m31Hit).toBeDefined();
    expect(m31Hit!.catalog).toBe("Messier");
    expect(m31Hit!.ra).toBeCloseTo(m31.ra, 6);
    expect(m31Hit!.dec).toBeCloseTo(m31.dec, 6);
  });

  it("does not also list M31 under its NGC number", () => {
    const objects = queryObjectsInFovClient(m31.ra, m31.dec, 4, 4);
    expect(objects.filter((o) => o.name === "M31").length).toBe(1);
    // whatever the alias is, no other entry within 2 arcmin survives
    for (const alias of m31.aliases ?? []) {
      expect(objects.find((o) => o.name === alias)).toBeUndefined();
    }
  });

  it("returns an empty list for an empty patch of sky", () => {
    const objects = queryObjectsInFovClient(0, 89.9, 1, 0.1);
    expect(objects).toEqual([]);
  });

  it("sorts brightest first and caps at 50 for a very wide field", () => {
    const objects = queryObjectsInFovClient(180, 0, 360, 180);
    expect(objects.length).toBeLessThanOrEqual(50);
    expect(objects.length).toBe(50);
    for (let i = 1; i < objects.length; i++) {
      expect(objects[i].magnitude!).toBeGreaterThanOrEqual(objects[i - 1].magnitude!);
    }
    expect(objects[0].magnitude!).toBeLessThanOrEqual(objects[49].magnitude!);
  }, 30000);

  it("counts an object straddling the field edge via its own radius", () => {
    // M31 is 178 arcmin across, half of which (1.483 deg) pads the 3x3 deg
    // field: its centre lies 2.5 deg east of the field centre — outside the
    // bare half-width of 1.5 deg (projected: 1.878 deg) but inside the padded
    // 2.983 deg
    const objects = queryObjectsInFovClient(m31.ra - 2.5, m31.dec, 3, 3);
    const m31Hit = objects.find((o) => o.name === "M31");
    expect(m31Hit).toBeDefined();
    expect(m31Hit!.ra).toBeCloseTo(m31.ra, 6);
    expect(m31Hit!.dec).toBeCloseTo(m31.dec, 6);
  });

  it("counts an object straddling the top or bottom edge via its own radius", () => {
    // same padding on the declination axis: M31's centre is 2.5 deg south of
    // the field centre, outside the bare half-height but inside the padded one
    const objects = queryObjectsInFovClient(m31.ra, m31.dec + 2.5, 3, 3);
    const m31Hit = objects.find((o) => o.name === "M31");
    expect(m31Hit).toBeDefined();
    expect(m31Hit!.dec).toBeCloseTo(m31.dec, 6);
  });

  it("wraps field centres near RA 360 back across RA 0", () => {
    // C106 (47 Tucanae, RA 2.79) is 356.7 deg of RA from the field centre —
    // only 3.3 deg once wrapped past RA 0
    const objects = queryObjectsInFovClient(359.5, -72.0833, 4, 4);
    const c106 = objects.find((o) => o.name === "C106");
    expect(c106).toBeDefined();
    expect(c106!.ra).toBeCloseTo(2.7917, 4);
    expect(c106!.dec).toBeCloseTo(-72.0833, 4);
  });

  it("turns null NGC/IC fields into undefined optional properties", () => {
    // NGC 1: commonName null; NGC 8: size null; NGC 30: magnitude null
    const ngc = queryObjectsInFovClient(2.0, 26, 2, 9);
    const ngc1 = ngc.find((o) => o.name === "NGC1");
    expect(ngc1?.catalog).toBe("NGC");
    expect(ngc1?.commonName).toBeUndefined();
    const ngc8 = ngc.find((o) => o.name === "NGC8");
    expect(ngc8?.size).toBeUndefined();
    expect(ngc8?.sizeArcmin).toBeUndefined();
    const ngc30 = ngc.find((o) => o.name === "NGC30");
    expect(ngc30?.magnitude).toBeUndefined();
    // IC 2: commonName null; IC 45: magnitude, size and commonName all null
    const ic2 = queryObjectsInFovClient(2.7537, -12.8229, 1, 1).find(
      (o) => o.name === "IC2",
    );
    expect(ic2?.catalog).toBe("IC");
    expect(ic2?.commonName).toBeUndefined();
    const ic45 = queryObjectsInFovClient(10.6514, 29.6552, 1, 1).find(
      (o) => o.name === "IC45",
    );
    expect(ic45?.magnitude).toBeUndefined();
    expect(ic45?.size).toBeUndefined();
    expect(ic45?.commonName).toBeUndefined();
  });

  it("places M31 near crpix when a WCS is given", () => {
    // the WCS reference must be the field centre for M31 to land on crpix
    const wcs = diagWcs(0.5, [m31.ra, m31.dec]);
    const objects = queryObjectsInFovClient(m31.ra, m31.dec, 2, 2, wcs);
    const m31Hit = objects.find((o) => o.name === "M31");
    expect(m31Hit).toBeDefined();
    expect(m31Hit!.pixelX).toBeCloseTo(wcs.crpix[0], 1);
    expect(m31Hit!.pixelY).toBeCloseTo(wcs.crpix[1], 1);
  });

  it("drops objects outside the frame when a WCS is given", () => {
    // 0.005 deg/px: the 1000x800px frame is 5x4 degrees, so the sky outside
    // the frame is real sky, not the whole hemisphere
    const wcs = diagWcs(0.005, [m31.ra, m31.dec]);
    // Narrow frame: only objects landing within crpix*2 pixels survive.
    const objects = queryObjectsInFovClient(m31.ra, m31.dec, 4, 4, wcs);
    for (const o of objects) {
      expect(o.pixelX!).toBeGreaterThanOrEqual(-1);
      expect(o.pixelX!).toBeLessThanOrEqual(wcs.crpix[0] * 2 + 1);
      expect(o.pixelY!).toBeGreaterThanOrEqual(-1);
      expect(o.pixelY!).toBeLessThanOrEqual(wcs.crpix[1] * 2 + 1);
    }
    // a point 5 degrees north of centre is off the 5x4-degree frame
    expect(objects.find((o) => o.dec > m31.dec + 4)).toBeUndefined();
  });

  it("gives a sized object a pixel radius and keeps it while it straddles the frame edge", () => {
    // 0.005 deg/px: 1000x800px frame is 5x4 deg, M31 radius is 296.7px.
    // The field centre sits 1.5 deg south and ~2.6 projected deg east of M31,
    // so M31 lands at (1020, 710) — outside the bare frame, inside the
    // radius-padded one.
    const s = 0.005;
    const raOff = (2.6 / Math.cos((m31.dec * Math.PI) / 180)) * -1;
    const wcs = diagWcs(s, [m31.ra + raOff, m31.dec - 1.5]);
    const objects = queryObjectsInFovClient(m31.ra + raOff, m31.dec - 1.5, 4, 4, wcs);
    const m31Hit = objects.find((o) => o.name === "M31");
    expect(m31Hit).toBeDefined();
    expect(m31Hit!.radiusPx).toBeCloseTo((178 * 60) / 2 / (s * 3600), 3);
    expect(m31Hit!.pixelX).toBeGreaterThan(wcs.crpix[0] * 2);
    expect(m31Hit!.pixelX).toBeLessThan(wcs.crpix[0] * 2 + m31Hit!.radiusPx!);
    expect(m31Hit!.pixelY).toBeGreaterThan(400);
    expect(m31Hit!.pixelY).toBeLessThan(wcs.crpix[1] * 2 + m31Hit!.radiusPx!);
  });

  it("takes the frame's size when the reference pixel is not its centre", () => {
    // A solution cut to a crop: the 1000x800 frame lost columns on the
    // left, so the reference pixel (the old centre) is no longer in the
    // middle. The cut is made just right of the leftmost object, which is
    // therefore lost, and the others move left with the frame.
    const s = 0.005;
    const whole = diagWcs(s, [m31.ra, m31.dec]);
    const before = queryObjectsInFovClient(m31.ra, m31.dec, 5, 4, whole);
    const rightEdge = (o: { pixelX?: number; radiusPx?: number }) =>
      o.pixelX! + (o.radiusPx ?? 0);
    const cutAt = Math.ceil(Math.min(...before.map(rightEdge))) + 1;
    expect(cutAt).toBeLessThan(900);
    const cut: SolveWcs = { ...whole, crpix: [whole.crpix[0] - cutAt, whole.crpix[1]] };
    const frame = { width: 1000 - cutAt, height: 800 };

    const objects = queryObjectsInFovClient(m31.ra, m31.dec, 5, 4, cut, frame);
    const kept = before.filter((o) => rightEdge(o) - cutAt >= 0);
    expect(kept.length).toBe(before.length - 1);
    expect(objects.map((o) => o.name).sort()).toEqual(kept.map((o) => o.name).sort());
    for (const o of objects) {
      const was = before.find((b) => b.name === o.name)!;
      expect(o.pixelX!).toBeCloseTo(was.pixelX! - cutAt, 6);
      expect(o.pixelY!).toBeCloseTo(was.pixelY!, 6);
      expect(o.radiusPx).toBe(was.radiusPx);
    }

    // Without the size the frame is taken to be twice the reference pixel
    // (which is right only while that pixel is the centre)
    const assumedWidth = cut.crpix[0] * 2;
    const assumed = queryObjectsInFovClient(m31.ra, m31.dec, 5, 4, cut);
    const inAssumed = before.filter((o) => {
      const pad = o.radiusPx ?? 0;
      const x = o.pixelX! - cutAt;
      return x >= -pad && x <= assumedWidth + pad;
    });
    expect(assumed.map((o) => o.name).sort()).toEqual(inAssumed.map((o) => o.name).sort());
    // A frame size that is not one is ignored
    expect(
      queryObjectsInFovClient(m31.ra, m31.dec, 5, 4, whole, { width: 0, height: 0 }),
    ).toEqual(before);
  });
});

describe("objectsOfStoredSolve", () => {
  const s = 0.005;
  const wcs = diagWcs(s, [m31.ra, m31.dec]);
  const stored = (extra: Record<string, unknown> = {}) =>
    JSON.stringify({
      NAXIS1: 1000,
      NAXIS2: "Some(IntegerNumber(800))",
      plate_solve: {
        center_ra: m31.ra,
        center_dec: m31.dec,
        width_deg: 5,
        height_deg: 4,
        wcs,
      },
      ...extra,
    });

  it("places the objects of a stored solution in the image's frame", () => {
    const objects = objectsOfStoredSolve(stored())!;
    expect(objects).toEqual(queryObjectsInFovClient(m31.ra, m31.dec, 5, 4, wcs));
    const hit = objects.find((o) => o.name === "M31")!;
    expect(hit.pixelX).toBeCloseTo(500, 1);
    expect(hit.pixelY).toBeCloseTo(400, 1);
  });

  it("uses the frame the metadata names, not twice the reference pixel", () => {
    const cut = { ...wcs, crpix: [wcs.crpix[0] - 300, wcs.crpix[1]] };
    const objects = objectsOfStoredSolve(
      JSON.stringify({
        NAXIS1: 700,
        NAXIS2: 800,
        plate_solve: {
          center_ra: m31.ra,
          center_dec: m31.dec,
          width_deg: 3.5,
          height_deg: 4,
          wcs: cut,
        },
      }),
    )!;
    expect(objects).toEqual(
      queryObjectsInFovClient(m31.ra, m31.dec, 3.5, 4, cut as SolveWcs, {
        width: 700,
        height: 800,
      }),
    );
  });

  it("works from the centre and field alone when there is no WCS", () => {
    const objects = objectsOfStoredSolve(
      JSON.stringify({
        plate_solve: { center_ra: m31.ra, center_dec: m31.dec, width_deg: 2, height_deg: 2 },
      }),
    )!;
    expect(objects.find((o) => o.name === "M31")).toBeDefined();
    expect(objects[0].pixelX).toBeUndefined();
  });

  it("is null without a solution to place them with", () => {
    expect(objectsOfStoredSolve(null)).toBeNull();
    expect(objectsOfStoredSolve("not json")).toBeNull();
    expect(objectsOfStoredSolve(JSON.stringify({ NAXIS1: 10 }))).toBeNull();
    expect(objectsOfStoredSolve(JSON.stringify({ plate_solve: null }))).toBeNull();
    expect(
      objectsOfStoredSolve(JSON.stringify({ plate_solve: { center_ra: 10 } })),
    ).toBeNull();
  });
});

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  raHoursToDegrees,
  calculateAltAz,
  getDirection,
  isAboveHorizon,
  findMaxAltitude,
  calculateVisibilityWindow,
  VisibilityRecommender,
  getRecommender,
  getAvailableRecommenders,
  RECOMMENDERS,
} from "./recommendations";
import type { CatalogTarget, RecommendationContext } from "./recommendations";
import type { HorizonProfile } from "./astronomy-utils";

// Reference moment: J2000 epoch. At 2000-01-01T12:00:00Z the Greenwich mean
// sidereal time is 18h41m50.55s, so an object of RA 18.697374558h sits exactly
// on the meridian for an observer at longitude 0.
const J2000 = new Date("2000-01-01T12:00:00Z");
const GMST_AT_J2000_H = 18.697374558;
// One day later GMST has advanced by 24.06570982441908 h (mod 24).
const GMST_NEXT_DAY_H = 18.76308438241908;

/**
 * Find the RA (hours) whose object is highest in the sky at `time`, i.e. the
 * RA on the meridian at that moment. Grid step 0.0005 h keeps the transit
 * error far below the assertion tolerances.
 */
function findTransitRa(dec: number, lat: number, lon: number, time: Date): number {
  let bestRa = 0;
  let bestAlt = -90;
  for (let ra = 0; ra < 24; ra += 0.0005) {
    const { altitude } = calculateAltAz(ra, dec, lat, lon, time);
    if (altitude > bestAlt) {
      bestAlt = altitude;
      bestRa = ra;
    }
  }
  return bestRa;
}

describe("raHoursToDegrees", () => {
  it.each([
    [0, 0],
    [6, 90],
    [12, 180],
    [23.5, 352.5],
  ])("converts %f hours to %f degrees", (hours, expected) => {
    expect(raHoursToDegrees(hours)).toBeCloseTo(expected, 9);
  });
});

describe("calculateAltAz", () => {
  it("gives a pole object an altitude equal to the observer's latitude at any time", () => {
    const { altitude } = calculateAltAz(7, 90, 40, 100, J2000);
    expect(altitude).toBeCloseTo(40, 6);
  });

  it("puts an object at J2000 sidereal time on the meridian: altitude 90-|lat-dec|, azimuth due south", () => {
    const { altitude, azimuth } = calculateAltAz(GMST_AT_J2000_H, 20, 40, 0, J2000);
    expect(altitude).toBeCloseTo(70, 4);
    expect(azimuth).toBeCloseTo(180, 4);
  });

  it("advances the meridian by 24.06570982441908 h per day", () => {
    const nextDay = new Date("2000-01-02T12:00:00Z");
    const { altitude, azimuth } = calculateAltAz(GMST_NEXT_DAY_H, 20, 40, 0, nextDay);
    expect(altitude).toBeCloseTo(70, 4);
    expect(azimuth).toBeCloseTo(180, 4);
  });

  it("shifts local sidereal time by longitude (1 h per 15 degrees)", () => {
    // At longitude 90 E the meridian RA is GMST + 6 h.
    const { altitude, azimuth } = calculateAltAz(
      (GMST_AT_J2000_H + 6) % 24,
      20,
      40,
      90,
      J2000
    );
    expect(altitude).toBeCloseTo(70, 4);
    expect(azimuth).toBeCloseTo(180, 4);
  });

  it("has a circumpolar object transit due north of a northern observer", () => {
    // Dec 85 at lat 40 transits at altitude 90-|40-85| = 45 with azimuth 0.
    const { altitude, azimuth } = calculateAltAz(GMST_AT_J2000_H, 85, 40, 0, J2000);
    expect(altitude).toBeCloseTo(45, 4);
    expect(azimuth).toBeCloseTo(0, 4);
  });

  it("is east of the meridian before transit and west after", () => {
    const mid = new Date("2026-03-15T18:00:00Z");
    const transitRa = findTransitRa(20, 40, 0, mid);
    // Before transit the object is east of the meridian (RA greater than the
    // meridian RA); 6 h away (hour angle 90 degrees), dec 20 / lat 40 gives
    // azimuth 74.4 east and 285.6 west, with equal altitudes.
    const before = calculateAltAz(transitRa + 6, 20, 40, 0, mid);
    const after = calculateAltAz(transitRa - 6, 20, 40, 0, mid);
    expect(before.azimuth).toBeCloseTo(74.4, 1);
    expect(before.azimuth).toBeLessThan(180);
    expect(after.azimuth).toBeCloseTo(285.6, 1);
    expect(after.azimuth).toBeGreaterThan(180);
    expect(before.altitude).toBeCloseTo(after.altitude, 2);
  });

  it("peaks on the meridian: altitude 90-|lat-dec|, found by searching RA", () => {
    const mid = new Date("2026-03-15T18:00:00Z");
    const transitRa = findTransitRa(20, 40, 0, mid);
    const { altitude, azimuth } = calculateAltAz(transitRa, 20, 40, 0, mid);
    expect(altitude).toBeCloseTo(70, 3);
    expect(azimuth).toBeCloseTo(180, 0.05);
  });
});

describe("getDirection", () => {
  const points = [
    "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE",
    "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW",
  ];

  it.each(points.map((dir, k) => [k * 22.5, dir] as const))(
    "gives %f degrees the point %s",
    (azimuth, expected) => {
      expect(getDirection(azimuth)).toBe(expected);
    }
  );

  it.each([
    [0, "N"],
    [359, "N"],
    [360, "N"],
    [11.2, "N"],
    [11.25, "NNE"],
    [11.3, "NNE"],
    [348.65, "NNW"],
    [348.75, "N"],
    [348.85, "N"],
  ] as const)("maps the boundary %f to %s", (azimuth, expected) => {
    expect(getDirection(azimuth)).toBe(expected);
  });
});

describe("isAboveHorizon", () => {
  it("uses the mathematical horizon when no profile is given", () => {
    expect(isAboveHorizon(-0.5, 90)).toBe(false);
    expect(isAboveHorizon(0, 90)).toBe(false);
    expect(isAboveHorizon(0.5, 90)).toBe(true);
  });

  it("compares against the interpolated horizon at a profile point's azimuth", () => {
    const horizon: HorizonProfile = {
      points: [
        { azimuth: 0, altitude: 10 },
        { azimuth: 180, altitude: 20 },
      ],
    };
    // Interpolated horizon at azimuth 90 is 15.
    expect(isAboveHorizon(14.9, 90, horizon)).toBe(false);
    expect(isAboveHorizon(15, 90, horizon)).toBe(false);
    expect(isAboveHorizon(15.1, 90, horizon)).toBe(true);
    // Exactly at a profile point the threshold is that point's altitude.
    expect(isAboveHorizon(19.9, 180, horizon)).toBe(false);
    expect(isAboveHorizon(20.1, 180, horizon)).toBe(true);
  });

  it("interpolates across the 360-degree wrap in both directions", () => {
    // Between azimuths 180 and 350 the segment does not cross north, but the
    // bracket logic takes the wrap path when no point's azimuth is <= 100.
    const wrap: HorizonProfile = {
      points: [
        { azimuth: 180, altitude: 20 },
        { azimuth: 350, altitude: 30 },
      ],
    };
    // Horizon altitude at azimuth 100 interpolates from 350°/30° towards
    // 180°/20°: 30 - (110/190)*10 = 24.21.
    expect(isAboveHorizon(24.1, 100, wrap)).toBe(false);
    expect(isAboveHorizon(24.3, 100, wrap)).toBe(true);
    // Between azimuths 180 and 0 the segment does cross north: at azimuth 270
    // the horizon is halfway between 20 and 10, i.e. 15.
    const across: HorizonProfile = {
      points: [
        { azimuth: 0, altitude: 10 },
        { azimuth: 180, altitude: 20 },
      ],
    };
    expect(isAboveHorizon(14.9, 270, across)).toBe(false);
    expect(isAboveHorizon(15.1, 270, across)).toBe(true);
  });
});

describe("findMaxAltitude", () => {
  const start = new Date("2026-03-15T18:00:00Z");

  it("returns a 15-minute step within 12 hours of the start", () => {
    const { maxAltitudeTime } = findMaxAltitude(5, 20, 40, 0, start);
    const offsetMs = maxAltitudeTime.getTime() - start.getTime();
    expect(offsetMs).toBeGreaterThanOrEqual(0);
    expect(offsetMs).toBeLessThanOrEqual(47 * 15 * 60 * 1000);
    expect(offsetMs % (15 * 60 * 1000)).toBe(0);
  });

  it("reports the altitude of the returned step and one not exceeded at any other step", () => {
    const { maxAltitude, maxAltitudeTime } = findMaxAltitude(5, 20, 40, 0, start);
    expect(maxAltitude).toBeCloseTo(
      calculateAltAz(5, 20, 40, 0, maxAltitudeTime).altitude,
      9
    );
    for (let i = 0; i < 48; i++) {
      const t = new Date(start.getTime() + i * 15 * 60 * 1000);
      expect(maxAltitude).toBeGreaterThanOrEqual(
        calculateAltAz(5, 20, 40, 0, t).altitude - 1e-9
      );
    }
  });

  it("peaks at the transit inside the window with altitude 90-|lat-dec|", () => {
    const transitRa = findTransitRa(20, 40, 0, new Date(start.getTime() + 6 * 3600000));
    const { maxAltitude, maxAltitudeTime } = findMaxAltitude(transitRa, 20, 40, 0, start);
    expect(maxAltitude).toBeCloseTo(70, 1);
    expect(Math.abs(maxAltitudeTime.getTime() - (start.getTime() + 6 * 3600000)))
      .toBeLessThan(8 * 60 * 1000);
  });
});

describe("calculateVisibilityWindow", () => {
  const windowStart = new Date("2026-06-01T20:00:00Z");
  const windowEnd = new Date("2026-06-02T10:00:00Z"); // 14 h later
  const spanHours = (windowEnd.getTime() - windowStart.getTime()) / 3600000;

  it("keeps a circumpolar object visible for the whole window", () => {
    // Dec 85 at lat 40 never drops below altitude 35, so it is above 0
    // throughout. Place the transit at the window middle so the peak is hit.
    const mid = new Date(windowStart.getTime() + spanHours * 1800000);
    const transitRa = findTransitRa(85, 40, 0, mid);
    const v = calculateVisibilityWindow(transitRa, 85, 40, 0, 0, undefined, windowStart, windowEnd);
    expect(v.visibilityStart).toEqual(windowStart);
    expect(v.visibilityEnd).toEqual(windowEnd);
    expect(v.maxAltitude).toBeCloseTo(45, 1); // upper transit altitude 90-|40-85|
    expect(v.optimalTime.getTime()).toBeGreaterThanOrEqual(windowStart.getTime());
    expect(v.optimalTime.getTime()).toBeLessThanOrEqual(windowEnd.getTime());
    // 14 h window sampled every 10 min: counting intervals, not samples, so
    // the total cannot exceed the window length.
    expect(v.visibilityHours).toBeCloseTo(spanHours, 6);
  });

  it("gives no window for an object that never rises", () => {
    // Dec -80 at lat 40 peaks at altitude 90-|40-(-80)| = -30.
    const v = calculateVisibilityWindow(5, -80, 40, 0, 0, undefined, windowStart, windowEnd);
    expect(v.visibilityStart).toBeUndefined();
    expect(v.visibilityEnd).toBeUndefined();
    expect(v.visibilityHours).toBe(0);
    expect(v.maxAltitude).toBe(-90);
    expect(v.optimalTime).toEqual(windowStart);
  });

  it("starts and ends inside the window for an object that rises part way through", () => {
    // Dec 20 at lat 40 peaks at 70; with a 60-degree floor it is visible only
    // within about +/- 1.75 h of transit, which we place at the window middle.
    const mid = new Date(windowStart.getTime() + spanHours * 1800000);
    const transitRa = findTransitRa(20, 40, 0, mid);
    const v = calculateVisibilityWindow(transitRa, 20, 40, 0, 60, undefined, windowStart, windowEnd);
    expect(v.visibilityStart).toBeDefined();
    expect(v.visibilityEnd).toBeDefined();
    const startMs = v.visibilityStart!.getTime();
    const endMs = v.visibilityEnd!.getTime();
    expect(startMs).toBeGreaterThan(windowStart.getTime());
    expect(endMs).toBeLessThan(windowEnd.getTime());
    // The start step is the first sample above the floor; the end step is the
    // first sample after the target has set below it.
    expect(calculateAltAz(transitRa, 20, 40, 0, v.visibilityStart!).altitude)
      .toBeGreaterThanOrEqual(60 - 1e-9);
    expect(calculateAltAz(transitRa, 20, 40, 0, new Date(startMs - 600000)).altitude)
      .toBeLessThan(60);
    expect(calculateAltAz(transitRa, 20, 40, 0, v.visibilityEnd!).altitude)
      .toBeLessThan(60);
    expect(calculateAltAz(transitRa, 20, 40, 0, new Date(endMs - 600000)).altitude)
      .toBeGreaterThanOrEqual(60 - 1e-9);
    // The counted intervals run from the first visible sample to the last
    // one; the interval into endMs is not counted (the target sets within it).
    expect(v.visibilityHours).toBeCloseTo((endMs - startMs - 600000) / 3600000, 6);
  });

  it("raises the effective floor to the horizon altitude where the profile is higher", () => {
    // A flat 40-degree wall: dec 85 (lowest altitude 35) is visible only near
    // its 45-degree upper transit.
    const horizon: HorizonProfile = {
      points: [
        { azimuth: 0, altitude: 40 },
        { azimuth: 180, altitude: 40 },
      ],
    };
    const mid = new Date(windowStart.getTime() + spanHours * 1800000);
    const transitRa = findTransitRa(85, 40, 0, mid);
    const v = calculateVisibilityWindow(
      transitRa, 85, 40, 0, 0, horizon, windowStart, windowEnd
    );
    expect(v.visibilityStart).toBeDefined();
    const startMs = v.visibilityStart!.getTime();
    expect(startMs).toBeGreaterThan(windowStart.getTime());
    const endMs = v.visibilityEnd!.getTime();
    expect(calculateAltAz(transitRa, 85, 40, 0, v.visibilityStart!).altitude)
      .toBeGreaterThanOrEqual(40 - 1e-9);
    expect(calculateAltAz(transitRa, 85, 40, 0, new Date(startMs - 600000)).altitude)
      .toBeLessThan(40);
    // Counted intervals stop at the last visible sample.
    expect(v.visibilityHours).toBeCloseTo((endMs - startMs - 600000) / 3600000, 6);
  });
});

// ---------------------------------------------------------------------------
// Recommenders
// ---------------------------------------------------------------------------

const LOCATION = { id: "loc", name: "Test Site", latitude: 40, longitude: 0 };
const OBSERVE_TIME = new Date("2026-06-01T12:00:00Z");

function makeContext(overrides: Partial<RecommendationContext> = {}): RecommendationContext {
  return {
    location: LOCATION,
    time: OBSERVE_TIME,
    moonIllumination: 60,
    moonPhase: "waxing gibbous",
    moonAltitude: 30,
    ...overrides,
  };
}

describe("recommender registry", () => {
  it("lists one recommender per registry key, with its name and description", () => {
    const available = getAvailableRecommenders();
    expect(available.map((r) => r.id)).toEqual(Object.keys(RECOMMENDERS));
    for (const entry of available) {
      expect(entry.name).toBe(RECOMMENDERS[entry.id].name);
      expect(entry.description).toBe(RECOMMENDERS[entry.id].description);
    }
  });

  it("returns the registry entry by id and undefined for an unknown id", () => {
    expect(getRecommender("visibility")).toBe(RECOMMENDERS.visibility);
    expect(getRecommender("no-such-recommender")).toBeUndefined();
    expect(RECOMMENDERS.visibility.name).toBe("Visibility-Based");
  });
});

describe("VisibilityRecommender.recommend", () => {
  const recommender = new VisibilityRecommender();

  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(OBSERVE_TIME);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  // All polar targets share one RA/dec so their altitude-driven score terms are
  // identical; only magnitude and type differentiate their scores.
  const transitRa = findTransitRa(85, 40, 0, OBSERVE_TIME);
  const targets: CatalogTarget[] = [
    { id: "bright", name: "Bright Polar", ra: transitRa, dec: 85, type: "Globular Cluster", magnitude: 1.5 },
    { id: "dim", name: "Dim Polar", ra: transitRa, dec: 85, type: "Globular Cluster", magnitude: 5 },
    { id: "double", name: "Polar Double", ra: transitRa, dec: 85, type: "Double Star", magnitude: 2 },
    { id: "faint", name: "Faint Polar", ra: transitRa, dec: 85, type: "Nebula", magnitude: 12 },
    { id: "never", name: "Southern Deep", ra: transitRa, dec: -80, type: "Globular Cluster", magnitude: 3 },
    { id: "toolow", name: "Grazing South", ra: transitRa, dec: -30, type: "Open Cluster", magnitude: 3 },
  ];

  it("orders results by score and drops targets that never clear the minimum altitude", async () => {
    const results = await recommender.recommend(targets, makeContext());
    // Bright (mag 1.5) outscores dim (mag 5), which outscores the non-popular
    // double star; the southern targets never reach altitude 20 anywhere.
    expect(results.map((r) => r.id)).toEqual(["bright", "dim", "double", "faint"]);
    const scores = results.map((r) => r.score);
    expect([...scores].sort((a, b) => b - a)).toEqual(scores);
    // At the transit altitude of 45 degrees the target earns the middle
    // altitude band, not the top one.
    expect(results[0].reasons).toContain("Good altitude (40-60°)");
    expect(results[0].reasons).not.toContain("Excellent altitude (>60°)");
    // The dim target sits in the 4-6 magnitude band.
    expect(results[1].reasons).toContain("Easy to see");
    expect(results[0].score).toBeGreaterThan(0);
    expect(results[0].score).toBeLessThanOrEqual(100);
  });

  it("reports the computed position, window and rounded figures for a target", async () => {
    const [bright] = await recommender.recommend(
      [targets[0]],
      makeContext({ moonIllumination: 0, moonAltitude: -10 })
    );
    const { altitude, azimuth } = calculateAltAz(
      bright.ra, bright.dec, LOCATION.latitude, LOCATION.longitude, OBSERVE_TIME
    );
    expect(bright.altitude).toBe(Math.round(altitude));
    expect(bright.azimuth).toBe(Math.round(azimuth));
    expect(bright.direction).toBe(getDirection(azimuth));
    expect(bright.isAboveHorizon).toBe(true);
    expect(bright.visibilityHours!).toBe(Math.round(bright.visibilityHours! * 10) / 10);
    expect(bright.visibilityStart).toBeDefined();
    expect(bright.visibilityEnd).toBeDefined();
    expect(bright.maxAltitude).toBe(Math.round(bright.maxAltitude!));
    expect(bright.maxAltitudeTime).toEqual(bright.optimalTime);
    expect(bright.name).toBe("Bright Polar");
    expect(bright.magnitude).toBe(1.5);
    expect(bright.type).toBe("Globular Cluster");
    expect(bright.reasons).toContain("Very bright target");
    // The moon is below the horizon, whatever its phase.
    expect(bright.reasons).toContain("Dark sky (low moon)");
  });

  it("treats a bright moon below the horizon as a dark sky", async () => {
    // Illumination is high but the moon itself is down: still a dark sky.
    const [bright] = await recommender.recommend(
      [targets[0]],
      makeContext({ moonIllumination: 80, moonAltitude: -10 })
    );
    expect(bright.reasons).toContain("Dark sky (low moon)");
    expect(bright.reasons).not.toContain("Moon interference (faint target)");
  });

  it("flags moon interference for a faint target under a bright moon", async () => {
    const [dim, faint] = await recommender.recommend([targets[1], targets[3]], makeContext());
    expect(dim.reasons).not.toContain("Moon interference (faint target)");
    expect(faint.reasons).toContain("Moon interference (faint target)");
    expect(faint.score).toBeLessThan(dim.score);
  });

  it("filters by type when typeFilter is given", async () => {
    const results = await recommender.recommend(targets, makeContext(), {
      typeFilter: ["Globular Cluster"],
    });
    expect(results.map((r) => r.id)).toEqual(["bright", "dim"]);
  });

  // maxMagnitude drops everything brighter than it; minMagnitude drops
  // everything fainter than it.
  it.each([
    ["maxMagnitude keeps only the fainter targets", { maxMagnitude: 3 }, ["dim", "faint"]],
    ["minMagnitude keeps only the brighter targets", { minMagnitude: 4 }, ["bright", "double"]],
    ["maxTargets truncates the list", { maxTargets: 1 }, ["bright"]],
  ] as const)("%s", async (_label, options, expectedIds) => {
    const results = await recommender.recommend(targets, makeContext(), { ...options });
    expect(results.map((r) => r.id)).toEqual(expectedIds);
  });

  it("gives the middle brightness band only to magnitudes 4 to 6", async () => {
    // Magnitude 7 earns the small band (+5) with no reason string; it is not
    // in the 4-6 "Easy to see" band.
    const midmag: CatalogTarget = {
      id: "midmag", name: "Mid Mag", ra: transitRa, dec: 85,
      type: "Open Cluster", magnitude: 7,
    };
    const [dim, result] = await recommender.recommend([targets[1], midmag], makeContext());
    expect(result.id).toBe("midmag");
    expect(result.reasons).not.toContain("Easy to see");
    expect(result.reasons).not.toContain("Very bright target");
    // The two targets differ only in magnitude: the 4-6 band is worth 10,
    // the 6-8 band 5, so the dim target outscores it by exactly 5.
    expect(dim.score - result.score).toBe(5);
  });

  it("gives the near-peak bonus only when the target is within 10% of tonight's peak", async () => {
    // Twelve hours from the meridian the polar target sits at its lowest
    // altitude (35 degrees), under 90% of any 12-hour peak, so no near-peak
    // bonus.
    const offpeak: CatalogTarget = {
      id: "offpeak", name: "Off Peak", ra: transitRa + 12, dec: 85,
      type: "Open Cluster", magnitude: 3,
    };
    const [result] = await recommender.recommend([offpeak], makeContext());
    expect(result.id).toBe("offpeak");
    expect(result.reasons).not.toContain("Near peak altitude");
  });

  it("penalises heavy cloud and poor seeing without excluding the target", async () => {
    const [clear] = await recommender.recommend([targets[0]], makeContext());
    const [cloudy] = await recommender.recommend(
      [targets[0]],
      makeContext({ cloudCover: 100, seeing: 5 })
    );
    expect(cloudy.score).toBeLessThan(clear.score);
    // 100% cloud costs exactly Math.round((100-50)*0.3) = 15 points; the
    // globular cluster is not a detailed type, so seeing costs nothing.
    expect(clear.score - cloudy.score).toBe(15);
  });
});

import { describe, it, expect } from "vitest";
import {
  getCollectionType,
  getCollectionTypeLabel,
  COLLECTION_TYPE_COLORS,
  COLLECTION_TEMPLATES,
  getImageObsDate,
  getImageCamera,
  imageMatchesFilters,
  type CollectionType,
} from "./collection-utils";

describe("getCollectionType", () => {
  it("maps the astrolog template to observation", () => {
    expect(getCollectionType("astrolog")).toBe("observation");
  });

  it.each(["messier", "caldwell", "ngc", "catalog"])(
    "maps the %s template to catalog",
    (template) => {
      expect(getCollectionType(template)).toBe("catalog");
    },
  );

  it("maps unknown templates to custom", () => {
    expect(getCollectionType("something-else")).toBe("custom");
    expect(getCollectionType("")).toBe("custom");
  });

  it("maps null to custom", () => {
    expect(getCollectionType(null)).toBe("custom");
  });
});

describe("getCollectionTypeLabel", () => {
  it.each([
    ["astrolog", "Observation"],
    ["messier", "Catalog"],
    [null, "Custom"],
  ] as const)("labels %s as %s", (template, expected) => {
    expect(getCollectionTypeLabel(template)).toBe(expected);
  });
});

describe("COLLECTION_TYPE_COLORS", () => {
  const allTypes: CollectionType[] = ["observation", "catalog", "custom"];
  it.each(allTypes)("has a color entry for %s", (type) => {
    expect(Object.keys(COLLECTION_TYPE_COLORS)).toContain(type);
    expect(COLLECTION_TYPE_COLORS[type]).toMatch(/bg-.* text-.* border-/);
  });
});

describe("COLLECTION_TEMPLATES", () => {
  it("every template's declared type is what getCollectionType returns for it", () => {
    for (const t of COLLECTION_TEMPLATES) {
      expect(getCollectionType(t.value)).toBe(t.type);
    }
  });
});

describe("getImageObsDate", () => {
  const created = "2024-06-01T10:00:00Z";

  it.each([
    ["DATE-OBS upper-case plain", '{"DATE-OBS": "2024-03-15T22:30:00"}'],
    ["date-obs lower-case plain", '{"date-obs": "2024-03-15T22:30:00"}'],
    ["DATE-OBS as FITS CharacterString", '{"DATE-OBS": "CharacterString(\\"2024-03-15T22:30:00\\")"}'],
  ])("reads the observation date from metadata with %s", (_label, metadata) => {
    const image = { metadata, created_at: created };
    expect(getImageObsDate(image)).toEqual(new Date("2024-03-15T22:30:00"));
  });

  it("prefers DATE-OBS over date-obs", () => {
    const image = {
      metadata: '{"DATE-OBS": "2024-03-15T22:30:00", "date-obs": "1999-01-01T00:00:00"}',
      created_at: created,
    };
    expect(getImageObsDate(image)).toEqual(new Date("2024-03-15T22:30:00"));
  });

  it.each([
    ["metadata is the None string", '{"DATE-OBS": "None"}'],
    ["DATE-OBS is missing", '{"OTHER": "x"}'],
    ["DATE-OBS is not a parseable date", '{"DATE-OBS": "not-a-date"}'],
    ["metadata is not valid JSON", "{oops"],
  ])("falls back to created_at when %s", (_label, metadata) => {
    const image = { metadata, created_at: created };
    expect(getImageObsDate(image)).toEqual(new Date(created));
  });

  it("falls back to created_at when metadata is null", () => {
    expect(getImageObsDate({ metadata: null, created_at: created })).toEqual(new Date(created));
  });
});

describe("getImageCamera", () => {
  it.each([
    ["INSTRUME is a plain upper-case value", '{"INSTRUME": "ZWO ASI2600MM"}', "ZWO ASI2600MM"],
    ["instrume is a plain lower-case value", '{"instrume": "Player One"}', "Player One"],
    ["INSTRUME is a CharacterString wrapper", '{"INSTRUME": "CharacterString(\\"QHY 600\\")"}', "QHY 600"],
    ["INSTRUME is an IntegerNumber wrapper", '{"INSTRUME": "IntegerNumber(42)"}', "42"],
    ["INSTRUME is a plain number value", '{"INSTRUME": 42}', "42"],
    ["INSTRUME is preferred over instrume", '{"INSTRUME": "A", "instrume": "B"}', "A"],
    ["INSTRUME is an unknown value kind", '{"INSTRUME": "Some(x)"}', null],
    ["only the normalized instrument field is set", '{"instrument": "Seestar S50"}', "Seestar S50"],
  ])("returns the camera when %s", (_label, metadata, expected) => {
    expect(getImageCamera({ metadata })).toBe(expected);
  });

  it("returns null when INSTRUME is absent", () => {
    expect(getImageCamera({ metadata: '{"OTHER": "x"}' })).toBeNull();
  });

  it("returns null when metadata is not valid JSON", () => {
    expect(getImageCamera({ metadata: "{broken" })).toBeNull();
  });

  it("returns null when metadata is null", () => {
    expect(getImageCamera({ metadata: null })).toBeNull();
  });
});

describe("imageMatchesFilters", () => {
  const image = {
    metadata: '{"DATE-OBS": "2024-03-15T12:00:00", "INSTRUME": "ZWO ASI2600MM"}',
    created_at: "2024-06-01T10:00:00Z",
    tags: " nebula , Narrowband ",
    annotations: '[{"name": "M 42"}, {"name": "NGC 224"}]',
  };

  it("matches when there are no filters", () => {
    expect(imageMatchesFilters(image, {})).toBe(true);
    expect(imageMatchesFilters(image, { cameras: [], tags: [], targetNames: [] })).toBe(true);
  });

  it("dateRange filter: matches an observation date inside the range", () => {
    expect(imageMatchesFilters(image, { dateRange: { start: "2024-03-15", end: "2024-03-15" } })).toBe(true);
  });

  it("dateRange filter: matches when the date falls back to created_at", () => {
    expect(imageMatchesFilters({ ...image, metadata: null }, { dateRange: { start: "2024-06-01", end: "2024-06-01" } })).toBe(true);
  });

  it("dateRange filter: rejects a date before the start", () => {
    expect(imageMatchesFilters(image, { dateRange: { start: "2024-03-16", end: "2024-03-20" } })).toBe(false);
  });

  it("dateRange filter: matches an observation on the end date (end is inclusive to end of day)", () => {
    expect(imageMatchesFilters(image, { dateRange: { start: "2024-03-01", end: "2024-03-15" } })).toBe(true);
  });

  it("dateRange filter: rejects an observation before the end date", () => {
    expect(imageMatchesFilters(image, { dateRange: { start: "2024-03-01", end: "2024-03-14" } })).toBe(false);
  });

  it("cameras filter: matches a case-insensitive substring", () => {
    expect(imageMatchesFilters(image, { cameras: ["asi2600"] })).toBe(true);
    expect(imageMatchesFilters(image, { cameras: ["ZWO ASI2600MM"] })).toBe(true);
  });

  it("cameras filter: rejects an image without that camera", () => {
    expect(imageMatchesFilters(image, { cameras: ["QHY"] })).toBe(false);
  });

  it("cameras filter: rejects an image with no camera in its metadata", () => {
    expect(imageMatchesFilters({ ...image, metadata: "{}" }, { cameras: ["ZWO"] })).toBe(false);
  });

  it("cameras filter: ignores an empty camera list", () => {
    expect(imageMatchesFilters(image, { cameras: [] })).toBe(true);
  });

  it("tags filter: matches one of the comma-separated tags, case-insensitively", () => {
    expect(imageMatchesFilters(image, { tags: ["NARROWBAND"] })).toBe(true);
    expect(imageMatchesFilters(image, { tags: ["nebula"] })).toBe(true);
  });

  it("tags filter: rejects when none of the image tags match", () => {
    expect(imageMatchesFilters(image, { tags: ["galaxy"] })).toBe(false);
  });

  it("tags filter: rejects when the image has no tags at all", () => {
    expect(imageMatchesFilters({ ...image, tags: null }, { tags: ["nebula"] })).toBe(false);
    expect(imageMatchesFilters({ ...image, tags: "" }, { tags: ["nebula"] })).toBe(false);
  });

  it("tags filter: ignores an empty tag list", () => {
    expect(imageMatchesFilters(image, { tags: [] })).toBe(true);
  });

  it("targetNames filter: matches a name ignoring whitespace and case", () => {
    expect(imageMatchesFilters(image, { targetNames: ["M42"] })).toBe(true);
    expect(imageMatchesFilters(image, { targetNames: ["m 42"] })).toBe(true);
    expect(imageMatchesFilters(image, { targetNames: ["NGC 224"] })).toBe(true);
  });

  it("targetNames filter: rejects an image without that target", () => {
    expect(imageMatchesFilters(image, { targetNames: ["M31"] })).toBe(false);
  });

  it("targetNames filter: rejects when the image has no annotations", () => {
    expect(imageMatchesFilters({ ...image, annotations: null }, { targetNames: ["M42"] })).toBe(false);
  });

  it("targetNames filter: rejects when annotations are not valid JSON", () => {
    expect(imageMatchesFilters({ ...image, annotations: "[broken" }, { targetNames: ["M42"] })).toBe(false);
  });

  it("targetNames filter: ignores an empty target list", () => {
    expect(imageMatchesFilters(image, { targetNames: [] })).toBe(true);
  });

  it("applies every filter together: all matching passes, one failing rejects", () => {
    const all = {
      dateRange: { start: "2024-03-15", end: "2024-03-15" },
      cameras: ["ZWO"],
      tags: ["nebula"],
      targetNames: ["M42"],
    };
    expect(imageMatchesFilters(image, all)).toBe(true);
    expect(imageMatchesFilters(image, { ...all, tags: ["galaxy"] })).toBe(false);
    expect(imageMatchesFilters(image, { ...all, dateRange: { start: "2020-01-01", end: "2020-01-02" } })).toBe(false);
  });
});

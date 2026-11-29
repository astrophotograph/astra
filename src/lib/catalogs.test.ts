import { describe, it, expect } from "vitest";
import {
  matchesCatalogEntry,
  getCatalog,
  getAllNGCEntries,
  getAllICEntries,
  MESSIER_CATALOG,
  CALDWELL_CATALOG,
  type CatalogEntry,
} from "./catalogs";

const andromeda: CatalogEntry = {
  id: "M31",
  name: "M 31",
  type: "Spiral Galaxy",
  constellation: "Andromeda",
  ra: 10.6847,
  dec: 41.269,
  aliases: ["NGC 224"],
};

const noAliasEntry: CatalogEntry = {
  id: "M45",
  name: "M 45",
  type: "Open Cluster",
  constellation: "Taurus",
  ra: 56.6,
  dec: 24.1167,
};

const doubleCluster: CatalogEntry = {
  id: "C14",
  name: "C 14",
  type: "Open Cluster",
  constellation: "Perseus",
  ra: 34.75,
  dec: 57.1333,
  aliases: ["NGC 869", "NGC 884"],
};

describe("matchesCatalogEntry", () => {
  it("matches the entry name with and without the space, in any case", () => {
    expect(matchesCatalogEntry("M 31", andromeda)).toBe(true);
    expect(matchesCatalogEntry("M31", andromeda)).toBe(true);
    expect(matchesCatalogEntry("m 31", andromeda)).toBe(true);
    expect(matchesCatalogEntry("m31", andromeda)).toBe(true);
  });

  it("trims surrounding whitespace from the queried name", () => {
    expect(matchesCatalogEntry("  M 31  ", andromeda)).toBe(true);
    expect(matchesCatalogEntry("\tM31\n", andromeda)).toBe(true);
  });

  it("matches the entry id", () => {
    expect(matchesCatalogEntry("M31", { ...andromeda, name: "Andromeda Galaxy" })).toBe(true);
    expect(matchesCatalogEntry("C14", doubleCluster)).toBe(true);
  });

  it("matches the long Messier and Caldwell forms, with or without a space", () => {
    expect(matchesCatalogEntry("Messier 31", andromeda)).toBe(true);
    expect(matchesCatalogEntry("Messier31", andromeda)).toBe(true);
    expect(matchesCatalogEntry("messier 31", andromeda)).toBe(true);
    expect(matchesCatalogEntry("Caldwell 14", doubleCluster)).toBe(true);
    expect(matchesCatalogEntry("caldwell14", doubleCluster)).toBe(true);
  });

  it("matches the long Messier form through the id even when the name differs", () => {
    // id M31 but the display name is not "M 31", so only the id branch can match
    expect(matchesCatalogEntry("Messier 31", { ...andromeda, name: "Andromeda Galaxy" })).toBe(true);
  });

  it("matches the long Messier and Caldwell forms through the name when the id differs", () => {
    // id is not the short form, so only the no-space name branch can match
    const oddId: CatalogEntry = { ...andromeda, id: "Messier-31" };
    expect(matchesCatalogEntry("Messier 31", oddId)).toBe(true);
    expect(matchesCatalogEntry("Messier31", oddId)).toBe(true);
    const oddCaldwell: CatalogEntry = { ...doubleCluster, id: "Caldwell-14" };
    expect(matchesCatalogEntry("Caldwell 14", oddCaldwell)).toBe(true);
  });

  it("does not match the long form with a wrong number even when the name differs", () => {
    expect(matchesCatalogEntry("Messier 3", { ...andromeda, name: "Andromeda Galaxy" })).toBe(false);
    expect(matchesCatalogEntry("Caldwell 4", { ...doubleCluster, name: "Double Cluster" })).toBe(false);
  });

  it("matches each alias, with and without the space", () => {
    expect(matchesCatalogEntry("NGC 224", andromeda)).toBe(true);
    expect(matchesCatalogEntry("NGC224", andromeda)).toBe(true);
    expect(matchesCatalogEntry("ngc 224", andromeda)).toBe(true);
    expect(matchesCatalogEntry("NGC 869", doubleCluster)).toBe(true);
    expect(matchesCatalogEntry("NGC884", doubleCluster)).toBe(true);
  });

  it("matches an entry with no aliases by name and id only", () => {
    expect(matchesCatalogEntry("M45", noAliasEntry)).toBe(true);
    expect(matchesCatalogEntry("M 45", noAliasEntry)).toBe(true);
  });

  it("does not match a different number in the same catalog", () => {
    expect(matchesCatalogEntry("M3", andromeda)).toBe(false);
    expect(matchesCatalogEntry("M 3", andromeda)).toBe(false);
    expect(matchesCatalogEntry("Messier 3", andromeda)).toBe(false);
    expect(matchesCatalogEntry("M310", andromeda)).toBe(false);
    expect(matchesCatalogEntry("M13", noAliasEntry)).toBe(false);
  });

  it("does not match a Caldwell number against a Messier entry", () => {
    expect(matchesCatalogEntry("C14", andromeda)).toBe(false);
    expect(matchesCatalogEntry("Caldwell 14", andromeda)).toBe(false);
    expect(matchesCatalogEntry("M31", doubleCluster)).toBe(false);
  });

  it("does not match an empty string", () => {
    expect(matchesCatalogEntry("", andromeda)).toBe(false);
    expect(matchesCatalogEntry("   ", andromeda)).toBe(false);
  });

  it("does not match arbitrary text", () => {
    expect(matchesCatalogEntry("Andromeda Galaxy", andromeda)).toBe(false);
    expect(matchesCatalogEntry("NGC 225", andromeda)).toBe(false);
    expect(matchesCatalogEntry("Sombrero Galaxy", doubleCluster)).toBe(false);
  });
});

describe("getCatalog", () => {
  it("returns the Messier catalog with all 110 objects and unique ids", () => {
    const messier = getCatalog("messier");
    expect(messier).not.toBeNull();
    expect(messier!.id).toBe("messier");
    expect(messier!.name).toBe("Messier Catalog");
    expect(messier!.objects).toBe(MESSIER_CATALOG);
    expect(messier!.objects.length).toBe(110);
    expect(new Set(messier!.objects.map((o) => o.id)).size).toBe(110);
  });

  it("returns the Caldwell catalog with all 109 objects and unique ids", () => {
    const caldwell = getCatalog("caldwell");
    expect(caldwell).not.toBeNull();
    expect(caldwell!.id).toBe("caldwell");
    expect(caldwell!.name).toBe("Caldwell Catalog");
    expect(caldwell!.objects).toBe(CALDWELL_CATALOG);
    expect(caldwell!.objects.length).toBe(109);
    expect(new Set(caldwell!.objects.map((o) => o.id)).size).toBe(109);
  });

  it("returns null for an unknown template", () => {
    expect(getCatalog("ngc2000")).toBeNull();
    expect(getCatalog("")).toBeNull();
  });

  const ngcAll = getAllNGCEntries();
  const ngcByNum = new Map(ngcAll.map((o) => [o.id, o]));
  // Page count comes from the catalog itself: pages are cut by NGC number, not row count
  const totalPages = getCatalog("ngc")!.pagination!.totalPages;
  const lastPage = totalPages - 1;
  // max NGC number in the data: 7840
  const ngcMax = Math.max(...ngcAll.map((o) => Number(o.id.slice(3))));

  it("defaults to page 0 when no page is given", () => {
    const ngc = getCatalog("ngc");
    expect(ngc).not.toBeNull();
    expect(ngc!.id).toBe("ngc");
    expect(ngc!.pagination!.currentPage).toBe(0);
    expect(ngc!.pagination!.totalPages).toBe(lastPage + 1);
    expect(ngc!.pagination!.totalObjects).toBe(8148);
    expect(ngc!.pagination!.pageSize).toBe(100);
  });

  it("treats page 0 the same as no page", () => {
    const a = getCatalog("ngc");
    const b = getCatalog("ngc", 0);
    expect(b).toEqual(a);
  });

  it("returns the requested middle page with a consistent pagination block", () => {
    const ngc = getCatalog("ngc", 5)!;
    const range = ngc.pagination!.pageRanges[5];
    expect(ngc.pagination!.currentPage).toBe(5);
    expect(ngc.pagination!.pageRanges.length).toBe(lastPage + 1);
    expect(ngc.description).toBe(`The New General Catalogue of Nebulae and Clusters of Stars (NGC ${range.start}-${range.end})`);
    // Every object on the page lies inside the page's NGC number range
    for (const obj of ngc.objects) {
      const num = Number(obj.id.slice(3));
      expect(num).toBeGreaterThanOrEqual(range.start);
      expect(num).toBeLessThanOrEqual(range.end);
      expect(obj).toEqual(ngcByNum.get(obj.id));
    }
    expect(ngc.objects.length).toBeGreaterThan(0);
  });

  it("clamps a negative page to the first page", () => {
    const ngc = getCatalog("ngc", -3)!;
    expect(ngc.pagination!.currentPage).toBe(0);
    expect(ngc.description).toContain("NGC 1-");
  });

  it("clamps a page past the end to the last page", () => {
    const ngc = getCatalog("ngc", lastPage + 50)!;
    expect(ngc.pagination!.currentPage).toBe(lastPage);
    const range = ngc.pagination!.pageRanges[lastPage];
    expect(range.end).toBe(ngcMax);
    expect(ngc.description).toContain(`NGC ${range.start}-${range.end}`);
    for (const obj of ngc.objects) {
      const num = Number(obj.id.slice(3));
      expect(num).toBeGreaterThanOrEqual(range.start);
      expect(num).toBeLessThanOrEqual(ngcMax);
    }
  });

  it("page ranges cover the whole catalog in order without gaps", () => {
    const ngc = getCatalog("ngc", 0)!;
    const ranges = ngc.pagination!.pageRanges;
    expect(ranges[0].start).toBe(1);
    expect(ranges[0].label).toBe("NGC 1-100");
    for (let i = 1; i < ranges.length; i++) {
      expect(ranges[i].start).toBe(ranges[i - 1].end + 1);
      expect(ranges[i].page).toBe(i);
    }
  });
});

describe("getAllNGCEntries", () => {
  const entries = getAllNGCEntries();

  it("gives every entry an NGC<n> id and an NGC <n> name", () => {
    expect(entries.length).toBeGreaterThan(0);
    for (const entry of entries) {
      const num = Number(entry.id.slice(3));
      expect(entry.id).toBe(`NGC${num}`);
      expect(entry.name).toBe(`NGC ${num}`);
    }
  });

  it("finds an entry with no common name, magnitude or size and leaves those undefined", () => {
    // NGC 30 has null commonName, magnitude and size in the data
    const bare = entries.find((e) => e.id === "NGC30");
    expect(bare).toBeDefined();
    expect(bare!.commonName).toBeUndefined();
    expect(bare!.magnitude).toBeUndefined();
    expect(bare!.size).toBeUndefined();
  });

  it("keeps the fields of an entry that has them", () => {
    const named = entries.find((e) => e.commonName !== undefined);
    expect(named).toBeDefined();
    expect(named!.magnitude).toBeGreaterThan(0);
  });
});

describe("getAllICEntries", () => {
  const entries = getAllICEntries();

  it("gives every entry an IC<n> id and an IC <n> name", () => {
    expect(entries.length).toBeGreaterThan(0);
    for (const entry of entries) {
      const num = Number(entry.id.slice(2));
      expect(entry.id).toBe(`IC${num}`);
      expect(entry.name).toBe(`IC ${num}`);
    }
  });

  it("finds an entry with no common name, magnitude or size and leaves those undefined", () => {
    // IC 45 has null commonName, magnitude and size in the data
    const bare = entries.find((e) => e.id === "IC45");
    expect(bare).toBeDefined();
    expect(bare!.commonName).toBeUndefined();
    expect(bare!.magnitude).toBeUndefined();
    expect(bare!.size).toBeUndefined();
  });
});

describe("catalog data sanity", () => {
  it.each([
    ["MESSIER_CATALOG", MESSIER_CATALOG],
    ["CALDWELL_CATALOG", CALDWELL_CATALOG],
  ])("has valid coordinates in %s", (_name, catalog) => {
    for (const entry of catalog) {
      expect(entry.ra).toBeGreaterThanOrEqual(0);
      expect(entry.ra).toBeLessThan(360);
      expect(entry.dec).toBeGreaterThanOrEqual(-90);
      expect(entry.dec).toBeLessThanOrEqual(90);
    }
  });
});

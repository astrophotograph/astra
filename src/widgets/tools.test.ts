import { describe, expect, it } from "vitest";
import type { Collection, Image } from "@/lib/tauri/commands";
import { createWidgetTools, imageRow, isWidgetToolName, WIDGET_TOOLS } from "./tools";

function image(over: Partial<Image> & { id: string }): Image {
  return {
    user_id: "local-user",
    collection_id: null,
    filename: `${over.id}.fit`,
    url: `/home/someone/astro/${over.id}.fit`,
    summary: null,
    description: null,
    content_type: "image/fits",
    favorite: false,
    tags: null,
    visibility: null,
    location: null,
    annotations: null,
    metadata: null,
    created_at: "2026-11-01 20:00:00",
    updated_at: "2026-11-01 20:00:00",
    thumbnail: "data:image/jpeg;base64,AAAA",
    fits_url: `/home/someone/astro/${over.id}.fit`,
    hidden: false,
    ...over,
  };
}

function collection(over: Partial<Collection> & { id: string }): Collection {
  return {
    user_id: "local-user",
    name: over.id,
    description: null,
    visibility: "private",
    template: null,
    favorite: false,
    tags: null,
    metadata: null,
    is_synced: false,
    created_at: "2026-11-01 20:00:00",
    updated_at: "2026-11-01 20:00:00",
    archived: false,
    ...over,
  };
}

const fits = (exposure: number, frames: number, extra: Record<string, unknown> = {}) =>
  JSON.stringify({ EXPTIME: exposure, STACKCNT: frames, ...extra });

const IMAGES: Image[] = [
  image({ id: "a", summary: "M 31", metadata: fits(10, 360), created_at: "2026-10-03 21:00:00" }),
  image({
    id: "b",
    summary: " m 31 ",
    collection_id: "c1",
    created_at: "2026-11-20 21:00:00",
    // Header cards as the Rust FITS reader's debug text.
    metadata: JSON.stringify({
      EXPTIME: "RealFloatingNumber(20.0)",
      STACKCNT: "IntegerNumber(90)",
      INSTRUME: 'CharacterString("ZWO ASI533MC Pro")',
      "DATE-OBS": 'CharacterString("2026-11-19T23:10:00")',
      plate_solve: { pixel_scale: 2.4 },
    }),
    annotations: JSON.stringify([{ name: "M 31" }, { name: "M 32" }, { nonsense: true }]),
    tags: "galaxy, autumn",
    favorite: true,
  }),
  image({ id: "c", summary: "NGC 7000", metadata: JSON.stringify({ fits: { exptime: "30", ncombine: "10" } }) }),
  image({ id: "d", summary: "M 42", hidden: true, metadata: fits(10, 1000) }),
  image({ id: "e", metadata: "{not json" }),
];

const COLLECTIONS: Collection[] = [
  collection({ id: "c1", name: "19 Nov", template: "astrolog", metadata: JSON.stringify({ session_date: "2026-11-19" }) }),
  collection({ id: "c2", name: "Messier", template: "messier", updated_at: "2026-12-01 10:00:00" }),
  collection({ id: "c3", name: "Old", archived: true }),
];

const tools = createWidgetTools({
  images: async () => IMAGES,
  collections: async () => COLLECTIONS,
});
const call = async (name: keyof typeof WIDGET_TOOLS, args: Record<string, unknown> = {}) =>
  JSON.parse(await tools[name](args));

describe("imageRow", () => {
  it("reads headers stored as plain values, as debug text, nested and lower case", () => {
    expect(imageRow(IMAGES[0])).toMatchObject({ exposureSeconds: 10, frames: 360, integrationSeconds: 3600 });
    expect(imageRow(IMAGES[1])).toMatchObject({
      exposureSeconds: 20,
      frames: 90,
      integrationSeconds: 1800,
      camera: "ZWO ASI533MC Pro",
      date: "2026-11-19T23:10:00.000Z",
      solved: true,
      objects: ["M 31", "M 32"],
      tags: ["galaxy", "autumn"],
      target: "m 31",
    });
    expect(imageRow(IMAGES[2])).toMatchObject({ exposureSeconds: 30, frames: 10 });
  });

  it("survives metadata that is not JSON, and falls back to the filename and the added date", () => {
    expect(imageRow(IMAGES[4])).toMatchObject({
      name: "e.fit",
      target: null,
      integrationSeconds: 0,
      date: "2026-11-01T20:00:00.000Z",
      solved: false,
    });
  });
});

describe("the widget tools", () => {
  it("never hand over bytes, paths or URLs", async () => {
    const text = [
      await tools.list_images({}),
      await tools.list_targets({}),
      await tools.list_collections({}),
      await tools.library_stats({}),
    ].join("");
    expect(text).not.toContain("/home/");
    expect(text).not.toContain("base64");
    expect(text).not.toContain("local-user");
  });

  it("list_targets groups by name, case aside, and leaves hidden images out", async () => {
    const result = await call("list_targets");
    expect(result.targets.map((t: { name: string }) => t.name)).toEqual(["m 31", "NGC 7000"]);
    expect(result.targets[0]).toMatchObject({
      images: 2,
      integrationSeconds: 5400,
      latestImageId: "b",
      firstDate: "2026-10-03T21:00:00.000Z",
      lastDate: "2026-11-19T23:10:00.000Z",
    });
    expect(result).toMatchObject({ total: 2, shown: 2, truncated: false });
  });

  it("list_targets sorts as asked and says when it was cut short", async () => {
    const recent = await call("list_targets", { sort: "recent", limit: 1 });
    expect(recent.targets.map((t: { name: string }) => t.name)).toEqual(["m 31"]);
    expect(recent).toMatchObject({ total: 2, shown: 1, truncated: true });
  });

  it("list_images filters by target, collection and date, newest first", async () => {
    const all = await call("list_images");
    expect(all.images.map((i: { id: string }) => i.id)).toEqual(["b", "c", "e", "a"]);
    expect((await call("list_images", { target: "M 31" })).images.map((i: { id: string }) => i.id)).toEqual(["b", "a"]);
    expect((await call("list_images", { collection: "c1" })).total).toBe(1);
    expect((await call("list_images", { since: "2026-11-01", until: "2026-11-01" })).total).toBe(2);
    expect((await call("list_images", { until: "2026-10-31" })).images.map((i: { id: string }) => i.id)).toEqual(["a"]);
  });

  it("list_collections leaves archived ones out and filters by template", async () => {
    const all = await call("list_collections");
    expect(all.collections.map((c: { id: string }) => c.id)).toEqual(["c2", "c1"]);
    const sessions = await call("list_collections", { template: "astrolog" });
    expect(sessions.collections).toEqual([
      expect.objectContaining({ id: "c1", sessionDate: "2026-11-19" }),
    ]);
  });

  it("library_stats totals what is visible, by month oldest first", async () => {
    expect(await call("library_stats")).toEqual({
      images: 4,
      targets: 2,
      collections: 2,
      integrationSeconds: 5700,
      solved: 1,
      favorites: 1,
      firstDate: "2026-10-03T21:00:00.000Z",
      lastDate: "2026-11-19T23:10:00.000Z",
      byMonth: [
        { month: "2026-10", images: 1, integrationSeconds: 3600 },
        { month: "2026-11", images: 3, integrationSeconds: 2100 },
      ],
    });
  });

  it("refuses arguments it does not know, saying which", async () => {
    await expect(tools.list_images({ limt: 5 })).rejects.toThrow(/limt/);
    await expect(tools.list_images({ limit: 0 })).rejects.toThrow(/limit/);
    await expect(tools.list_images({ since: "last week" })).rejects.toThrow(/since/);
    await expect(tools.list_targets({ sort: "name" })).rejects.toThrow(/sort/);
    await expect(tools.library_stats({ notebook: "*" })).rejects.toThrow(/notebook/);
  });

  it("is a closed list", () => {
    expect(Object.keys(tools).sort()).toEqual(Object.keys(WIDGET_TOOLS).sort());
    expect(isWidgetToolName("list_images")).toBe(true);
    expect(isWidgetToolName("delete_image")).toBe(false);
    expect(isWidgetToolName("toString")).toBe(false);
  });
});

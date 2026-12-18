import { describe, expect, it, vi } from "vitest";
import { openWidgetLink, parseWidgetLink, widgetLinkPath } from "./links";

describe("parseWidgetLink", () => {
  it("reads the three kinds of link", () => {
    expect(parseWidgetLink("astra:image/abc-123_X")).toEqual({ kind: "image", id: "abc-123_X" });
    expect(parseWidgetLink("astra:collection/c1")).toEqual({ kind: "collection", id: "c1" });
    expect(parseWidgetLink("astra:target/NGC%207000")).toEqual({ kind: "target", name: "NGC 7000" });
  });

  it.each([
    "https://example.com/",
    "javascript:alert(1)",
    "astra:settings/x",
    "astra:image/",
    "astra:image/a/b",
    "astra:image/a?x=1",
    "astra:image/..%2F..%2Fsettings",
    "astra:image/%E0%A4%A",
    "astra:target/%20",
    "/settings",
  ])("refuses %s", (url) => {
    expect(() => parseWidgetLink(url)).toThrow();
  });
});

describe("widgetLinkPath", () => {
  it("leads only to the image viewer, a collection or the image search", () => {
    expect(widgetLinkPath({ kind: "image", id: "a1" })).toBe("/i/a1");
    expect(widgetLinkPath({ kind: "collection", id: "c1" })).toBe("/collections/c1");
    expect(widgetLinkPath({ kind: "target", name: "M 31 & co?" })).toBe("/images?q=M%2031%20%26%20co%3F");
  });
});

describe("openWidgetLink", () => {
  const target = (exists: boolean) => ({
    imageExists: vi.fn(async () => exists),
    collectionExists: vi.fn(async () => exists),
    navigate: vi.fn(),
  });

  it("opens what is there", async () => {
    const to = target(true);
    await openWidgetLink("astra:image/a1", to);
    expect(to.imageExists).toHaveBeenCalledWith("a1");
    expect(to.navigate).toHaveBeenCalledWith("/i/a1");
  });

  it("opens nothing for an id that is not there, and says so", async () => {
    const to = target(false);
    await expect(openWidgetLink("astra:image/a1", to)).rejects.toThrow("No image has that id.");
    await expect(openWidgetLink("astra:collection/c9", to)).rejects.toThrow("No collection has that id.");
    expect(to.navigate).not.toHaveBeenCalled();
  });

  it("opens nothing for a link it does not read", async () => {
    const to = target(true);
    await expect(openWidgetLink("https://example.com", to)).rejects.toThrow(/opens only/);
    expect(to.navigate).not.toHaveBeenCalled();
  });
});

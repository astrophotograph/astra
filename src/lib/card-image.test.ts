import { afterEach, describe, expect, it, vi } from "vitest";
import { cardImageSrc } from "./card-image";

describe("cardImageSrc", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("is the daemon's card picture on the web, versioned like the thumbnail", () => {
    expect(
      cardImageSrc({
        id: "abc",
        thumbnail: "/api/images/abc/thumbnail?v=x",
        updated_at: "2026-12-25T23:13:23.5",
      }),
    ).toBe("/api/images/abc/card?v=2026-12-25T23%3A13%3A23.5");
    expect(cardImageSrc({ id: "abc" })).toBe("/api/images/abc/card?v=");
  });

  it("is nothing without an image", () => {
    expect(cardImageSrc(null)).toBeUndefined();
    expect(cardImageSrc(undefined)).toBeUndefined();
  });

  it("is the embedded thumbnail in the desktop app", () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    expect(
      cardImageSrc({ id: "abc", thumbnail: "data:image/jpeg;base64,AAAA" }),
    ).toBe("data:image/jpeg;base64,AAAA");
    expect(cardImageSrc({ id: "abc", thumbnail: null })).toBeUndefined();
  });
});

import { describe, expect, it } from "vitest";
import { galleryPublicUrl, type GalleryOwner } from "./gallery-url";

const here = { origin: "https://astra.gallery", protocol: "https:" };
const plain: GalleryOwner = { userId: "u1", username: "erewhon" };
const enabled: GalleryOwner = {
  ...plain,
  subdomainEnabled: true,
  subdomainHost: "deepfield.astra.gallery",
};

describe("galleryPublicUrl", () => {
  it("uses the path URL for a user without a subdomain", () => {
    expect(galleryPublicUrl(plain, "m31", "public", here)).toBe(
      "https://astra.gallery/@erewhon/m31",
    );
  });

  it("falls back to the user id when there is no username", () => {
    expect(
      galleryPublicUrl({ userId: "u1", username: null }, "m31", "public", here),
    ).toBe("https://astra.gallery/@u1/m31");
  });

  it("uses the subdomain once it is switched on", () => {
    expect(galleryPublicUrl(enabled, "m31", "public", here)).toBe(
      "https://deepfield.astra.gallery/m31",
    );
    expect(galleryPublicUrl(enabled, "m31", "unlisted", here)).toBe(
      "https://deepfield.astra.gallery/m31",
    );
  });

  it("keeps the page's scheme and the host's port", () => {
    expect(
      galleryPublicUrl(
        { ...enabled, subdomainHost: "al.astra.localhost:27872" },
        "m31",
        "public",
        { origin: "http://astra.localhost:27872", protocol: "http:" },
      ),
    ).toBe("http://al.astra.localhost:27872/m31");
  });

  it("uses the path URL when the subdomain is off or has no host", () => {
    for (const owner of [
      { ...enabled, subdomainEnabled: false },
      { ...enabled, subdomainHost: null },
      { ...enabled, subdomainHost: "" },
      { ...plain, subdomainEnabled: true },
    ]) {
      expect(galleryPublicUrl(owner, "m31", "public", here)).toBe(
        "https://astra.gallery/@erewhon/m31",
      );
    }
  });

  it("keeps a circle gallery on the main site", () => {
    expect(galleryPublicUrl(enabled, "m31", "circle:family", here)).toBe(
      "https://astra.gallery/@erewhon/m31",
    );
  });

  it("keeps a slug the user host reserves on the main site", () => {
    for (const slug of [
      "blob",
      "api",
      "app",
      "auth",
      "at",
      "xrpc",
      "healthz",
    ]) {
      expect(galleryPublicUrl(enabled, slug, "public", here)).toBe(
        `https://astra.gallery/@erewhon/${slug}`,
      );
    }
    // Lookalikes are ordinary slugs.
    expect(galleryPublicUrl(enabled, "blobs", "public", here)).toBe(
      "https://deepfield.astra.gallery/blobs",
    );
  });
});

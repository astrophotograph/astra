/**
 * The public URL of one of the signed-in user's galleries: the link the
 * web app shows and copies after publishing.
 *
 * A user who has switched their subdomain on is advertised at
 * `https://<label>.<base>/<slug>`; everyone else at
 * `<origin>/@<username>/<slug>`, which keeps working either way.
 */

/** The parts of `GET /api/me` a gallery URL depends on. */
export interface GalleryOwner {
  userId: string;
  username: string | null;
  subdomainEnabled?: boolean;
  /** `<label>.<base host>`, with the port if the service has one. */
  subdomainHost?: string | null;
}

/**
 * First path segments a user host does not serve as a gallery. Must match
 * `USER_HOST_RESERVED_SEGMENTS` in `src-tauri/src/daemon/host.rs` (a Rust
 * test reads this list).
 */
const USER_HOST_RESERVED_SEGMENTS = [
  "healthz",
  "blob",
  ".well-known",
  "api",
  "app",
  "auth",
  "xrpc",
  "at",
];

/** Whether `/<slug>` on the owner's host is the gallery `slug`. */
function hostAddressable(slug: string): boolean {
  return (
    slug !== "" &&
    !slug.startsWith("@") &&
    !USER_HOST_RESERVED_SEGMENTS.includes(slug)
  );
}

/**
 * `visibility` is the publish record's: `public`, `unlisted` or
 * `circle:<name>`. A user host is public only, so a circle gallery is
 * always linked on the main site, where a signed-in member can open it.
 * `location` is the page's (`window.location`).
 */
export function galleryPublicUrl(
  owner: GalleryOwner,
  slug: string,
  visibility: string,
  location: { origin: string; protocol: string },
): string {
  if (
    owner.subdomainEnabled &&
    owner.subdomainHost &&
    !visibility.startsWith("circle:") &&
    hostAddressable(slug)
  ) {
    return `${location.protocol}//${owner.subdomainHost}/${slug}`;
  }
  return `${location.origin}/@${owner.username ?? owner.userId}/${slug}`;
}

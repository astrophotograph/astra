export function raToHMS(ra: number): string {
  const h = Math.floor(ra / 15);
  const m = Math.floor((ra / 15 - h) * 60);
  const s = ((ra / 15 - h) * 60 - m) * 60;
  return `${h}h ${m}m ${s.toFixed(1)}s`;
}

export function decToDMS(dec: number): string {
  const sign = dec >= 0 ? "+" : "-";
  const abs = Math.abs(dec);
  const d = Math.floor(abs);
  const m = Math.floor((abs - d) * 60);
  const s = ((abs - d) * 60 - m) * 60;
  return `${sign}${d}\u00b0 ${m}' ${s.toFixed(1)}"`;
}

export function formatDate(str: string | null): string {
  if (!str) return "";
  return new Date(str).toLocaleDateString(undefined, {
    year: "numeric",
    month: "long",
    day: "numeric",
  });
}

export function formatDateTime(str: string | null): string {
  if (!str) return "";
  const d = new Date(str);
  return (
    d.toLocaleDateString(undefined, {
      year: "numeric",
      month: "long",
      day: "numeric",
    }) +
    " at " +
    d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })
  );
}

export function parseUsername(): string | null {
  const match = window.location.pathname.match(/^\/@([^/]+)/);
  return match ? match[1] : null;
}

export interface OwnerInfo {
  username: string;
  /** Site-relative URL of the owner's profile on the host serving the page. */
  profileUrl: string;
}

function metaContent(name: string): string | null {
  const content = document
    .querySelector(`meta[name="${name}"]`)
    ?.getAttribute("content");
  return content ? content : null;
}

/**
 * Who owns the gallery and where their profile is. The daemon says so in
 * two meta tags (`astra:owner`, `astra:profile-url`), because the URL does
 * not always carry the username: on the owner's own host the gallery is at
 * `/slug` and the profile at `/`. Without the tags (an older daemon, a
 * mirror) the username is read from a `/@user/...` path, as before.
 */
export function ownerInfo(): OwnerInfo | null {
  const username = metaContent("astra:owner");
  const profileUrl = metaContent("astra:profile-url");
  // Site-relative only: one leading slash.
  if (username && profileUrl && /^\/(?!\/)/.test(profileUrl)) {
    return { username, profileUrl };
  }
  const fromPath = parseUsername();
  return fromPath ? { username: fromPath, profileUrl: `/@${fromPath}/` } : null;
}

/**
 * Composite images: one picture made of several stacks (H, O and S of a
 * night, or the R, G and B planes of a colour camera).
 *
 * A composite is an image like any other; the daemon lists what it is made
 * of in `components`, and marks each of those stacks with the composites it
 * feeds in `component_of`. The library shows the composite in place of its
 * stacks ("tucked"); the stacks stay images of their own, reachable from
 * the composite.
 */

import type { Image } from "@/lib/tauri/commands";

export const COMPOSITE_CONTENT_TYPE = "application/vnd.astra.composite+json";

export function isComposite(image: Pick<Image, "content_type">): boolean {
  return image.content_type === COMPOSITE_CONTENT_TYPE;
}

/** Channels of a composite in display order, e.g. ["S", "H", "O"]. */
export function compositeChannels(image: Pick<Image, "components">): string[] {
  return [...(image.components ?? [])]
    .sort((a, b) => a.position - b.position)
    .map((c) => c.channel);
}

/** Ids of the images in `images` that are tucked: components of a
 *  composite that is itself in `images` and not hidden. A stack whose
 *  composite is hidden, or not in this list, shows as usual. */
export function tuckedImageIds(images: readonly Image[]): Set<string> {
  const showing = new Set(
    images
      .filter((img) => isComposite(img) && !img.hidden)
      .map((img) => img.id),
  );
  const tucked = new Set<string>();
  if (showing.size === 0) return tucked;
  for (const image of images) {
    if (image.component_of?.some((id) => showing.has(id))) tucked.add(image.id);
  }
  return tucked;
}

/** `images` without the tucked ones: what a list of a library shows, and
 *  what a total over a library counts (a composite carries the exposure of
 *  its stacks, so counting both would count the night twice). */
export function withoutTucked<T extends Image>(images: readonly T[]): T[] {
  const tucked = tuckedImageIds(images);
  return tucked.size === 0
    ? [...images]
    : images.filter((img) => !tucked.has(img.id));
}

/** The look a composite was last rendered with (`metadata.composite.view`,
 *  a stretchinator view), or undefined when the image has none. */
export function compositeView(metadata: string | null | undefined): unknown {
  if (!metadata) return undefined;
  try {
    const parsed = JSON.parse(metadata) as { composite?: { view?: unknown } };
    return parsed.composite?.view ?? undefined;
  } catch {
    return undefined;
  }
}

/** What a composite's channels are prepared with before the mix
 *  (`metadata.composite.prep`: steps by channel id), as stored, or
 *  undefined. `@/lib/stretch/composite-prep` reads it. */
export function compositePrep(metadata: string | null | undefined): unknown {
  if (!metadata) return undefined;
  try {
    const parsed = JSON.parse(metadata) as { composite?: { prep?: unknown } };
    return parsed.composite?.prep ?? undefined;
  } catch {
    return undefined;
  }
}

/** A number from image metadata, in either stored form: a JSON number, or
 *  a FITS card as the uploader records it (`Some(IntegerNumber(17))`). */
function metadataNumber(
  metadata: Record<string, unknown>,
  keys: readonly string[],
): number | null {
  for (const key of keys) {
    const value = metadata[key];
    if (typeof value === "number" && Number.isFinite(value)) return value;
    if (typeof value === "string") {
      const found = value.match(/-?\d+(?:\.\d+)?(?:[eE][-+]?\d+)?/);
      if (found) return Number(found[0]);
    }
  }
  return null;
}

/** What a stack is made of, for a caption: `17 × 90 s`, `90 s`, or null
 *  when its metadata says neither. */
export function stackSummary(
  metadata: string | null | undefined,
): string | null {
  if (!metadata) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(metadata);
  } catch {
    return null;
  }
  if (typeof parsed !== "object" || parsed === null) return null;
  const record = parsed as Record<string, unknown>;
  const frames = metadataNumber(record, [
    "stacked_frames",
    "NCOMBINE",
    "STACKCNT",
    "IMGCOUNT",
  ]);
  const exposure = metadataNumber(record, ["exposure", "EXPTIME", "EXPOSURE"]);
  const seconds =
    exposure !== null && exposure > 0 ? `${+exposure.toFixed(1)} s` : null;
  if (frames !== null && frames > 1)
    return seconds ? `${frames} × ${seconds}` : `${frames} frames`;
  return seconds;
}

/** The colour each channel is drawn in, from a composite's stored look. */
export function channelColours(
  view: unknown,
): Record<string, [number, number, number]> {
  const out: Record<string, [number, number, number]> = {};
  const channels = (view as { channels?: unknown } | null | undefined)
    ?.channels;
  if (!Array.isArray(channels)) return out;
  for (const channel of channels as {
    id?: unknown;
    color?: unknown;
    enabled?: unknown;
  }[]) {
    const { id, color } = channel;
    if (
      typeof id === "string" &&
      channel.enabled !== false &&
      Array.isArray(color) &&
      color.length === 3 &&
      color.every((v) => typeof v === "number")
    ) {
      out[id] = color as [number, number, number];
    }
  }
  return out;
}

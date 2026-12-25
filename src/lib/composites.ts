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

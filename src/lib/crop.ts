/**
 * The owner's crop of an image: the rectangle of its frame that is the
 * picture.
 *
 * The daemon keeps it on the image (`crop_rect`, JSON text `{x, y, w, h}`
 * in pixels of the image's frame, origin top left) and every picture it
 * draws is already cut to it (`POST /api/images/{id}/crop`, see
 * `docs/hosting.md`). So the picture on screen shows a region of the
 * frame: all of it, or the crop. The crop tool selects a part of the
 * picture on screen; this module turns that selection into frame pixels,
 * and keeps a dragged selection inside the picture and large enough.
 */

import { z } from "zod";

/** The shortest side the daemon accepts, in frame pixels. */
export const MIN_SIDE = 32;

const cropRectSchema = z.object({
  x: z.number().int().nonnegative(),
  y: z.number().int().nonnegative(),
  w: z.number().int().positive(),
  h: z.number().int().positive(),
});

/** A rectangle in frame pixels: top left corner and size. */
export type CropRect = z.infer<typeof cropRectSchema>;

export interface Size {
  width: number;
  height: number;
}

/** The stored `crop_rect` text as a rectangle; anything else is no crop. */
export function parseCropRect(
  text: string | null | undefined,
): CropRect | null {
  if (!text) return null;
  try {
    const parsed = cropRectSchema.safeParse(JSON.parse(text));
    return parsed.success ? parsed.data : null;
  } catch {
    return null;
  }
}

/** A FITS header number in either form the daemon stores: a JSON number,
 *  or the card as the reader printed it (`Some(IntegerNumber(6224))`). */
function headerInt(value: unknown): number | null {
  if (typeof value === "number")
    return Number.isFinite(value) ? Math.round(value) : null;
  if (typeof value !== "string") return null;
  const card = value.match(/Number\((-?\d+(?:\.\d+)?)\)/);
  const number = Number(card ? card[1] : value);
  return Number.isFinite(number) && value.trim() !== ""
    ? Math.round(number)
    : null;
}

/** The size of an image's frame, from `NAXIS1` and `NAXIS2` in its
 *  metadata; null when they are not there. */
export function frameSize(metadata: string | null | undefined): Size | null {
  if (!metadata) return null;
  try {
    const meta = JSON.parse(metadata) as Record<string, unknown>;
    const width = headerInt(meta.NAXIS1 ?? meta.naxis1);
    const height = headerInt(meta.NAXIS2 ?? meta.naxis2);
    return width && height && width > 0 && height > 0
      ? { width, height }
      : null;
  } catch {
    return null;
  }
}

/** The part of the frame the picture on screen shows: the crop when
 *  there is one (and it fits), else all of it. */
export function shownRegion(frame: Size, crop: CropRect | null): CropRect {
  if (
    crop &&
    crop.x + crop.w <= frame.width &&
    crop.y + crop.h <= frame.height
  ) {
    return crop;
  }
  return { x: 0, y: 0, w: frame.width, h: frame.height };
}

/** Whether `rect` is all of `frame`: no crop at all. */
export function isWholeFrame(rect: CropRect, frame: Size): boolean {
  return (
    rect.x === 0 &&
    rect.y === 0 &&
    rect.w === frame.width &&
    rect.h === frame.height
  );
}

export function sameRect(a: CropRect, b: CropRect): boolean {
  return a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
}

/** A selection on the picture on screen: its edges as fractions of the
 *  picture, 0 at the left and top, 1 at the right and bottom. */
export interface Selection {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** All of the picture. */
export const WHOLE: Selection = { left: 0, top: 0, right: 1, bottom: 1 };

/**
 * `selection` as a rectangle in frame pixels, where the picture shows
 * `region` of the frame: whole pixels, inside the region, and no side
 * under `MIN_SIDE` (unless the region itself is smaller).
 */
export function toFrameRect(selection: Selection, region: CropRect): CropRect {
  const span = (
    from: number,
    to: number,
    origin: number,
    size: number,
  ): [number, number] => {
    const clamp = (v: number) =>
      Math.min(size, Math.max(0, Math.round(v * size)));
    let start = clamp(Math.min(from, to));
    let end = clamp(Math.max(from, to));
    const least = Math.min(MIN_SIDE, size);
    if (end - start < least) {
      // Grow towards whichever side has room, keeping the start if it can
      end = Math.min(size, start + least);
      start = end - least;
    }
    return [origin + start, end - start];
  };
  const [x, w] = span(selection.left, selection.right, region.x, region.w);
  const [y, h] = span(selection.top, selection.bottom, region.y, region.h);
  return { x, y, w, h };
}

/** What a drag takes hold of: the whole selection, an edge or a corner. */
export type Handle = "move" | "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";

export const HANDLES: readonly Exclude<Handle, "move">[] = [
  "nw",
  "n",
  "ne",
  "e",
  "se",
  "s",
  "sw",
  "w",
];

/**
 * The selection `start` after its `handle` was dragged by (`dx`, `dy`),
 * fractions of the picture. It never leaves the picture, and its sides
 * never get shorter than `min` (fractions too: `MIN_SIDE` frame pixels of
 * the region shown). Moving keeps its size.
 */
export function dragSelection(
  start: Selection,
  handle: Handle,
  dx: number,
  dy: number,
  min: { x: number; y: number },
): Selection {
  const clamp = (v: number, low: number, high: number) =>
    Math.min(high, Math.max(low, v));
  if (handle === "move") {
    const moveX = clamp(dx, -start.left, 1 - start.right);
    const moveY = clamp(dy, -start.top, 1 - start.bottom);
    return {
      left: start.left + moveX,
      right: start.right + moveX,
      top: start.top + moveY,
      bottom: start.bottom + moveY,
    };
  }
  const next = { ...start };
  if (handle.includes("w"))
    next.left = clamp(start.left + dx, 0, start.right - min.x);
  if (handle.includes("e"))
    next.right = clamp(start.right + dx, start.left + min.x, 1);
  if (handle.includes("n"))
    next.top = clamp(start.top + dy, 0, start.bottom - min.y);
  if (handle.includes("s"))
    next.bottom = clamp(start.bottom + dy, start.top + min.y, 1);
  return next;
}

/** The shortest a selection's sides may be, as fractions of a picture
 *  that shows `region`. */
export function minFractions(region: CropRect): { x: number; y: number } {
  return {
    x: Math.min(1, MIN_SIDE / region.w),
    y: Math.min(1, MIN_SIDE / region.h),
  };
}

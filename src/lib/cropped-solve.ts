/**
 * A plate solution and object positions for the picture on screen, when
 * the image has a crop (`@/lib/crop`).
 *
 * Plate solving runs on the whole frame, and what it stores is of the
 * whole frame: the solution (`metadata.plate_solve`) and the pixel
 * position of each catalogue object (`annotations`). The daemon's
 * pictures of a cropped image show only the crop, so whatever is placed
 * on the picture, or says how much sky it covers, has to follow. Nothing
 * stored is rewritten (a crop can be changed or removed): the fit is made
 * here, where it is read.
 *
 * `croppedSolve` is the daemon's `composite::store::cropped_plate_solve`
 * (which fits a composite's solution to its automatic crop), in
 * TypeScript: keep the two the same.
 */

import {
  frameSize,
  isWholeFrame,
  parseCropRect,
  shownRegion,
  type CropRect,
} from "./crop";

type Json = Record<string, unknown>;

const num = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;

const pair = (value: unknown): [number, number] | null => {
  if (!Array.isArray(value)) return null;
  const a = num(value[0]);
  const b = num(value[1]);
  return a === null || b === null ? null : [a, b];
};

/**
 * `solve` as the solution of the picture cropped out of its frame: the
 * same sky, a smaller picture.
 *
 * The frame size and field are the crop's. With a WCS the reference pixel
 * moves by the crop's corner (the WCS then holds for the cropped picture
 * exactly) and the centre is where the WCS puts the crop's middle;
 * without one the centre is left, at most half the crop off. `fullHeight`
 * is the height of the whole frame, for a solution that does not say
 * (`image_height`).
 */
export function croppedSolve<T extends Json>(
  solve: T,
  crop: CropRect,
  fullHeight?: number,
): T {
  const out: Json = { ...solve };
  const full = {
    w: num(solve.image_width),
    h: num(solve.image_height) ?? fullHeight ?? null,
  };
  // The field: by the pixel scale when there is one, else in proportion
  const scale = num(solve.pixel_scale);
  for (const [key, size, whole] of [
    ["width_deg", crop.w, full.w],
    ["height_deg", crop.h, full.h],
  ] as const) {
    const field = num(solve[key]);
    if (scale !== null && scale > 0) out[key] = (size * scale) / 3600;
    else if (field !== null && whole !== null && whole > 0)
      out[key] = (field * size) / whole;
  }
  out.image_width = crop.w;
  out.image_height = crop.h;

  // The crop's corner in the WCS's pixel frame: rows count from the top
  // in the pictures the daemon draws, from the bottom in a FITS file's
  // own WCS
  const wcs =
    solve.wcs && typeof solve.wcs === "object" ? (solve.wcs as Json) : null;
  const crpix = pair(wcs?.crpix);
  const cornerY =
    wcs?.pixel_origin === "top-left"
      ? crop.y
      : full.h === null
        ? null
        : full.h - crop.y - crop.h;
  if (!wcs || !crpix || cornerY === null) return out as T;
  const moved: [number, number] = [crpix[0] - crop.x, crpix[1] - cornerY];
  out.wcs = { ...wcs, crpix: moved };

  const crval = pair(wcs.crval);
  const cd = Array.isArray(wcs.cd)
    ? [pair(wcs.cd[0]), pair(wcs.cd[1])]
    : [null, null];
  if (crval && cd[0] && cd[1]) {
    // The middle of the cropped picture, from the reference pixel, on the
    // tangent plane (degrees east and north), then onto the sky
    const rad = Math.PI / 180;
    const dx = crop.w / 2 - moved[0];
    const dy = crop.h / 2 - moved[1];
    const xi = (cd[0][0] * dx + cd[0][1] * dy) * rad;
    const eta = (cd[1][0] * dx + cd[1][1] * dy) * rad;
    const ra0 = crval[0] * rad;
    const dec0 = crval[1] * rad;
    const along = Math.cos(dec0) - eta * Math.sin(dec0);
    const ra = (ra0 + Math.atan2(xi, along)) / rad;
    out.center_ra = ((ra % 360) + 360) % 360;
    out.center_dec =
      Math.atan2(Math.sin(dec0) + eta * Math.cos(dec0), Math.hypot(along, xi)) /
      rad;
  }
  return out as T;
}

/** The crop of `image` that its picture shows, or null when the picture
 *  is the whole frame (no crop, or no frame size to check it against). */
export function cropOf(image: {
  metadata?: string | null;
  crop_rect?: string | null;
}): { crop: CropRect; frame: { width: number; height: number } } | null {
  const frame = frameSize(image.metadata);
  if (!frame) return null;
  const crop = shownRegion(frame, parseCropRect(image.crop_rect));
  return isWholeFrame(crop, frame) ? null : { crop, frame };
}

/**
 * The plate solution of the picture of `image` as it is shown: the stored
 * one (`plate_solve`, already parsed out of the image's metadata), fitted
 * to the image's crop when it has one. Null when there is none.
 */
export function shownSolve<T extends Json>(
  solve: T | null | undefined,
  image: { metadata?: string | null; crop_rect?: string | null },
): T | null {
  if (!solve || typeof solve !== "object") return null;
  const cropped = cropOf(image);
  return cropped
    ? croppedSolve(solve, cropped.crop, cropped.frame.height)
    : solve;
}

/** A position in whole-frame pixels (origin top left) as a position in
 *  the picture cropped to `crop`. It may lie outside the picture. */
export function croppedPixel(
  x: number,
  y: number,
  crop: CropRect,
): { x: number; y: number } {
  return { x: x - crop.x, y: y - crop.y };
}

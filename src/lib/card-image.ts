/**
 * The picture for a large card (a session on the observations page).
 *
 * The 256 px thumbnail is made for small tiles and shows its pixels on a
 * card a third of the page across. On the web the daemon scales the
 * stored preview to a card's size on request (`GET /api/images/{id}/card`,
 * long edge 960 px); the desktop app has only the thumbnail it embeds.
 */

import { isTauri } from "./tauri/transport";

interface CardImage {
  id: string;
  thumbnail?: string | null;
  updated_at?: string | null;
}

export function cardImageSrc(
  image: CardImage | null | undefined,
): string | undefined {
  if (!image) return undefined;
  if (isTauri()) return image.thumbnail ?? undefined;
  // Versioned on the row's update stamp, as the thumbnail's address is:
  // processing bumps it when it replaces the pictures
  const version = encodeURIComponent(image.updated_at ?? "");
  return `/api/images/${image.id}/card?v=${version}`;
}

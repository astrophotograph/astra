/**
 * Palettes: which colour each channel of a composite is drawn in.
 *
 * A palette is a static mapping, one colour per channel, which is what a
 * stretchinator view says directly (`channels[].color`: the share of the
 * channel that goes to red, green and blue). So a palette is only a way to
 * fill in a view's colours, and a view whose colours were moved by hand is
 * a custom palette.
 *
 * The same presets, with the same colours, as the daemon's
 * `composite::palette` (src-tauri/src/composite/palette.rs): what the server
 * renders for a palette name is what `applyPalette` draws here.
 */
import type { Rgb, View } from "stretchinator";

export type PaletteId = "sho" | "hoo" | "rgb" | "bicolour" | "mono";

export interface Palette {
  id: PaletteId;
  /** Short name for a button. */
  name: string;
  /** What it does, for a tooltip. */
  hint: string;
}

/** Every preset, in the order a view is matched against them. */
export const PALETTES: readonly Palette[] = [
  { id: "sho", name: "SHO", hint: "Hubble palette: S red, H green, O blue" },
  { id: "hoo", name: "HOO", hint: "H red, O green and blue" },
  { id: "rgb", name: "RGB", hint: "R, G and B planes straight through" },
  {
    id: "bicolour",
    name: "Two-colour",
    hint: "First channel red, second cyan",
  },
  { id: "mono", name: "Mono", hint: "One channel, shown grey" },
];

const RED: Rgb = [1, 0, 0];
const GREEN: Rgb = [0, 1, 0];
const BLUE: Rgb = [0, 0, 1];
const CYAN: Rgb = [0, 1, 1];
const WHITE: Rgb = [1, 1, 1];

/** The channels a palette names, in its order; others follow, by id. */
const ORDER: Record<PaletteId, readonly string[]> = {
  sho: ["S", "H", "O"],
  hoo: ["H", "O"],
  rgb: ["R", "G", "B"],
  bicolour: ["H"],
  mono: ["H"],
};

/** `ids` without repeats, in the palette's order. */
export function orderedChannels(
  ids: readonly string[],
  palette: PaletteId,
): string[] {
  const rank = (id: string) => {
    const at = ORDER[palette].indexOf(id);
    return at < 0 ? Number.MAX_SAFE_INTEGER : at;
  };
  return [...new Set(ids)].sort(
    (a, b) => rank(a) - rank(b) || (a < b ? -1 : a > b ? 1 : 0),
  );
}

/** The colour `palette` draws `id` in, or null when it has no place for it
 *  (the channel is then switched off). `index` is its place in
 *  `orderedChannels`. */
function colourOf(palette: PaletteId, id: string, index: number): Rgb | null {
  switch (palette) {
    case "sho":
      return id === "S" ? RED : id === "H" ? GREEN : id === "O" ? BLUE : null;
    case "hoo":
      return id === "H" ? RED : id === "O" ? CYAN : null;
    case "rgb":
      return id === "R" ? RED : id === "G" ? GREEN : id === "B" ? BLUE : null;
    case "bicolour":
      return index === 0 ? RED : index === 1 ? CYAN : null;
    case "mono":
      return index === 0 ? WHITE : null;
  }
}

/** Per channel id: its colour under `palette`, null when switched off. */
export function paletteColours(
  ids: readonly string[],
  palette: PaletteId,
): Record<string, Rgb | null> {
  const out: Record<string, Rgb | null> = {};
  orderedChannels(ids, palette).forEach((id, index) => {
    out[id] = colourOf(palette, id, index);
  });
  return out;
}

/** The palette a set of channels gets when nobody chose one. */
export function defaultPalette(ids: readonly string[]): PaletteId {
  const has = (id: string) => ids.includes(id);
  const distinct = new Set(ids).size;
  if (has("S") && has("H") && has("O")) return "sho";
  if (has("R") && has("G") && has("B")) return "rgb";
  if (distinct === 2 && has("H") && has("O")) return "hoo";
  if (distinct >= 2) return "bicolour";
  return "mono";
}

/**
 * The presets worth offering for these channels, the default first: a
 * named preset (SHO, HOO, RGB) when every channel it names is there, the
 * two-colour one for filters it would not otherwise cover, mono for a
 * single channel. Presets that come to the same colours are offered once.
 */
export function palettesFor(ids: readonly string[]): Palette[] {
  const distinct = new Set(ids).size;
  const first = defaultPalette(ids);
  const applies = (id: PaletteId): boolean => {
    switch (id) {
      case "sho":
      case "hoo":
      case "rgb":
        return ORDER[id].every((channel) => ids.includes(channel));
      case "bicolour":
        return distinct >= 2 && first !== "rgb";
      case "mono":
        return distinct === 1;
    }
  };
  const seen = new Set<string>();
  return PALETTES.filter(
    (palette) => palette.id === first || applies(palette.id),
  )
    .sort((a, b) => Number(b.id === first) - Number(a.id === first))
    .filter((palette) => {
      const key = JSON.stringify(paletteColours(ids, palette.id));
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
}

/**
 * `view` with the colours of `palette`: each channel's `color` and
 * `enabled`, and nothing else. Stretches, curves, green removal and
 * saturation stay as they are; so does the order of the channels.
 */
export function applyPalette(view: View, palette: PaletteId): View {
  const colours = paletteColours(
    view.channels.map((ch) => ch.id),
    palette,
  );
  return {
    ...view,
    channels: view.channels.map((ch) => {
      const colour = colours[ch.id];
      return colour
        ? { ...ch, enabled: true, color: [...colour] as Rgb }
        : { ...ch, enabled: false };
    }),
  };
}

const sameColour = (a: Rgb, b: Rgb) =>
  a.every((v, i) => Math.abs(v - b[i]) < 1e-9);

/**
 * The preset whose colours `view` has, or null when they were set by hand
 * (a custom palette). Only the colours of the channels that are switched
 * on count, and they must be exactly the channels the preset draws.
 */
export function matchingPalette(view: View): PaletteId | null {
  const ids = view.channels.map((ch) => ch.id);
  const drawn = view.channels.filter((ch) => ch.enabled);
  for (const palette of PALETTES) {
    const colours = paletteColours(ids, palette.id);
    const wanted = Object.entries(colours).filter(
      ([, colour]) => colour !== null,
    );
    if (
      wanted.length === drawn.length &&
      drawn.every((ch) => {
        const colour = colours[ch.id];
        return !!colour && sameColour(ch.color, colour);
      })
    ) {
      return palette.id;
    }
  }
  return null;
}

/** A colour as CSS, for a swatch or a tab: the weights, clipped to 0..1. */
export function cssColour(colour: Rgb): string {
  const byte = (v: number) => Math.round(Math.min(Math.max(v, 0), 1) * 255);
  return `rgb(${byte(colour[0])}, ${byte(colour[1])}, ${byte(colour[2])})`;
}

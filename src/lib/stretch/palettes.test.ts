import { describe, expect, it } from "vitest";
import type { View } from "stretchinator";
import {
  applyPalette,
  cssColour,
  defaultPalette,
  matchingPalette,
  orderedChannels,
  paletteColours,
  palettesFor,
} from "./palettes";

function view(ids: string[]): View {
  return {
    channels: ids.map((id, i) => ({
      id,
      enabled: true,
      color: [1, 1, 1],
      auto: false,
      black: 0.01 * (i + 1),
      white: 0.9,
      mid: 0.1 * (i + 1),
      curve: [
        [0, 0],
        [0.5, 0.6 + 0.01 * i],
        [1, 1],
      ],
    })),
    linked: false,
    master: [
      [0, 0],
      [0.4, 0.5],
      [1, 1],
    ],
    saturation: 1.2,
    greenRemoval: 0.3,
    background: 0.2,
  };
}

const colours = (v: View) =>
  Object.fromEntries(
    v.channels.map((ch) => [ch.id, ch.enabled ? ch.color : null]),
  );

describe("palette presets", () => {
  it("have the daemon's colours", () => {
    expect(paletteColours(["H", "O", "S"], "sho")).toEqual({
      S: [1, 0, 0],
      H: [0, 1, 0],
      O: [0, 0, 1],
    });
    expect(paletteColours(["O", "H"], "hoo")).toEqual({
      H: [1, 0, 0],
      O: [0, 1, 1],
    });
    expect(paletteColours(["B", "G", "R"], "rgb")).toEqual({
      R: [1, 0, 0],
      G: [0, 1, 0],
      B: [0, 0, 1],
    });
    // Any two channels: H first when there is one, else by id
    expect(paletteColours(["S", "H"], "bicolour")).toEqual({
      H: [1, 0, 0],
      S: [0, 1, 1],
    });
    expect(paletteColours(["S", "O"], "bicolour")).toEqual({
      O: [1, 0, 0],
      S: [0, 1, 1],
    });
    expect(paletteColours(["O"], "mono")).toEqual({ O: [1, 1, 1] });
  });

  it("switch off the channels they have no place for", () => {
    expect(paletteColours(["H", "O", "S"], "hoo")).toEqual({
      H: [1, 0, 0],
      O: [0, 1, 1],
      S: null,
    });
    expect(paletteColours(["H", "O", "S"], "bicolour").S).toBeNull();
  });

  it("list channels in their own order", () => {
    expect(orderedChannels(["H", "O", "S"], "sho")).toEqual(["S", "H", "O"]);
    expect(orderedChannels(["O", "H", "O"], "hoo")).toEqual(["H", "O"]);
    expect(orderedChannels(["S", "O", "H"], "bicolour")).toEqual([
      "H",
      "O",
      "S",
    ]);
  });

  it("default as the daemon defaults", () => {
    expect(defaultPalette(["H", "O", "S"])).toBe("sho");
    expect(defaultPalette(["R", "G", "B"])).toBe("rgb");
    expect(defaultPalette(["H", "O"])).toBe("hoo");
    expect(defaultPalette(["H", "S"])).toBe("bicolour");
    expect(defaultPalette(["O", "S"])).toBe("bicolour");
    expect(defaultPalette(["H"])).toBe("mono");
  });

  it("are offered when they apply to the channels there are, the default first", () => {
    const offered = (ids: string[]) => palettesFor(ids).map((p) => p.id);
    // Two-colour over H, O (and S) is HOO's colours: offered once
    expect(offered(["H", "O", "S"])).toEqual(["sho", "hoo"]);
    expect(offered(["H", "O"])).toEqual(["hoo"]);
    expect(offered(["H", "S"])).toEqual(["bicolour"]);
    expect(offered(["O", "S"])).toEqual(["bicolour"]);
    expect(offered(["R", "G", "B"])).toEqual(["rgb"]);
    expect(offered(["H"])).toEqual(["mono"]);
  });
});

describe("applyPalette", () => {
  it("sets the colours and nothing else", () => {
    const before = view(["S", "H", "O"]);
    const after = applyPalette(before, "sho");
    expect(colours(after)).toEqual({
      S: [1, 0, 0],
      H: [0, 1, 0],
      O: [0, 0, 1],
    });
    // Stretches, curves, order and the rest of the view are untouched
    const strip = (v: View) => ({
      ...v,
      channels: v.channels.map(({ color: _c, enabled: _e, ...rest }) => rest),
    });
    expect(strip(after)).toEqual(strip(before));
    expect(before.channels[0].color).toEqual([1, 1, 1]);
  });

  it("switches a channel off without losing its settings, and back on", () => {
    const sho = applyPalette(view(["S", "H", "O"]), "sho");
    const hoo = applyPalette(sho, "hoo");
    expect(colours(hoo)).toEqual({ S: null, H: [1, 0, 0], O: [0, 1, 1] });
    expect(hoo.channels[0].mid).toBe(sho.channels[0].mid);
    expect(colours(applyPalette(hoo, "sho"))).toEqual(colours(sho));
  });
});

describe("matchingPalette", () => {
  it("names the preset a view has the colours of", () => {
    expect(matchingPalette(applyPalette(view(["S", "H", "O"]), "sho"))).toBe(
      "sho",
    );
    expect(matchingPalette(applyPalette(view(["S", "H", "O"]), "hoo"))).toBe(
      "hoo",
    );
    expect(matchingPalette(applyPalette(view(["H", "O"]), "hoo"))).toBe("hoo");
    expect(matchingPalette(applyPalette(view(["H", "S"]), "bicolour"))).toBe(
      "bicolour",
    );
    expect(matchingPalette(applyPalette(view(["R", "G", "B"]), "rgb"))).toBe(
      "rgb",
    );
  });

  it("calls anything else custom", () => {
    const sho = applyPalette(view(["S", "H", "O"]), "sho");
    const moved: View = {
      ...sho,
      channels: sho.channels.map((ch) =>
        ch.id === "O" ? { ...ch, color: [0, 0.3, 1] } : ch,
      ),
    };
    expect(matchingPalette(moved)).toBeNull();
    // A channel switched off by hand is not the preset either
    const off: View = {
      ...sho,
      channels: sho.channels.map((ch) =>
        ch.id === "S" ? { ...ch, enabled: false } : ch,
      ),
    };
    expect(matchingPalette(off)).toBeNull();
    // Stretches and curves play no part
    const stretched: View = {
      ...sho,
      channels: sho.channels.map((ch) => ({ ...ch, mid: 0.33 })),
    };
    expect(matchingPalette(stretched)).toBe("sho");
  });
});

describe("cssColour", () => {
  it("clips weights to what a screen shows", () => {
    expect(cssColour([1, 0, 0])).toBe("rgb(255, 0, 0)");
    expect(cssColour([0, 1.6, 0.5])).toBe("rgb(0, 255, 128)");
  });
});

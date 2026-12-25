import { describe, expect, it } from "vitest";
import { autoStretch, parseView, type DisplayPayload } from "stretchinator";
import {
  canApply,
  defaultCompositeView,
  isNamedPayload,
  LINKED_SIGMA,
  setChannelColour,
  setChannelEnabled,
  setPalette,
  startComposite,
  type NamedPayload,
} from "./composite-state";
import { matchingPalette } from "./palettes";
import { autoChannel, setChannel } from "./view-state";

const stat = (median: number) => ({
  median,
  p25: median * 0.9,
  mad: median / 20,
  count: 1000,
});

/** A payload of named planes, 2x1, with a flat histogram per plane. */
function payload(ids: string[], medians: number[]): NamedPayload {
  const bins = 64;
  return {
    version: 2,
    width: 2,
    height: 1,
    channels: ids.length,
    fullWidth: 2,
    fullHeight: 1,
    histBins: bins,
    pixelFormat: "f32",
    stats: medians.map(stat),
    linkedStats: ids.length > 1 ? medians.map(stat) : [],
    refChannel: Math.max(ids.indexOf("G"), Math.min(1, ids.length - 1)),
    greenRemoval: 0.5,
    saturation: 1,
    histograms: ids.map(() => new Uint32Array(bins).fill(10)),
    planes: ids.map(() => new Float32Array([0.1, 0.2])),
    channelIds: ids,
  };
}

describe("isNamedPayload", () => {
  it("tells a composite's payload from an image's", () => {
    const named = payload(["S", "H", "O"], [0.1, 0.2, 0.05]);
    expect(isNamedPayload(named)).toBe(true);
    const { channelIds: _ids, ...image } = named;
    expect(isNamedPayload(image as DisplayPayload)).toBe(false);
  });
});

describe("defaultCompositeView", () => {
  it("is the daemon's default look and a valid view", () => {
    const sho = defaultCompositeView(["H", "O", "S"]);
    expect(sho.channels.map((ch) => ch.id)).toEqual(["S", "H", "O"]);
    expect(sho.linked).toBe(false);
    expect(sho.greenRemoval).toBe(0.5);
    expect(sho.background).toBe(0.2);
    expect(sho.channels.every((ch) => ch.auto && ch.enabled)).toBe(true);
    expect(matchingPalette(sho)).toBe("sho");
    expect(parseView(sho)).not.toBeNull();

    const rgb = defaultCompositeView(["B", "G", "R"]);
    expect(rgb.channels.map((ch) => ch.id)).toEqual(["R", "G", "B"]);
    expect(rgb.linked).toBe(true);
    expect(rgb.greenRemoval).toBe(0);

    const hoo = defaultCompositeView(["H", "O", "S"], "hoo");
    expect(hoo.channels.find((ch) => ch.id === "S")?.enabled).toBe(false);
  });
});

describe("startComposite", () => {
  it("opens on the default look when nothing is stored, with numbers written out", () => {
    const p = payload(["S", "H", "O"], [0.1, 0.2, 0.05]);
    const state = startComposite(p);
    expect(state.view.linked).toBe(false);
    expect(state.bgPercent).toBe(0.2);
    expect(state.sigma).toBe(LINKED_SIGMA);
    expect(matchingPalette(state.view)).toBe("sho");
    expect(state.view.greenRemoval).toBe(0.5);
    // Each channel has the stretch its own statistics give
    state.view.channels.forEach((ch) => {
      const median = p.stats[p.channelIds.indexOf(ch.id)].median;
      const auto = autoStretch(median, median / 20, 0.2);
      expect(ch.auto).toBe(false);
      expect(ch.black).toBeCloseTo(auto.black, 12);
      expect(ch.mid).toBeCloseTo(auto.mid, 12);
      expect(ch.white).toBe(1);
    });
    expect(parseView(state.view)).not.toBeNull();
  });

  it("opens on the stored look, keeping numbers set by hand", () => {
    const p = payload(["S", "H", "O"], [0.1, 0.2, 0.05]);
    const stored = defaultCompositeView(["S", "H", "O"], "hoo");
    stored.saturation = 1.4;
    stored.channels = stored.channels.map((ch) =>
      ch.id === "H"
        ? { ...ch, auto: false, black: 0.11, white: 0.8, mid: 0.07 }
        : ch,
    );
    const state = startComposite(p, stored);
    expect(matchingPalette(state.view)).toBe("hoo");
    expect(state.view.saturation).toBe(1.4);
    const h = state.view.channels.find((ch) => ch.id === "H")!;
    expect([h.black, h.white, h.mid]).toEqual([0.11, 0.8, 0.07]);
    const o = state.view.channels.find((ch) => ch.id === "O")!;
    expect(o.auto).toBe(false);
    expect(o.mid).toBeCloseTo(autoStretch(0.05, 0.05 / 20, 0.2).mid, 12);
  });

  it("ignores a stored view of other channels, and one that is not a view", () => {
    const p = payload(["H", "O"], [0.2, 0.05]);
    const other = defaultCompositeView(["S", "H", "O"]);
    expect(matchingPalette(startComposite(p, other).view)).toBe("hoo");
    expect(
      startComposite(p, { nonsense: true }).view.channels.map((ch) => ch.id),
    ).toEqual(["H", "O"]);
  });

  it("gives linked R, G and B planes one stretch", () => {
    const p = payload(["R", "G", "B"], [0.1, 0.12, 0.08]);
    const state = startComposite(p);
    expect(state.view.linked).toBe(false);
    expect(matchingPalette(state.view)).toBe("rgb");
    const [r, g, b] = state.view.channels;
    // One scale and one midtone; a shadow point per plane
    expect(r.mid).toBeCloseTo(g.mid, 12);
    expect(g.mid).toBeCloseTo(b.mid, 12);
    expect(r.white - r.black).toBeCloseTo(g.white - g.black, 6);
    expect(parseView(state.view)).not.toBeNull();
  });
});

describe("composite changes", () => {
  const start = () =>
    startComposite(payload(["S", "H", "O"], [0.1, 0.2, 0.05]));

  it("a palette changes colours and keeps a stretch set by hand", () => {
    const moved = setChannel(start(), "H", { mid: 0.33 });
    const hoo = setPalette(moved, "hoo");
    expect(matchingPalette(hoo.view)).toBe("hoo");
    expect(hoo.view.channels.find((ch) => ch.id === "H")?.mid).toBe(0.33);
    expect(hoo.view.channels.find((ch) => ch.id === "S")?.enabled).toBe(false);
  });

  it("a colour set by hand makes the palette custom", () => {
    const state = setChannelColour(start(), "O", [0, 0.4, 3]);
    expect(state.view.channels.find((ch) => ch.id === "O")?.color).toEqual([
      0, 0.4, 2,
    ]);
    expect(matchingPalette(state.view)).toBeNull();
    expect(parseView(state.view)).not.toBeNull();
  });

  it("channels switch off and on; nothing to draw cannot be applied", () => {
    let state = start();
    expect(canApply(state.view)).toBe(true);
    for (const id of ["S", "H", "O"])
      state = setChannelEnabled(state, id, false);
    expect(canApply(state.view)).toBe(false);
    state = setChannelEnabled(state, "H", true);
    expect(canApply(state.view)).toBe(true);
    expect(state.view.channels.map((ch) => ch.enabled)).toEqual([
      false,
      true,
      false,
    ]);
  });

  it("the live editor's per-channel changes work on it", () => {
    const state = autoChannel(setChannel(start(), "O", { black: 0.5 }), "O", {
      median: 0.05,
      mad: 0.0025,
    });
    const o = state.view.channels.find((ch) => ch.id === "O")!;
    expect(o.black).toBeCloseTo(autoStretch(0.05, 0.0025, 0.2).black, 12);
  });
});

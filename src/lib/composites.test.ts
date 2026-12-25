import { describe, expect, it } from "vitest";
import type { Image } from "@/lib/tauri/commands";
import {
  COMPOSITE_CONTENT_TYPE,
  compositeChannels,
  channelColours,
  compositeView,
  stackSummary,
  isComposite,
  tuckedImageIds,
  withoutTucked,
} from "./composites";

function image(id: string, extra: Partial<Image> = {}): Image {
  return {
    id,
    user_id: "u",
    collection_id: null,
    filename: `${id}.fits`,
    url: null,
    summary: null,
    description: null,
    content_type: "image/fits",
    favorite: false,
    tags: null,
    visibility: null,
    location: null,
    annotations: null,
    metadata: null,
    created_at: "2026-12-18T00:00:00",
    updated_at: "2026-12-18T00:00:00",
    thumbnail: null,
    fits_url: null,
    hidden: false,
    ...extra,
  };
}

const component = (image_id: string, channel: string, position: number) => ({
  image_id,
  channel,
  source_plane: "L",
  position,
});

function library(compositeExtra: Partial<Image> = {}): Image[] {
  return [
    image("h", { component_of: ["sho"] }),
    image("o", { component_of: ["sho"] }),
    image("s", { component_of: ["sho"] }),
    image("sho", {
      content_type: COMPOSITE_CONTENT_TYPE,
      components: [
        component("o", "O", 2),
        component("s", "S", 0),
        component("h", "H", 1),
      ],
      ...compositeExtra,
    }),
    image("other", { component_of: [], components: [] }),
  ];
}

describe("composites", () => {
  it("tells a composite by its content type", () => {
    expect(
      isComposite(image("a", { content_type: COMPOSITE_CONTENT_TYPE })),
    ).toBe(true);
    expect(isComposite(image("a"))).toBe(false);
    expect(isComposite(image("a", { content_type: null }))).toBe(false);
  });

  it("lists channels in display order", () => {
    expect(compositeChannels(library()[3])).toEqual(["S", "H", "O"]);
    expect(compositeChannels(image("a"))).toEqual([]);
  });

  it("tucks the stacks of a composite that is showing", () => {
    expect([...tuckedImageIds(library())].sort()).toEqual(["h", "o", "s"]);
    expect(withoutTucked(library()).map((i) => i.id)).toEqual(["sho", "other"]);
  });

  it("shows the stacks again when their composite is hidden", () => {
    const images = library({ hidden: true });
    expect(tuckedImageIds(images).size).toBe(0);
    expect(withoutTucked(images)).toHaveLength(5);
  });

  it("shows a stack whose composite is not in the list", () => {
    const images = library().filter((i) => i.id !== "sho");
    expect(withoutTucked(images).map((i) => i.id)).toEqual([
      "h",
      "o",
      "s",
      "other",
    ]);
  });

  it("tucks a stack that feeds two composites when either is showing", () => {
    const images = [
      image("h", { component_of: ["gone", "hoo"] }),
      image("hoo", { content_type: COMPOSITE_CONTENT_TYPE }),
    ];
    expect(withoutTucked(images).map((i) => i.id)).toEqual(["hoo"]);
  });

  it("leaves a library from an older server untouched", () => {
    const images = [image("a"), image("b")];
    expect(withoutTucked(images)).toEqual(images);
  });
});

describe("compositeView", () => {
  it("reads the stored look of a composite", () => {
    const view = { channels: [], linked: false };
    expect(
      compositeView(JSON.stringify({ composite: { view, palette: "sho" } })),
    ).toEqual(view);
  });

  it("is undefined for an image without one", () => {
    expect(compositeView(null)).toBeUndefined();
    expect(compositeView(JSON.stringify({ FILTER: "H" }))).toBeUndefined();
    expect(compositeView("not json")).toBeUndefined();
  });
});

describe("stackSummary", () => {
  it("reads frames and sub-exposure in either stored form", () => {
    expect(
      stackSummary(
        JSON.stringify({
          IMGCOUNT: "Some(IntegerNumber(17))",
          EXPTIME: "Some(RealFloatingNumber(90.0))",
        }),
      ),
    ).toBe("17 × 90 s");
    expect(
      stackSummary(JSON.stringify({ stacked_frames: 120, exposure: 10 })),
    ).toBe("120 × 10 s");
    expect(stackSummary(JSON.stringify({ exposure: 0.5 }))).toBe("0.5 s");
    expect(stackSummary(JSON.stringify({ stacked_frames: 30 }))).toBe(
      "30 frames",
    );
  });

  it("is null when the metadata says neither", () => {
    expect(stackSummary(null)).toBeNull();
    expect(stackSummary("not json")).toBeNull();
    expect(stackSummary(JSON.stringify({ FILTER: "H" }))).toBeNull();
  });
});

describe("channelColours", () => {
  it("gives the colour of each channel that is switched on", () => {
    expect(
      channelColours({
        channels: [
          { id: "S", enabled: true, color: [1, 0, 0] },
          { id: "H", enabled: false, color: [0, 1, 0] },
          { id: "O", color: [0, 0, 1] },
          { id: "X", enabled: true, color: [1, 2] },
        ],
      }),
    ).toEqual({ S: [1, 0, 0], O: [0, 0, 1] });
    expect(channelColours(undefined)).toEqual({});
    expect(channelColours({ channels: "no" })).toEqual({});
  });
});

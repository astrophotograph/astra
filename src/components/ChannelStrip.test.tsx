// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { ChannelStrip, CompositeLinks } from "./ChannelStrip";
import type { Image, ImageComponentRef } from "@/lib/tauri/commands";

const { images } = vi.hoisted(() => ({
  images: {} as Record<string, unknown>,
}));
vi.mock("@/hooks/use-images", () => ({
  useImage: (id: string) => ({ data: images[id] }),
}));

function stack(id: string, filter: string, frames: number): Partial<Image> {
  return {
    id,
    filename: `IC 1848-${filter}.fits`,
    summary: "IC 1848",
    thumbnail: `/api/images/${id}/thumbnail?v=1`,
    metadata: JSON.stringify({
      FILTER: filter,
      IMGCOUNT: `Some(IntegerNumber(${frames}))`,
      EXPTIME: "Some(RealFloatingNumber(90.0))",
    }),
  };
}

const component = (
  image_id: string,
  channel: string,
  position: number,
): ImageComponentRef => ({
  image_id,
  channel,
  source_plane: "L",
  position,
});

const sho = {
  channels: [
    { id: "S", enabled: true, color: [1, 0, 0] },
    { id: "H", enabled: true, color: [0, 1, 0] },
    { id: "O", enabled: true, color: [0, 0, 1] },
  ],
};

const tiles = () =>
  within(screen.getByRole("region", { name: "Channels" })).getAllByRole("link");

afterEach(() => {
  cleanup();
  for (const key of Object.keys(images)) delete images[key];
});

describe("ChannelStrip", () => {
  it("shows a tile per stack in display order, each linking to the stack", () => {
    images.h = stack("h", "H", 17);
    images.o = stack("o", "O", 12);
    images.s = stack("s", "S", 9);
    render(
      <MemoryRouter>
        <ChannelStrip
          components={[
            component("o", "O", 2),
            component("s", "S", 0),
            component("h", "H", 1),
          ]}
          view={sho}
        />
      </MemoryRouter>,
    );

    expect(tiles().map((a) => a.getAttribute("aria-label"))).toEqual([
      "S channel",
      "H channel",
      "O channel",
    ]);
    expect(tiles().map((a) => a.getAttribute("href"))).toEqual([
      "/i/s",
      "/i/h",
      "/i/o",
    ]);
    expect(screen.getByText("Made of 3 stacks")).toBeInTheDocument();
    // What each stack is made of, from its own headers
    expect(within(tiles()[1]).getByText("17 × 90 s")).toBeInTheDocument();
    expect(within(tiles()[0]).getByText("9 × 90 s")).toBeInTheDocument();
    expect(within(tiles()[1]).getByRole("img")).toHaveAttribute(
      "src",
      "/api/images/h/thumbnail?v=1",
    );
  });

  it("tints each channel with the colour the composite draws it in", () => {
    render(
      <MemoryRouter>
        <ChannelStrip
          components={[
            component("s", "S", 0),
            component("h", "H", 1),
            component("o", "O", 2),
          ]}
          view={sho}
        />
      </MemoryRouter>,
    );
    const colour = (id: string) =>
      screen.getByTestId(`channel-colour-${id}`).style.backgroundColor;
    expect(colour("S")).toBe("rgb(255, 0, 0)");
    expect(colour("H")).toBe("rgb(0, 255, 0)");
    expect(colour("O")).toBe("rgb(0, 0, 255)");
    // The letters stay in the text colour whatever the channel's colour:
    // blue on the dark panel cannot be read.
    for (const id of ["S", "H", "O"]) {
      const label = screen.getByTestId(`channel-label-${id}`);
      expect(label.textContent).toBe(id);
      expect(label.style.color).toBe("");
      expect(label.className).toContain("text-foreground");
    }
  });

  it("falls back to grey without a stored look, and marks a channel that is off", () => {
    const { rerender } = render(
      <MemoryRouter>
        <ChannelStrip
          components={[component("h", "H", 0), component("o", "O", 1)]}
        />
      </MemoryRouter>,
    );
    expect(screen.getByTestId("channel-colour-H").style.backgroundColor).toBe(
      "rgb(148, 163, 184)",
    );

    rerender(
      <MemoryRouter>
        <ChannelStrip
          components={[component("h", "H", 0), component("o", "O", 1)]}
          view={{
            channels: [
              { id: "H", enabled: true, color: [1, 0, 0] },
              { id: "O", enabled: false, color: [0, 1, 1] },
            ],
          }}
        />
      </MemoryRouter>,
    );
    expect(within(tiles()[1]).getByText("off")).toBeInTheDocument();
    expect(within(tiles()[0]).queryByText("off")).not.toBeInTheDocument();
  });

  it("is nothing for an image that is not a composite", () => {
    const { container } = render(
      <MemoryRouter>
        <ChannelStrip components={[]} />
      </MemoryRouter>,
    );
    expect(container).toBeEmptyDOMElement();
  });
});

describe("CompositeLinks", () => {
  it("links a stack back to the composites it feeds", () => {
    images.sho = {
      id: "sho",
      filename: "IC 1848 SHO.composite.json",
      summary: "IC 1848",
    };
    render(
      <MemoryRouter>
        <CompositeLinks compositeIds={["sho", "unloaded"]} />
      </MemoryRouter>,
    );
    const links = screen.getAllByRole("link");
    expect(links.map((a) => a.getAttribute("href"))).toEqual([
      "/i/sho",
      "/i/unloaded",
    ]);
    expect(links[0]).toHaveTextContent("IC 1848 SHO");
    expect(links[1]).toHaveTextContent("a composite");
    expect(screen.getByText("Channel of")).toBeInTheDocument();
  });

  it("is nothing for an image that feeds no composite", () => {
    const { container } = render(
      <MemoryRouter>
        <CompositeLinks compositeIds={[]} />
      </MemoryRouter>,
    );
    expect(container).toBeEmptyDOMElement();
  });
});

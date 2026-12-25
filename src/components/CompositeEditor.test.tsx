// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { parseView, type View } from "stretchinator";
import { CompositeEditor } from "./CompositeEditor";
import { defaultCompositeView } from "@/lib/stretch/composite-state";
import { matchingPalette } from "@/lib/stretch/palettes";

// The canvas needs WebGL2 and the curve editor a layout; neither is what
// this tests. The stand-in canvas records the view it was asked to draw.
const { drawn, getStretchData } = vi.hoisted(() => ({
  drawn: { view: null as unknown, planes: [] as string[] },
  getStretchData: vi.fn<(id: string) => Promise<ArrayBuffer>>(),
}));
vi.mock("stretchinator/react", async (original) => {
  const actual = await original<typeof import("stretchinator/react")>();
  return {
    ...actual,
    StretchCanvas: (props: {
      view: unknown;
      planes: Record<string, unknown>;
    }) => {
      drawn.view = props.view;
      drawn.planes = Object.keys(props.planes);
      return <div data-testid="canvas" />;
    },
    CurveEditor: (props: { label: string }) => (
      <div data-testid="curve">{props.label}</div>
    ),
  };
});
vi.mock("@/lib/tauri/commands", () => ({
  imageApi: { getStretchData },
}));

/** A display payload as the daemon writes it: 2x2 planes, 16 bins. */
function payload(
  ids: string[] | null,
  channels = ids?.length ?? 3,
): ArrayBuffer {
  const bins = 16;
  const stat = (median: number) => ({
    median,
    p25: median * 0.9,
    mad: median / 20,
    count: 4,
  });
  const header: Record<string, unknown> = {
    version: 2,
    width: 2,
    height: 2,
    channels,
    fullWidth: 2,
    fullHeight: 2,
    histBins: bins,
    pixelFormat: "f32",
    stats: Array.from({ length: channels }, (_, c) => stat(0.05 * (c + 1))),
    linkedStats: Array.from({ length: channels }, (_, c) =>
      stat(0.05 * (c + 1)),
    ),
    refChannel: 1,
    greenRemoval: 0.5,
    saturation: 1,
  };
  if (ids) header.channelIds = ids;
  let json = JSON.stringify(header);
  while (json.length % 4 !== 0) json += " ";
  const buf = new ArrayBuffer(
    4 + json.length + channels * bins * 4 + channels * 4 * 4,
  );
  const view = new DataView(buf);
  view.setUint32(0, json.length, true);
  new Uint8Array(buf, 4).set(new TextEncoder().encode(json));
  let offset = 4 + json.length;
  for (let i = 0; i < channels * bins; i++, offset += 4)
    view.setUint32(offset, 3, true);
  for (let i = 0; i < channels * 4; i++, offset += 4)
    view.setFloat32(offset, 0.1, true);
  return buf;
}

const onApply = vi.fn<(view: View) => void>();
const onCancel = vi.fn();
const onUnavailable = vi.fn<(reason: string) => void>();

function mount(storedView?: unknown) {
  return render(
    <CompositeEditor
      imageId="comp-1"
      storedView={storedView}
      isApplying={false}
      onApply={onApply}
      onCancel={onCancel}
      onUnavailable={onUnavailable}
    />,
  );
}

const pressed = (name: string) =>
  screen.getByRole("button", { name }).getAttribute("aria-pressed") === "true";
/** A channel's tab, on or off. */
const tab = (id: string) =>
  screen.getByRole("button", { name: new RegExp(`^${id} channel`) });
const drawnView = () => drawn.view as View;
const enabled = () =>
  Object.fromEntries(drawnView().channels.map((ch) => [ch.id, ch.enabled]));

beforeEach(() => {
  // Radix sliders measure themselves
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  drawn.view = null;
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  getStretchData.mockReset();
  onApply.mockReset();
  onCancel.mockReset();
  onUnavailable.mockReset();
});

describe("CompositeEditor", () => {
  it("opens on the default look of the channels the payload names", async () => {
    getStretchData.mockResolvedValue(payload(["S", "H", "O"]));
    mount();
    await screen.findByTestId("canvas");

    expect(getStretchData).toHaveBeenCalledWith("comp-1");
    // The planes are keyed by filter, and each has a tab
    expect(drawn.planes).toEqual(["S", "H", "O"]);
    expect(screen.getByRole("button", { name: "All" })).toBeInTheDocument();
    for (const id of ["S", "H", "O"]) expect(tab(id)).toBeInTheDocument();
    // Both presets that apply are offered; the default one is on
    expect(pressed("SHO")).toBe(true);
    expect(pressed("HOO")).toBe(false);
    expect(screen.queryByText("Custom")).not.toBeInTheDocument();
    expect(matchingPalette(drawnView())).toBe("sho");
    // Every stretch is written out as numbers
    expect(drawnView().linked).toBe(false);
    expect(drawnView().channels.every((ch) => !ch.auto)).toBe(true);
  });

  it("opens on the stored look", async () => {
    getStretchData.mockResolvedValue(payload(["S", "H", "O"]));
    mount(defaultCompositeView(["S", "H", "O"], "hoo"));
    await screen.findByTestId("canvas");
    expect(pressed("HOO")).toBe(true);
    expect(enabled()).toEqual({ S: false, H: true, O: true });
  });

  it("redraws with another palette, and with a channel switched off", async () => {
    getStretchData.mockResolvedValue(payload(["S", "H", "O"]));
    mount();
    await screen.findByTestId("canvas");

    fireEvent.click(screen.getByRole("button", { name: "HOO" }));
    expect(pressed("HOO")).toBe(true);
    expect(enabled()).toEqual({ S: false, H: true, O: true });
    expect(drawnView().channels.find((ch) => ch.id === "H")?.color).toEqual([
      1, 0, 0,
    ]);

    // A channel's own controls appear when its tab is picked
    fireEvent.click(tab("O"));
    fireEvent.click(screen.getByRole("switch", { name: "Show the O channel" }));
    expect(enabled()).toEqual({ S: false, H: true, O: false });
    // …which is no preset any more
    expect(screen.getByText("Custom")).toBeInTheDocument();
    expect(pressed("HOO")).toBe(false);
  });

  it("applies the view it drew, and not a view with nothing in it", async () => {
    getStretchData.mockResolvedValue(payload(["H", "O"]));
    mount();
    await screen.findByTestId("canvas");

    fireEvent.click(screen.getByRole("button", { name: /Apply/ }));
    expect(onApply).toHaveBeenCalledTimes(1);
    const sent = onApply.mock.calls[0][0];
    expect(sent).toEqual(drawnView());
    expect(parseView(sent)).not.toBeNull();
    expect(sent.channels.map((ch) => ch.id)).toEqual(["H", "O"]);

    for (const id of ["H", "O"]) {
      fireEvent.click(tab(id));
      fireEvent.click(
        screen.getByRole("switch", { name: `Show the ${id} channel` }),
      );
    }
    expect(screen.getByText("Every channel is off.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Apply/ })).toBeDisabled();
  });

  it("says so when the payload does not name its planes", async () => {
    getStretchData.mockResolvedValue(payload(null));
    mount();
    await waitFor(() => expect(onUnavailable).toHaveBeenCalledTimes(1));
    expect(onUnavailable.mock.calls[0][0]).toContain("did not name");
    expect(screen.queryByTestId("canvas")).not.toBeInTheDocument();
  });

  it("says so when the payload cannot be fetched", async () => {
    getStretchData.mockRejectedValue(new Error("HTTP 422"));
    mount();
    await waitFor(() =>
      expect(onUnavailable).toHaveBeenCalledWith("Error: HTTP 422"),
    );
  });
});

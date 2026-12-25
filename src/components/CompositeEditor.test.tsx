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
  getStretchData:
    vi.fn<
      (
        id: string,
        maxDim?: number,
        gradient?: boolean,
        prep?: unknown,
      ) => Promise<ArrayBuffer>
    >(),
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

/** A display payload as the daemon writes it: 2x2 planes, 16 bins.
 *  `level` scales the statistics (other planes, other numbers). */
function payload(
  ids: string[] | null,
  channels = ids?.length ?? 3,
  level = 0.05,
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
    stats: Array.from({ length: channels }, (_, c) => stat(level * (c + 1))),
    linkedStats: Array.from({ length: channels }, (_, c) =>
      stat(level * (c + 1)),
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

const onApply = vi.fn<(view: View, prep?: unknown) => void>();
const onCancel = vi.fn();
const onUnavailable = vi.fn<(reason: string) => void>();

function mount(storedView?: unknown, storedPrep?: unknown) {
  return render(
    <CompositeEditor
      imageId="comp-1"
      storedView={storedView}
      storedPrep={storedPrep}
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
const on = (name: string) =>
  screen.getByRole("switch", { name }).getAttribute("aria-checked") === "true";
const apply = () => screen.getByRole("button", { name: /Apply/ });
/** Prep steps as the daemon stores them. */
const gradient = (order: number, sigma = 2.5) => ({
  op: "gradient",
  order,
  sigma,
});
const denoise = (scales: number, threshold: number) => ({
  op: "denoise",
  scales,
  threshold,
  mode: "hard",
});
/** Long enough for the controls to rest and the planes to be asked for. */
const SOON = { timeout: 3000 };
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
    // The preparation was not touched, so it is not sent
    expect(onApply.mock.calls[0][1]).toBeUndefined();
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

  it("shows what each channel is prepared with", async () => {
    getStretchData.mockResolvedValue(payload(["H", "O"]));
    mount(undefined, {
      H: [gradient(1)],
      O: [gradient(2), denoise(4, 3)],
    });
    await screen.findByTestId("canvas");

    // Every channel at once: what they share, and where they differ
    expect(on("Remove the gradient from every channel")).toBe(false);
    expect(on("Denoise every channel")).toBe(false);
    expect(screen.getAllByText("differs by channel")).toHaveLength(2);

    fireEvent.click(tab("H"));
    expect(on("Remove the gradient from the H channel")).toBe(true);
    expect(pressed("Gradient order 1")).toBe(true);
    expect(on("Denoise the H channel")).toBe(false);
    expect(pressed("Medium denoise")).toBe(false);

    fireEvent.click(tab("O"));
    expect(pressed("Gradient order 2")).toBe(true);
    expect(on("Denoise the O channel")).toBe(true);
    expect(pressed("Medium denoise")).toBe(true);
    // Looking is not changing: the planes were fetched once
    expect(getStretchData).toHaveBeenCalledTimes(1);
  });

  it("fetches the planes prepared another way, keeps the stretch, and applies that preparation", async () => {
    getStretchData.mockResolvedValueOnce(payload(["H", "O"]));
    let land: (buf: ArrayBuffer) => void = () => {};
    getStretchData.mockImplementationOnce(
      () => new Promise<ArrayBuffer>((resolve) => (land = resolve)),
    );
    mount(undefined, { H: [gradient(1)], O: [gradient(1)] });
    await screen.findByTestId("canvas");
    const before = structuredClone(drawnView());

    fireEvent.click(tab("H"));
    fireEvent.click(
      screen.getByRole("switch", { name: "Denoise the H channel" }),
    );
    expect(on("Denoise the H channel")).toBe(true);
    // The picture is behind the controls until the planes come
    expect(apply()).toBeDisabled();
    await waitFor(() => expect(getStretchData).toHaveBeenCalledTimes(2), SOON);
    const wanted = {
      H: [gradient(1), denoise(4, 3)],
      O: [gradient(1)],
    };
    expect(getStretchData).toHaveBeenLastCalledWith(
      "comp-1",
      undefined,
      undefined,
      wanted,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Preparing");
    expect(apply()).toBeDisabled();

    // Other planes, with other statistics: the stretch stays as it was set
    land(payload(["H", "O"], 2, 0.01));
    await waitFor(() => expect(apply()).toBeEnabled());
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(drawnView()).toEqual(before);

    fireEvent.click(apply());
    expect(onApply).toHaveBeenCalledTimes(1);
    expect(onApply.mock.calls[0][0]).toEqual(before);
    expect(onApply.mock.calls[0][1]).toEqual(wanted);
    // Nothing more was asked for
    expect(getStretchData).toHaveBeenCalledTimes(2);
  });

  it("sets every channel at once from the first tab", async () => {
    getStretchData.mockResolvedValue(payload(["S", "H", "O"]));
    mount(undefined, { S: [gradient(1)], H: [gradient(1)], O: [gradient(1)] });
    await screen.findByTestId("canvas");

    fireEvent.click(screen.getByRole("button", { name: "Gradient order 2" }));
    fireEvent.click(screen.getByRole("button", { name: "Light denoise" }));
    await waitFor(() => expect(getStretchData).toHaveBeenCalledTimes(2), SOON);
    const each = [gradient(2), denoise(3, 2)];
    expect(getStretchData.mock.calls[1][3]).toEqual({
      S: each,
      H: each,
      O: each,
    });
  });

  it("leaves custom steps as they came unless that channel's controls are used", async () => {
    getStretchData.mockResolvedValue(payload(["H", "O"]));
    const custom = [gradient(1, 4), gradient(2, 4)];
    mount(undefined, { H: [gradient(1)], O: custom });
    await screen.findByTestId("canvas");
    expect(screen.getByText(/O keeps its custom steps/)).toBeInTheDocument();

    fireEvent.click(tab("O"));
    expect(screen.getByText(/Custom steps/)).toBeInTheDocument();
    expect(
      screen.queryByRole("switch", { name: "Denoise the O channel" }),
    ).not.toBeInTheDocument();

    // Hydrogen changes; oxygen goes back untouched
    fireEvent.click(tab("H"));
    fireEvent.click(screen.getByRole("button", { name: "Gradient order 3" }));
    await waitFor(() => expect(getStretchData).toHaveBeenCalledTimes(2), SOON);
    expect(getStretchData.mock.calls[1][3]).toEqual({
      H: [gradient(3)],
      O: custom,
    });
    await waitFor(() => expect(apply()).toBeEnabled());
    fireEvent.click(apply());
    expect(onApply.mock.calls[0][1]).toEqual({ H: [gradient(3)], O: custom });

    // Asked to, the controls take oxygen over, from the default
    fireEvent.click(tab("O"));
    fireEvent.click(
      screen.getByRole("button", { name: "Use the controls instead" }),
    );
    expect(on("Remove the gradient from the O channel")).toBe(true);
    expect(pressed("Gradient order 1")).toBe(true);
    await waitFor(() => expect(getStretchData).toHaveBeenCalledTimes(3), SOON);
    expect(getStretchData.mock.calls[2][3]).toEqual({
      H: [gradient(3)],
      O: [gradient(1)],
    });
  });

  it("goes back to what the picture shows when the planes cannot be prepared", async () => {
    getStretchData.mockResolvedValueOnce(payload(["H", "O"]));
    getStretchData.mockRejectedValueOnce(new Error("HTTP 429"));
    mount(undefined, { H: [gradient(1)], O: [gradient(1)] });
    await screen.findByTestId("canvas");

    fireEvent.click(
      screen.getByRole("switch", { name: "Denoise every channel" }),
    );
    const alert = await screen.findByRole("alert", {}, SOON);
    expect(alert).toHaveTextContent("HTTP 429");
    expect(on("Denoise every channel")).toBe(false);
    expect(onUnavailable).not.toHaveBeenCalled();
    expect(screen.getByTestId("canvas")).toBeInTheDocument();
    // Nothing is retried on its own, and nothing changed to apply
    expect(getStretchData).toHaveBeenCalledTimes(2);
    await waitFor(() => expect(apply()).toBeEnabled());
    fireEvent.click(apply());
    expect(onApply.mock.calls[0][1]).toBeUndefined();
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

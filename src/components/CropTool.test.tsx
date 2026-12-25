// @vitest-environment jsdom
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { CropBar, CropOverlay } from "./CropTool";
import {
  WHOLE,
  minFractions,
  sameRect,
  toFrameRect,
  type CropRect,
  type Selection,
} from "@/lib/crop";

afterEach(cleanup);

const frame = { width: 6224, height: 4168 };
const whole: CropRect = { x: 0, y: 0, w: 6224, h: 4168 };

/** The tool as the image page puts it together: a picture box of
 *  400 x 268 on screen showing `region` of the frame. */
function Tool({
  region = whole,
  hasCrop = false,
  busy = false,
  error = null,
  onApply = () => {},
  onRemove = () => {},
  onCancel = () => {},
}: {
  region?: CropRect;
  hasCrop?: boolean;
  busy?: boolean;
  error?: string | null;
  onApply?: (rect: CropRect) => void;
  onRemove?: () => void;
  onCancel?: () => void;
}) {
  const [selection, setSelection] = useState<Selection>(WHOLE);
  const rect = toFrameRect(selection, region);
  return (
    <div>
      <CropBar
        rect={rect}
        frame={frame}
        hasCrop={hasCrop}
        changed={!sameRect(rect, region)}
        busy={busy}
        error={error}
        onApply={() => onApply(rect)}
        onRemove={onRemove}
        onCancel={onCancel}
      />
      <div style={{ position: "relative", width: 400, height: 268 }}>
        <CropOverlay
          selection={selection}
          onChange={setSelection}
          min={minFractions(region)}
          disabled={busy}
        />
      </div>
    </div>
  );
}

/** jsdom lays nothing out: say where the picture box is on screen. */
function placeOverlay() {
  const overlay = screen.getByTestId("crop-overlay");
  overlay.getBoundingClientRect = () =>
    ({
      left: 100,
      top: 50,
      width: 400,
      height: 268,
      right: 500,
      bottom: 318,
      x: 100,
      y: 50,
    }) as DOMRect;
}

function drag(testId: string, from: [number, number], to: [number, number]) {
  fireEvent.pointerDown(screen.getByTestId(testId), {
    clientX: from[0],
    clientY: from[1],
  });
  fireEvent.pointerMove(window, { clientX: to[0], clientY: to[1] });
  fireEvent.pointerUp(window, { clientX: to[0], clientY: to[1] });
}

const size = () => screen.getByTestId("crop-size").textContent;

describe("the crop tool", () => {
  it("starts on the whole picture with nothing to apply", () => {
    render(<Tool />);
    expect(size()).toBe("6224 × 4168");
    expect(screen.getByRole("button", { name: "Apply crop" })).toBeDisabled();
    expect(
      screen.queryByRole("button", { name: "Remove crop" }),
    ).not.toBeInTheDocument();
  });

  it("dragging an edge trims that side, in frame pixels", () => {
    const onApply = vi.fn();
    render(<Tool onApply={onApply} />);
    placeOverlay();
    // The left edge 40 of 400 screen pixels inwards: a tenth of the frame
    drag("crop-handle-w", [100, 180], [140, 300]);
    expect(size()).toBe("5602 × 4168");
    fireEvent.click(screen.getByRole("button", { name: "Apply crop" }));
    expect(onApply).toHaveBeenCalledWith({ x: 622, y: 0, w: 5602, h: 4168 });
  });

  it("dragging a corner trims two sides, and the inside moves it", () => {
    const onApply = vi.fn();
    render(<Tool onApply={onApply} />);
    placeOverlay();
    // Bottom right corner in by a quarter of the width and half the height
    drag("crop-handle-se", [500, 318], [400, 184]);
    expect(size()).toBe("4668 × 2084");
    // Then the whole selection right and down as far as it goes
    drag("crop-selection", [200, 100], [900, 900]);
    expect(size()).toBe("4668 × 2084");
    fireEvent.click(screen.getByRole("button", { name: "Apply crop" }));
    expect(onApply).toHaveBeenCalledWith({
      x: 1556,
      y: 2084,
      w: 4668,
      h: 2084,
    });
  });

  it("never leaves the picture and never gets smaller than 32 pixels", () => {
    const onApply = vi.fn();
    render(<Tool onApply={onApply} />);
    placeOverlay();
    drag("crop-handle-w", [100, 180], [-500, 180]);
    expect(size()).toBe("6224 × 4168");
    // The left edge dragged far past the right one
    drag("crop-handle-w", [100, 180], [2000, 180]);
    expect(size()).toBe("32 × 4168");
    fireEvent.click(screen.getByRole("button", { name: "Apply crop" }));
    expect(onApply).toHaveBeenCalledWith({
      x: 6224 - 32,
      y: 0,
      w: 32,
      h: 4168,
    });
  });

  it("works within the crop the picture already has", () => {
    const onApply = vi.fn();
    const region = { x: 58, y: 0, w: 6166, h: 4158 };
    render(<Tool region={region} hasCrop onApply={onApply} />);
    placeOverlay();
    expect(size()).toBe("6166 × 4158");
    // The top edge down by half the picture
    drag("crop-handle-n", [300, 50], [300, 184]);
    fireEvent.click(screen.getByRole("button", { name: "Apply crop" }));
    expect(onApply).toHaveBeenCalledWith({ x: 58, y: 2079, w: 6166, h: 2079 });
  });

  it("Enter applies a changed selection and Escape cancels", () => {
    const onApply = vi.fn();
    const onCancel = vi.fn();
    render(<Tool onApply={onApply} onCancel={onCancel} />);
    placeOverlay();
    // Nothing selected yet: Enter has nothing to apply
    fireEvent.keyDown(window, { key: "Enter" });
    expect(onApply).not.toHaveBeenCalled();
    drag("crop-handle-e", [500, 180], [460, 180]);
    fireEvent.keyDown(window, { key: "Enter" });
    expect(onApply).toHaveBeenCalledWith({ x: 0, y: 0, w: 5602, h: 4168 });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("offers to remove a crop the image has", () => {
    const onRemove = vi.fn();
    render(
      <Tool
        region={{ x: 58, y: 0, w: 6166, h: 4158 }}
        hasCrop
        onRemove={onRemove}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Remove crop" }));
    expect(onRemove).toHaveBeenCalledTimes(1);
  });

  it("holds still while the server draws, and shows what went wrong", () => {
    const onApply = vi.fn();
    const onCancel = vi.fn();
    render(
      <Tool
        busy
        hasCrop
        error="The server is busy with another run of yours; try again in a moment"
        onApply={onApply}
        onCancel={onCancel}
      />,
    );
    placeOverlay();
    drag("crop-handle-w", [100, 180], [140, 180]);
    expect(size()).toBe("6224 × 4168");
    for (const name of ["Apply crop", "Cancel", "Remove crop"]) {
      expect(screen.getByRole("button", { name })).toBeDisabled();
    }
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.keyDown(window, { key: "Enter" });
    expect(onCancel).not.toHaveBeenCalled();
    expect(onApply).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "busy with another run",
    );
    expect(
      screen.getByText("Drawing the picture again..."),
    ).toBeInTheDocument();
  });
});

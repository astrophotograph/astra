// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";

// jsdom has no ResizeObserver; the sliders and switches measure themselves
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

const process = vi.fn();
vi.mock("@/lib/tauri/commands", () => {
  class HttpError extends Error {
    status: number;
    constructor(status: number) {
      super(`http ${status}`);
      this.status = status;
    }
  }
  return {
    HttpError,
    listen: vi.fn(async () => () => {}),
    TARGET_TYPES: [
      { value: "auto", label: "Auto-detect" },
      { value: "galaxy", label: "Galaxy" },
    ],
    STRETCH_METHODS: [
      { value: "statistical", label: "Statistical" },
      { value: "arcsinh", label: "Arcsinh" },
    ],
    imageProcessApi: {
      process: (...args: unknown[]) => process(...args),
      classifyTarget: vi.fn(async () => ({
        targetType: "galaxy",
        objectName: "M 33",
        confidence: 0.9,
      })),
      getDefaults: vi.fn(async () => ({})),
    },
  };
});

import { HttpError } from "@/lib/tauri/commands";
import { ProcessForm } from "./ProcessForm";

afterEach(() => {
  cleanup();
  process.mockReset();
});

const last = {
  values: {
    stretchMethod: "arcsinh" as const,
    stretchFactor: 0.2,
    backgroundRemoval: false,
    starReduction: true,
    colorCalibration: true,
    noiseReduction: 0.5,
    contrast: 1.1,
  },
  complete: true,
  processedAt: null,
};

describe("ProcessForm", () => {
  it("shows nothing until it is opened", () => {
    render(<ProcessForm open={false} onClose={() => {}} imageId="m33" />);
    expect(screen.queryByTestId("process-form")).toBeNull();
  });

  it("is laid out in the panel's sections", () => {
    render(<ProcessForm open onClose={() => {}} imageId="m33" />);
    expect(
      screen.getAllByRole("heading", { level: 4 }).map((h) => h.textContent),
    ).toEqual(["Object", "Tone", "Background, colour and stars", "Noise"]);
  });

  it("runs once with the defaults and closes", async () => {
    process.mockResolvedValue({ success: true, processingTime: 2 });
    const close = vi.fn();
    const done = vi.fn();
    render(<ProcessForm open onClose={close} imageId="m33" onProcess={done} />);
    fireEvent.click(screen.getByRole("button", { name: /Process Image/ }));
    await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
    expect(process).toHaveBeenCalledWith(
      {
        id: "m33",
        targetType: undefined,
        stretchMethod: "statistical",
        stretchFactor: 0.15,
        backgroundRemoval: true,
        starReduction: false,
        colorCalibration: true,
        noiseReduction: 0,
        contrast: 1.3,
      },
      false,
    );
    expect(done).toHaveBeenCalledOnce();
  });

  it("opens on the image's last run and sends it back", async () => {
    process.mockResolvedValue({ success: true, processingTime: 2 });
    render(
      <ProcessForm open onClose={() => {}} imageId="m33" lastUsed={last} />,
    );
    expect(screen.getByText(/last processing/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Process Image/ }));
    await vi.waitFor(() => expect(process).toHaveBeenCalled());
    expect(process.mock.calls[0][0]).toMatchObject({
      stretchMethod: "arcsinh",
      stretchFactor: 0.2,
      backgroundRemoval: false,
      starReduction: true,
      noiseReduction: 0.5,
      contrast: 1.1,
    });
  });

  it("asks before replacing a picture attached from outside, then forces", async () => {
    process.mockRejectedValueOnce(
      new (HttpError as unknown as new (s: number) => Error)(409),
    );
    process.mockResolvedValue({ success: true, processingTime: 2 });
    const close = vi.fn();
    render(<ProcessForm open onClose={close} imageId="m33" />);
    fireEvent.click(screen.getByRole("button", { name: /Process Image/ }));
    const replace = await screen.findByRole("button", {
      name: /Replace and Process/,
    });
    expect(close).not.toHaveBeenCalled();
    fireEvent.click(replace);
    await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
    expect(process.mock.calls[1][1]).toBe(true);
  });

  it("closes on Cancel without running", () => {
    const close = vi.fn();
    render(<ProcessForm open onClose={close} imageId="m33" />);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(close).toHaveBeenCalledOnce();
    expect(process).not.toHaveBeenCalled();
  });
});

// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { RefineControl } from "./RefineControl";
import type { Image } from "@/lib/tauri/commands";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

afterEach(cleanup);

const steps = ["send", "calibrate", "sharpen", "stretch", "denoise", "save"];

function image(
  refined: unknown,
  refine_progress?: Image["refine_progress"],
): Image {
  return {
    id: "m42",
    metadata: JSON.stringify({ refined }),
    refinable: true,
    refine_progress,
  } as Image;
}

const control = (shown: Image) =>
  render(
    <RefineControl
      image={shown}
      onPoll={() => {}}
      onPictureChanged={() => {}}
    />,
  );

describe("RefineControl while the pass runs", () => {
  it("names the step in hand on the button", () => {
    control(
      image({ state: "running" }, { step: "sharpen", percent: 40, steps }),
    );
    expect(screen.getByRole("button")).toHaveTextContent(
      "Refining 3/6: sharpening 40%",
    );
  });

  it("lists every step when pressed: done, in hand, to come", () => {
    control(
      image({ state: "running" }, { step: "sharpen", percent: 40, steps }),
    );
    fireEvent.click(screen.getByRole("button"));
    const items = screen.getAllByRole("listitem");
    expect(items.map((li) => li.textContent)).toEqual([
      "Sending the stack",
      "Calibrating colour and background",
      "Sharpening40%",
      "Stretching",
      "Reducing noise",
      "Saving the picture",
    ]);
    expect(items[2]).toHaveAttribute("aria-current", "step");
    expect(items[0]).not.toHaveAttribute("aria-current");
  });

  it("says when the GPU is busy with another picture", () => {
    control(
      image(
        { state: "running" },
        { step: "calibrate", percent: null, waiting: true, steps },
      ),
    );
    const button = screen.getByRole("button");
    expect(button).toHaveTextContent("Refining 2/6: waiting");
    fireEvent.click(button);
    expect(screen.getByText(/GPU is busy with another picture/)).toBeVisible();
  });

  it("still works with a daemon that does not say where the pass is", () => {
    control(image({ state: "running" }));
    expect(screen.getByRole("button")).toHaveTextContent("Refining…");
    cleanup();
    control(image({ state: "queued" }));
    expect(screen.getByRole("button")).toHaveTextContent("Waiting to refine…");
  });
});

// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { RefineControl } from "./RefineControl";
import type { Image } from "@/lib/tauri/commands";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

const refine = vi.fn(async (..._args: unknown[]) => ({}));
vi.mock("@/lib/tauri/commands", () => ({
  imageApi: {
    refine: (...args: unknown[]) => refine(...args),
    setLook: vi.fn(async () => ({})),
  },
}));

afterEach(() => {
  cleanup();
  refine.mockClear();
});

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

describe("RefineControl's choice of gradient removal", () => {
  /** Open the menu the way a keyboard does (Radix opens on key down). */
  const open = (name: RegExp) => {
    const trigger = screen.getByRole("button", { name });
    trigger.focus();
    fireEvent.keyDown(trigger, { key: "Enter" });
  };

  it("refines with the default on the plain button", async () => {
    control(image(undefined));
    fireEvent.click(screen.getByRole("button", { name: "Refine" }));
    await vi.waitFor(() =>
      expect(refine).toHaveBeenCalledWith("m42", undefined),
    );
  });

  it("offers the three removals before the first pass", async () => {
    control(image(undefined));
    open(/Refine with/);
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((i) => i.textContent)).toEqual([
      expect.stringContaining("Gentle gradient removal"),
      expect.stringContaining("Full gradient removal"),
      expect.stringContaining("No gradient removal"),
    ]);
    fireEvent.click(items[2]);
    await vi.waitFor(() => expect(refine).toHaveBeenCalledWith("m42", "off"));
  });

  it("refines again with another one, marking what the picture was made with", async () => {
    control(image({ state: "done", gradient: "plane" }));
    // the look switch is still there
    expect(screen.getByRole("button", { name: "Fast" })).toBeInTheDocument();
    open(/Refine again with/);
    const items = await screen.findAllByRole("menuitem");
    expect(items[0]).toHaveTextContent("current");
    expect(items[1]).not.toHaveTextContent("current");
    fireEvent.click(items[1]);
    await vi.waitFor(() => expect(refine).toHaveBeenCalledWith("m42", "full"));
  });

  it("refines with highlight protection when that is ticked first", async () => {
    control(image({ state: "done", gradient: "plane" }));
    open(/Refine again with/);
    const box = await screen.findByRole("menuitemcheckbox", {
      name: /Protect highlights/,
    });
    expect(box).toHaveAttribute("aria-checked", "false");
    fireEvent.click(box);
    // ticking it chose no pass: the menu is still open, nothing was asked
    expect(refine).not.toHaveBeenCalled();
    expect(
      await screen.findByRole("menuitemcheckbox", {
        name: /Protect highlights/,
      }),
    ).toHaveAttribute("aria-checked", "true");
    fireEvent.click((await screen.findAllByRole("menuitem"))[2]);
    await vi.waitFor(() =>
      expect(refine).toHaveBeenCalledWith("m42", "off", true),
    );
  });

  it("starts the switch as the refined picture was made", async () => {
    control(image({ state: "done", gradient: "off", shoulder: 0.85 }));
    open(/Refine again with/);
    expect(
      await screen.findByRole("menuitemcheckbox", {
        name: /Protect highlights/,
      }),
    ).toHaveAttribute("aria-checked", "true");
    fireEvent.click((await screen.findAllByRole("menuitem"))[0]);
    await vi.waitFor(() =>
      expect(refine).toHaveBeenCalledWith("m42", "plane", true),
    );
  });
});

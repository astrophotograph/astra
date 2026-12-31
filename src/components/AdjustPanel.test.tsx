// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AdjustPanel, AdjustRow } from "./AdjustPanel";

afterEach(cleanup);

describe("AdjustPanel", () => {
  it("lists each tool with what it is for and its own control", () => {
    const crop = vi.fn();
    render(
      <AdjustPanel onClose={() => {}}>
        <AdjustRow title="Crop" hint="Keep only part of the frame.">
          <button onClick={crop}>Crop</button>
        </AdjustRow>
        <AdjustRow title="Tone and colour" hint="Brightness and colour.">
          <button>Stretch</button>
        </AdjustRow>
      </AdjustPanel>,
    );
    expect(screen.getByRole("region", { name: "Crop" })).toHaveTextContent(
      "Keep only part of the frame.",
    );
    expect(
      screen.getAllByRole("heading", { level: 3 }).map((h) => h.textContent),
    ).toEqual(["Crop", "Tone and colour"]);
    fireEvent.click(screen.getByRole("button", { name: "Crop" }));
    expect(crop).toHaveBeenCalledOnce();
  });

  it("closes from its own button", () => {
    const close = vi.fn();
    render(
      <AdjustPanel onClose={close}>
        <AdjustRow title="Crop" hint="x">
          <span />
        </AdjustRow>
      </AdjustPanel>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Close Adjust" }));
    expect(close).toHaveBeenCalledOnce();
  });

  it("stays mounted when the page hides it", () => {
    render(
      <AdjustPanel className="hidden" onClose={() => {}}>
        <AdjustRow title="Picture" hint="x">
          <button>Refine</button>
        </AdjustRow>
      </AdjustPanel>,
    );
    expect(screen.getByTestId("adjust-panel")).toHaveClass("hidden");
    // still in the tree: a row's polling and its effects go on
    expect(screen.getByText("Refine")).toBeInTheDocument();
  });
});

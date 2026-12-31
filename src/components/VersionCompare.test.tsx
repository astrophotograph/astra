// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { VersionCompare } from "./VersionCompare";
import { parseVersion, type Version } from "@/lib/versions";

globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const version = (seq: number, over: Record<string, unknown> = {}): Version =>
  parseVersion({
    id: `v-${seq}`,
    seq,
    kind: "processed",
    name: null,
    description: null,
    recipe: null,
    crop: null,
    parent_id: null,
    width: 0,
    height: 0,
    created_at: "2026-12-31T18:00:00+00:00",
    is_default: false,
    stale: false,
    preview_url: `/p/${seq}`,
    thumbnail_url: `/t/${seq}`,
    full_url: null,
    ...over,
  })!;

const all = [
  version(3, { name: "Punchy" }),
  version(2, { is_default: true }),
  version(1),
];

function mount(over: Partial<Parameters<typeof VersionCompare>[0]> = {}) {
  const on = { onChange: vi.fn(), onMakeDefault: vi.fn(), onClose: vi.fn() };
  render(
    <VersionCompare
      versions={all}
      a={all[0]}
      b={all[1]}
      frame={{ width: 1000, height: 800 }}
      {...on}
      {...over}
    />,
  );
  return on;
}

const shown = () =>
  Array.from(document.querySelectorAll<HTMLImageElement>("img[data-side]"))
    .filter((img) => img.style.opacity !== "0")
    .map((img) => img.dataset.side);

afterEach(cleanup);

describe("VersionCompare", () => {
  it("opens on A, shows B while Space is held, and A again when it is let go", () => {
    mount();
    expect(
      screen.getByRole("dialog", { name: "Compare versions" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("label-a")).toHaveTextContent("A: v3 Punchy");
    expect(shown()).toEqual(["a"]);
    // Both pictures are in the page from the start, so a flip is instant
    expect(document.querySelectorAll("img[data-side]")).toHaveLength(2);

    fireEvent.keyDown(window, { key: " " });
    expect(screen.getByTestId("label-b")).toHaveTextContent("B: v2");
    expect(shown()).toEqual(["b"]);
    fireEvent.keyUp(window, { key: " " });
    expect(shown()).toEqual(["a"]);
  });

  it("shows the other one dimmed where only it covers the frame", () => {
    mount({
      b: version(2, {
        is_default: true,
        crop: { x: 100, y: 100, w: 400, h: 300 },
      }),
    });
    const [a, b] = Array.from(
      document.querySelectorAll<HTMLImageElement>("img[data-side]"),
    );
    expect(a.style.opacity).toBe("1");
    expect(b.style.opacity).toBe("0.25");
    // Placed where its crop sits in the frame
    expect(b.style.left).toBe("10%");
    expect(b.style.top).toBe("12.5%");
    expect(b.style.width).toBe("40%");
  });

  it("has both on screen in Split and Side by side", () => {
    mount();
    fireEvent.click(screen.getByRole("button", { name: "Split" }));
    expect(screen.getByTestId("label-a")).toBeInTheDocument();
    expect(screen.getByTestId("label-b")).toBeInTheDocument();
    expect(
      screen.getByRole("slider", { name: "Divider between A and B" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Side by side" }));
    expect(shown()).toEqual(["a", "b"]);
    expect(screen.queryByRole("slider")).toBeNull();
  });

  it("closes on Escape and on Close", () => {
    const on = mount();
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Close compare" }));
    expect(on.onClose).toHaveBeenCalledTimes(2);
  });

  it("makes A the default, and does not offer the one that is", () => {
    const on = mount();
    expect(
      screen.getByRole("button", { name: "Make B default" }),
    ).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Make A default" }));
    expect(on.onMakeDefault).toHaveBeenCalledWith(all[0]);
  });

  it("puts another version on a side, and swaps when it is the other side's", () => {
    const on = mount();
    fireEvent.change(screen.getByLabelText("Version B"), {
      target: { value: "v-1" },
    });
    expect(on.onChange).toHaveBeenLastCalledWith(all[0], all[2]);
    fireEvent.change(screen.getByLabelText("Version A"), {
      target: { value: "v-2" },
    });
    expect(on.onChange).toHaveBeenLastCalledWith(all[1], all[0]);
  });
});

// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "@testing-library/jest-dom/vitest";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactElement } from "react";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

const api = {
  versions: vi.fn(),
  setDefaultVersion: vi.fn(async () => ({})),
  renameVersion: vi.fn(async () => ({})),
  deleteVersion: vi.fn(async () => undefined),
};
vi.mock("@/lib/tauri/commands", () => ({
  imageApi: {
    versions: (...args: unknown[]) => api.versions(...args),
    setDefaultVersion: (...args: unknown[]) =>
      api.setDefaultVersion(...(args as [])),
    renameVersion: (...args: unknown[]) => api.renameVersion(...(args as [])),
    deleteVersion: (...args: unknown[]) => api.deleteVersion(...(args as [])),
  },
}));

import { VersionsList } from "./VersionsList";
import type { Image } from "@/lib/tauri/commands";

const base = "/api/images/img-1/versions";
const version = (seq: number, over: Record<string, unknown> = {}) => ({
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
  preview_url: `${base}/v-${seq}/preview`,
  thumbnail_url: `${base}/v-${seq}/thumbnail`,
  full_url: null,
  ...over,
});

/** A fast upload, a refined pass (the default) and a processed run. */
const three = () => ({
  default_version_id: "v-2",
  pinned: false,
  versions: [
    version(3, { name: "Punchy" }),
    version(2, {
      kind: "refined",
      recipe: { gradient: "plane" },
      is_default: true,
    }),
    version(1, { kind: "fast" }),
  ],
});

const image = (over: Partial<Image> = {}) =>
  ({
    id: "img-1",
    versioned: true,
    default_version_id: "v-2",
    updated_at: "2026-12-31T18:00:00",
    metadata: "{}",
    ...over,
  }) as Image;

function mount(ui: ReactElement) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>{ui}</QueryClientProvider>,
  );
}

const handlers = () => ({
  onView: vi.fn(),
  onCompare: vi.fn(),
  onPictureChanged: vi.fn(),
});

beforeEach(() => {
  api.versions.mockResolvedValue(three());
});
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("VersionsList", () => {
  it("lists the versions newest first, with the default marked", async () => {
    mount(<VersionsList image={image()} viewingId={null} {...handlers()} />);
    const list = await screen.findByRole("list", {
      name: "Versions of the picture",
    });
    const lines = within(list).getAllByRole("listitem");
    expect(
      lines.map((li) => li.querySelector("button")?.getAttribute("aria-label")),
    ).toEqual(["v3, Processed", "v2, Refined, the default", "v1, Fast"]);
    expect(lines[0]).toHaveTextContent("Punchy");
    expect(lines[1]).toHaveTextContent("Gentle gradient removal");
    expect(lines[2]).toHaveTextContent("The look from the upload");
    expect(api.versions).toHaveBeenCalledWith("img-1");
    // The default's line is the open one, and it cannot be deleted
    expect(
      within(lines[1]).queryByRole("button", { name: "Delete" }),
    ).toBeNull();
    expect(
      within(lines[1]).queryByRole("button", { name: "Make default" }),
    ).toBeNull();
    expect(
      within(lines[1]).getByRole("button", { name: "Rename" }),
    ).toBeInTheDocument();
  });

  it("shows a version when its line is pressed, and the default again from the default's", async () => {
    const on = handlers();
    mount(<VersionsList image={image()} viewingId={null} {...on} />);
    fireEvent.click(
      await screen.findByRole("button", { name: "v3, Processed" }),
    );
    expect(on.onView).toHaveBeenCalledWith(
      expect.objectContaining({ id: "v-3" }),
    );
    fireEvent.click(
      screen.getByRole("button", { name: "v2, Refined, the default" }),
    );
    expect(on.onView).toHaveBeenLastCalledWith(null);
  });

  it("makes the viewed version the default", async () => {
    const on = handlers();
    mount(<VersionsList image={image()} viewingId="v-3" {...on} />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Make default" }),
    );
    await waitFor(() =>
      expect(api.setDefaultVersion).toHaveBeenCalledWith("img-1", "v-3"),
    );
    await waitFor(() => expect(on.onPictureChanged).toHaveBeenCalled());
    expect(on.onView).toHaveBeenCalledWith(null);
  });

  it("compares a version with the default, and the default with the newest other", async () => {
    const on = handlers();
    const { rerender } = mount(
      <VersionsList image={image()} viewingId="v-1" {...on} />,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    expect(on.onCompare).toHaveBeenCalledWith(
      expect.objectContaining({ id: "v-1" }),
      expect.objectContaining({ id: "v-2" }),
    );
    const client = new QueryClient();
    rerender(
      <QueryClientProvider client={client}>
        <VersionsList image={image()} viewingId={null} {...on} />
      </QueryClientProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Compare" }));
    expect(on.onCompare).toHaveBeenLastCalledWith(
      expect.objectContaining({ id: "v-2" }),
      expect.objectContaining({ id: "v-3" }),
    );
  });

  it("offers Tweak on a version made here by a recipe", async () => {
    const recipe = {
      version: 1,
      name: "Live stretch",
      autocrop: true,
      linkedNormalization: false,
      steps: [
        {
          op: "stretch",
          algorithm: {
            method: "mtf",
            bgPercent: 0.2,
            sigma: 2.5,
            linked: true,
          },
          shadowRule: "quietest",
        },
      ],
    };
    api.versions.mockResolvedValue({
      ...three(),
      versions: [
        version(3, { recipe }),
        version(2, { kind: "refined", is_default: true }),
      ],
    });
    const onTweak = vi.fn();
    const { rerender } = mount(
      <VersionsList
        image={image()}
        viewingId="v-3"
        {...handlers()}
        onTweak={onTweak}
      />,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Tweak" }));
    expect(onTweak).toHaveBeenCalledWith(
      expect.objectContaining({ id: "v-3" }),
    );
    // Not on the refined one: it has no recipe an editor here opens
    rerender(
      <QueryClientProvider client={new QueryClient()}>
        <VersionsList
          image={image()}
          viewingId={null}
          {...handlers()}
          onTweak={onTweak}
        />
      </QueryClientProvider>,
    );
    await screen.findByRole("button", { name: "Rename" });
    expect(screen.queryByRole("button", { name: "Tweak" })).toBeNull();
  });

  it("names a version", async () => {
    mount(<VersionsList image={image()} viewingId="v-1" {...handlers()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Rename" }));
    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Soft" },
    });
    fireEvent.change(screen.getByLabelText("Description"), {
      target: { value: "for the print" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(api.renameVersion).toHaveBeenCalledWith("img-1", "v-1", {
        name: "Soft",
        description: "for the print",
      }),
    );
  });

  it("deletes a version once the owner confirms", async () => {
    const confirm = vi
      .spyOn(window, "confirm")
      .mockReturnValueOnce(false)
      .mockReturnValue(true);
    const on = handlers();
    mount(<VersionsList image={image()} viewingId="v-3" {...on} />);
    fireEvent.click(await screen.findByRole("button", { name: "Delete" }));
    expect(api.deleteVersion).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() =>
      expect(api.deleteVersion).toHaveBeenCalledWith("img-1", "v-3"),
    );
    expect(on.onView).toHaveBeenCalledWith(null);
    confirm.mockRestore();
  });

  it("is not there for an image versions are not kept of", () => {
    const { container } = mount(
      <VersionsList
        image={image({ versioned: false })}
        viewingId={null}
        {...handlers()}
      />,
    );
    expect(container).toBeEmptyDOMElement();
    expect(api.versions).not.toHaveBeenCalled();
  });

  it("says so when the list cannot be read", async () => {
    api.versions.mockResolvedValue({ nonsense: true });
    mount(<VersionsList image={image()} viewingId={null} {...handlers()} />);
    expect(await screen.findByText(/could not be loaded/)).toBeInTheDocument();
  });
});

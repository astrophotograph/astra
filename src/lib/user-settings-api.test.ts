import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { loadWithImport, SettingsHttpError } from "./user-settings-api";

type Item = { id: string; name: string };

/** In-memory stand-in for the daemon's /api/{kind} routes. */
function fakeServer(initial: Item[]) {
  const items = new Map(initial.map((i) => [i.id, i]));
  const calls: string[] = [];
  const fetchMock = vi.fn(async (path: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    calls.push(`${method} ${path}`);
    if (method === "GET") {
      return new Response(JSON.stringify([...items.values()]), { status: 200 });
    }
    if (method === "PUT") {
      const id = decodeURIComponent(path.split("/").pop()!);
      items.set(id, {
        id,
        ...(JSON.parse(init.body as string) as Omit<Item, "id">),
      });
      return new Response("{}", { status: 200 });
    }
    return new Response("{}", { status: 405 });
  });
  return { items, calls, fetchMock };
}

function memoryStorage(): Storage {
  const data = new Map<string, string>();
  return {
    get length() {
      return data.size;
    },
    clear: () => data.clear(),
    getItem: (k) => data.get(k) ?? null,
    key: (i) => [...data.keys()][i] ?? null,
    removeItem: (k) => void data.delete(k),
    setItem: (k, v) => void data.set(k, String(v)),
  };
}

describe("loadWithImport", () => {
  beforeEach(() => {
    vi.stubGlobal("localStorage", memoryStorage());
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("uploads local items the server lacks, once per browser", async () => {
    const server = fakeServer([{ id: "a", name: "Server A" }]);
    vi.stubGlobal("fetch", server.fetchMock);
    const local: Item[] = [
      { id: "a", name: "Local A (stale)" },
      { id: "b", name: "Local B" },
      { id: "c", name: "  " },
    ];

    const result = await loadWithImport<Item>("equipment", () => local);

    expect(server.calls).toContain("PUT /api/equipment/b");
    expect(server.calls).not.toContain("PUT /api/equipment/a");
    expect(server.calls).not.toContain("PUT /api/equipment/c");
    expect(result.map((i) => i.name)).toEqual(["Server A", "Local B"]);

    server.calls.length = 0;
    await loadWithImport<Item>("equipment", () => [{ id: "d", name: "Later" }]);
    expect(server.calls).toEqual(["GET /api/equipment"]);
  });

  it("does not set the import flag when the server refuses", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () => new Response('{"error":"unauthorized"}', { status: 401 }),
      ),
    );
    await expect(
      loadWithImport<Item>("locations", () => []),
    ).rejects.toBeInstanceOf(SettingsHttpError);
    expect(
      localStorage.getItem("astra_imported_locations_to_server"),
    ).toBeNull();
  });
});

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { QueryClient } from "@tanstack/react-query";
import { watchLibrary, WIDGET_REFRESH_DELAY_MS } from "./refresh";

describe("watchLibrary", () => {
  let client: QueryClient;
  beforeEach(() => {
    vi.useFakeTimers();
    client = new QueryClient();
    client.setQueryData(["images", "list"], []);
    client.setQueryData(["collections", "list"], []);
    client.setQueryData(["todos", "list"], []);
  });
  afterEach(() => {
    client.clear();
    vi.useRealTimers();
  });

  it("says so once after invalidations close together", async () => {
    const changed = vi.fn();
    watchLibrary(client, changed);
    await client.invalidateQueries({ queryKey: ["images", "list"] });
    await client.invalidateQueries({ queryKey: ["collections", "list"] });
    expect(changed).not.toHaveBeenCalled();
    vi.advanceTimersByTime(WIDGET_REFRESH_DELAY_MS);
    expect(changed).toHaveBeenCalledTimes(1);
  });

  it("is not set off by a fetch, which is what a widget's own tool call does", async () => {
    const changed = vi.fn();
    watchLibrary(client, changed);
    await client.fetchQuery({ queryKey: ["images", "list"], queryFn: async () => [1], staleTime: 0 });
    vi.advanceTimersByTime(WIDGET_REFRESH_DELAY_MS * 2);
    expect(changed).not.toHaveBeenCalled();
  });

  it("ignores what a widget cannot show", async () => {
    const changed = vi.fn();
    watchLibrary(client, changed);
    await client.invalidateQueries({ queryKey: ["todos", "list"] });
    vi.advanceTimersByTime(WIDGET_REFRESH_DELAY_MS * 2);
    expect(changed).not.toHaveBeenCalled();
  });

  it("stops when told to, a pending call included", async () => {
    const changed = vi.fn();
    const stop = watchLibrary(client, changed);
    await client.invalidateQueries({ queryKey: ["images", "list"] });
    stop();
    await client.invalidateQueries({ queryKey: ["images", "list"] });
    vi.advanceTimersByTime(WIDGET_REFRESH_DELAY_MS * 2);
    expect(changed).not.toHaveBeenCalled();
  });
});

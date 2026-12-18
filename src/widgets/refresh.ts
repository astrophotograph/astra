/**
 * When a widget should ask for its data again.
 *
 * The app keeps the library in the query cache and marks it stale whenever
 * something changes it (every mutation invalidates its list). A widget's
 * tools read through the same cache, so "the images or collections were
 * invalidated" is exactly "what a widget shows may be out of date".
 * Changes close together are gathered into one call.
 *
 * Only an invalidation counts, not a fetch finishing: a widget's own tool
 * call fetches, and must not set off another.
 */
import type { QueryClient } from "@tanstack/react-query";

export const LIBRARY_QUERY_ROOTS: readonly unknown[] = ["images", "collections"];
export const WIDGET_REFRESH_DELAY_MS = 800;

/** Call `changed` after the library changed; returns how to stop. */
export function watchLibrary(
  queryClient: QueryClient,
  changed: () => void,
  delayMs: number = WIDGET_REFRESH_DELAY_MS
): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const unsubscribe = queryClient.getQueryCache().subscribe((event) => {
    if (event.type !== "updated" || event.action.type !== "invalidate") return;
    if (!LIBRARY_QUERY_ROOTS.includes(event.query.queryKey[0])) return;
    clearTimeout(timer);
    timer = setTimeout(changed, delayMs);
  });
  return () => {
    unsubscribe();
    clearTimeout(timer);
  };
}

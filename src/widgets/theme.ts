/**
 * Astra's colours under the names MCP Apps views know, for the frame's
 * `theme` (`src/vendor/mcp-apps/McpAppFrame.tsx`).
 *
 * A view's frame cannot read the page's custom properties, so the host
 * reads them and sends the values. The app's tokens are the shadcn set in
 * `src/index.css` (`--background`, `--card`, ...); a view is told of them
 * under the standard names, plus the five chart colours.
 */
import {
  hostStyleVariables,
  type VariableSources,
} from "@/vendor/mcp-apps/theme";
import type { AppFrameTheme } from "@/vendor/mcp-apps/McpAppFrame";

export const ASTRA_VARIABLE_SOURCES: VariableSources = [
  ["--color-background-primary", ["--background"]],
  ["--color-background-secondary", ["--card"]],
  ["--color-background-tertiary", ["--popover"]],
  ["--color-text-primary", ["--foreground"]],
  ["--color-text-secondary", ["--muted-foreground"]],
  ["--color-text-tertiary", ["--muted-foreground"]],
  ["--color-text-danger", ["--destructive"]],
  ["--color-border-primary", ["--border"]],
  ["--color-border-secondary", ["--border"]],
  ["--color-ring-primary", ["--ring"]],
  ["--color-chart-1", ["--chart-1"]],
  ["--color-chart-2", ["--chart-2"]],
  ["--color-chart-3", ["--chart-3"]],
  ["--color-chart-4", ["--chart-4"]],
  ["--color-chart-5", ["--chart-5"]],
];

export const ASTRA_FRAME_THEME: AppFrameTheme = {
  // The app runs dark-only (`html.dark`), whatever the system prefers.
  theme: () => "dark",
  variables: () => {
    if (typeof document === "undefined" || typeof getComputedStyle === "undefined") return {};
    const style = getComputedStyle(document.documentElement);
    return hostStyleVariables((name) => style.getPropertyValue(name), ASTRA_VARIABLE_SOURCES);
  },
};

export const ASTRA_HOST_INFO = { name: "astra", version: "1", title: "Astra" } as const;

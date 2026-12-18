/**
 * The app's colours under the names MCP Apps views know (the standard CSS
 * variables of SEP-1865), for `hostContext.styles.variables`.
 *
 * A view's iframe has an opaque origin, so it cannot read the page's custom
 * properties; the host reads them and sends the values. Only colour-shaped
 * values are sent (the same rule the animation block uses), never arbitrary
 * CSS.
 */

/** Standard variable → where its value is read from, first match wins. */
export type VariableSources = ReadonlyArray<readonly [string, readonly string[]]>;

const VARIABLE_SOURCES: VariableSources = [
  ["--color-background-primary", ["--color-bg-primary", "--guest-bg"]],
  ["--color-background-secondary", ["--color-bg-secondary", "--guest-surface"]],
  ["--color-background-tertiary", ["--color-bg-tertiary", "--guest-surface"]],
  ["--color-text-primary", ["--color-text-primary", "--guest-text"]],
  ["--color-text-secondary", ["--color-text-secondary", "--guest-text-muted"]],
  ["--color-text-tertiary", ["--color-text-muted", "--guest-text-muted"]],
  ["--color-text-danger", ["--color-error"]],
  ["--color-text-success", ["--color-success"]],
  ["--color-text-warning", ["--color-warning"]],
  ["--color-text-info", ["--color-info"]],
  ["--color-border-primary", ["--color-border", "--guest-border"]],
  ["--color-border-secondary", ["--color-border-muted", "--color-border"]],
  ["--color-ring-primary", ["--color-accent", "--guest-accent"]],
];

const COLOR_VALUE_RE =
  /^(#[0-9A-Fa-f]{3,8}|[A-Za-z]+|(rgb|rgba|hsl|hsla|oklch|oklab|lch|lab)\([0-9,.% /-]+\))$/;

/**
 * The standard variables the page has values for. `read` gives a custom
 * property's value on the page ("" when it has none). `sources` says which
 * of the app's properties each one is read from; left out, Nous's.
 */
export function hostStyleVariables(
  read: (name: string) => string,
  sources: VariableSources = VARIABLE_SOURCES
): Record<string, string> {
  const variables: Record<string, string> = {};
  for (const [name, from] of sources) {
    for (const source of from) {
      const value = read(source).trim();
      if (COLOR_VALUE_RE.test(value)) {
        variables[name] = value;
        break;
      }
    }
  }
  return variables;
}

/** The page's theme: `data-theme` on the root, else what the system prefers. */
export function pageTheme(): "light" | "dark" {
  const set =
    typeof document !== "undefined"
      ? document.documentElement.getAttribute("data-theme")
      : null;
  if (set === "dark" || set === "light") return set;
  return typeof matchMedia !== "undefined" &&
    matchMedia("(prefers-color-scheme: dark)").matches
    ? "dark"
    : "light";
}

/** The page's values for the standard variables, read off the root element. */
export function pageStyleVariables(): Record<string, string> {
  if (
    typeof document === "undefined" ||
    typeof getComputedStyle === "undefined"
  ) {
    return {};
  }
  const style = getComputedStyle(document.documentElement);
  return hostStyleVariables((name) => style.getPropertyValue(name));
}

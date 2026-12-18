/**
 * A widget's HTML as the document that is drawn.
 *
 * A widget is written either as a whole MCP Apps view (a document that
 * holds the conversation with its host itself, and so runs in any MCP Apps
 * host) or, more often, as a fragment: its own style, markup and script.
 * A fragment is put into Astra's shell (`shell.html`), which holds the
 * conversation once and gives the script `astra`.
 *
 * After Nous's `assembleWidgetView` (src/plugin-sdk/widget-tools.ts).
 */
import shell from "./shell.html?raw";

export const WIDGET_FRAGMENT_SLOT = "<!--astra:fragment-->";

/** The most HTML a widget may be, in characters. */
export const WIDGET_HTML_MAX = 256 * 1024;

export function isWidgetFragment(html: string): boolean {
  if (!html.trim()) return false;
  if (/^\s*<(!doctype|html)[\s>]/i.test(html)) return false;
  return !html.includes("ui/initialize");
}

/**
 * The document to draw, and the line of it the widget's own HTML starts on
 * (1 for a whole view), so an error's line can be given as a line of what
 * the author wrote.
 */
export function assembleWidgetView(html: string): { document: string; firstLine: number } {
  const at = shell.indexOf(WIDGET_FRAGMENT_SLOT);
  if (at < 0 || !isWidgetFragment(html)) return { document: html, firstLine: 1 };
  const before = shell.slice(0, at);
  return {
    document: before + html + shell.slice(at + WIDGET_FRAGMENT_SLOT.length),
    firstLine: before.split("\n").length,
  };
}

/**
 * Where widgets are kept.
 *
 * A widget is data: a title, the tool call whose result it shows, and its
 * HTML. The stored document says only what differs from the built-ins: the
 * user's own widgets, built-ins they changed (same id, stored over the
 * original) and built-ins they removed. So a built-in added to the app
 * later shows up for everyone, and "Reset" is deleting the stored copy.
 *
 * Kept in this browser's localStorage, like the rest of the desktop app's
 * settings. That is the experiment's shortcut: on the hosted app a widget
 * should follow its user, which means the daemon.
 */
import { create } from "zustand";
import { z } from "zod";
import { BUILTIN_WIDGETS } from "./builtin";
import { WIDGET_HTML_MAX } from "./assemble";
import { WIDGET_TOOLS, type WidgetToolName } from "./tools";

export const WidgetDefinitionSchema = z.object({
  id: z.string().min(1).max(64),
  title: z.string().trim().min(1).max(120),
  tool: z.enum(Object.keys(WIDGET_TOOLS) as [WidgetToolName, ...WidgetToolName[]]),
  args: z.record(z.string(), z.unknown()),
  html: z.string().max(WIDGET_HTML_MAX),
});

export type WidgetDefinition = z.infer<typeof WidgetDefinitionSchema>;

const WidgetDocumentSchema = z.object({
  version: z.literal(1),
  widgets: z.array(WidgetDefinitionSchema).max(100),
  removed: z.array(z.string()).max(100),
});

export type WidgetDocument = z.infer<typeof WidgetDocumentSchema>;

export const EMPTY_WIDGET_DOCUMENT: WidgetDocument = { version: 1, widgets: [], removed: [] };

export const WIDGET_STORAGE_KEY = "astra_widgets";

export interface ResolvedWidget extends WidgetDefinition {
  /** "builtin": as shipped. "changed": a built-in the user edited. "own": theirs. */
  origin: "builtin" | "changed" | "own";
}

/** The widgets to show: built-ins first, in their order, then the user's own. */
export function resolveWidgets(
  document: WidgetDocument,
  builtins: readonly WidgetDefinition[] = BUILTIN_WIDGETS
): ResolvedWidget[] {
  const stored = new Map(document.widgets.map((widget) => [widget.id, widget]));
  const builtinIds = new Set(builtins.map((widget) => widget.id));
  const resolved: ResolvedWidget[] = [];
  for (const builtin of builtins) {
    if (document.removed.includes(builtin.id)) continue;
    const changed = stored.get(builtin.id);
    resolved.push(changed ? { ...changed, origin: "changed" } : { ...builtin, origin: "builtin" });
  }
  for (const widget of document.widgets) {
    if (!builtinIds.has(widget.id)) resolved.push({ ...widget, origin: "own" });
  }
  return resolved;
}

/** The document with `widget` saved: replaced where it is, else added last. */
export function saveWidget(document: WidgetDocument, widget: WidgetDefinition): WidgetDocument {
  const at = document.widgets.findIndex((other) => other.id === widget.id);
  const widgets =
    at < 0
      ? [...document.widgets, widget]
      : document.widgets.map((other, index) => (index === at ? widget : other));
  return { ...document, widgets, removed: document.removed.filter((id) => id !== widget.id) };
}

/**
 * The document without the widget `id`. A user's own widget is gone; a
 * built-in loses its stored copy and is listed as removed.
 */
export function removeWidget(
  document: WidgetDocument,
  id: string,
  builtins: readonly WidgetDefinition[] = BUILTIN_WIDGETS
): WidgetDocument {
  const isBuiltin = builtins.some((widget) => widget.id === id);
  return {
    ...document,
    widgets: document.widgets.filter((widget) => widget.id !== id),
    removed: isBuiltin && !document.removed.includes(id) ? [...document.removed, id] : document.removed,
  };
}

/** A built-in back as shipped: its stored copy dropped, and shown again. */
export function resetWidget(document: WidgetDocument, id: string): WidgetDocument {
  return {
    ...document,
    widgets: document.widgets.filter((widget) => widget.id !== id),
    removed: document.removed.filter((other) => other !== id),
  };
}

/** What is stored, or an empty document when nothing readable is. */
export function readWidgetDocument(text: string | null): WidgetDocument {
  if (!text) return EMPTY_WIDGET_DOCUMENT;
  try {
    const parsed = WidgetDocumentSchema.safeParse(JSON.parse(text));
    return parsed.success ? parsed.data : EMPTY_WIDGET_DOCUMENT;
  } catch {
    return EMPTY_WIDGET_DOCUMENT;
  }
}

function load(): WidgetDocument {
  try {
    return readWidgetDocument(localStorage.getItem(WIDGET_STORAGE_KEY));
  } catch {
    return EMPTY_WIDGET_DOCUMENT;
  }
}

interface WidgetStore {
  document: WidgetDocument;
  change: (next: (document: WidgetDocument) => WidgetDocument) => void;
}

export const useWidgetStore = create<WidgetStore>((set, get) => ({
  document: load(),
  change: (next) => {
    const document = next(get().document);
    try {
      localStorage.setItem(WIDGET_STORAGE_KEY, JSON.stringify(document));
    } catch {
      // Storage is full or unavailable: the change lasts until the app closes.
    }
    set({ document });
  },
}));

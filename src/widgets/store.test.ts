import { describe, expect, it } from "vitest";
import {
  EMPTY_WIDGET_DOCUMENT,
  readWidgetDocument,
  removeWidget,
  resetWidget,
  resolveWidgets,
  saveWidget,
  type WidgetDefinition,
} from "./store";
import { BUILTIN_WIDGETS, STARTER_WIDGET } from "./builtin";

const BUILTINS: WidgetDefinition[] = [
  { id: "builtin.one", title: "One", tool: "library_stats", args: {}, html: "<p>1</p>" },
  { id: "builtin.two", title: "Two", tool: "list_targets", args: {}, html: "<p>2</p>" },
];
const own: WidgetDefinition = { id: "w.mine", title: "Mine", tool: "list_images", args: { limit: 3 }, html: "<p>m</p>" };
const ids = (document = EMPTY_WIDGET_DOCUMENT) =>
  resolveWidgets(document, BUILTINS).map((widget) => `${widget.id}:${widget.origin}`);

describe("resolving the stored document against the built-ins", () => {
  it("an empty document is the built-ins as shipped", () => {
    expect(ids()).toEqual(["builtin.one:builtin", "builtin.two:builtin"]);
  });

  it("a user's widget comes after the built-ins", () => {
    expect(ids(saveWidget(EMPTY_WIDGET_DOCUMENT, own))).toEqual([
      "builtin.one:builtin",
      "builtin.two:builtin",
      "w.mine:own",
    ]);
  });

  it("an edited built-in is stored over the original and keeps its place", () => {
    const edited = saveWidget(EMPTY_WIDGET_DOCUMENT, { ...BUILTINS[0], title: "Uno" });
    const resolved = resolveWidgets(edited, BUILTINS);
    expect(resolved.map((widget) => `${widget.title}:${widget.origin}`)).toEqual(["Uno:changed", "Two:builtin"]);
    expect(ids(resetWidget(edited, "builtin.one"))).toEqual(["builtin.one:builtin", "builtin.two:builtin"]);
  });

  it("a removed built-in stays away until it is put back", () => {
    const removed = removeWidget(EMPTY_WIDGET_DOCUMENT, "builtin.one", BUILTINS);
    expect(ids(removed)).toEqual(["builtin.two:builtin"]);
    expect(ids(removeWidget(removed, "builtin.one", BUILTINS))).toEqual(["builtin.two:builtin"]);
    expect(ids(resetWidget(removed, "builtin.one"))).toEqual(["builtin.one:builtin", "builtin.two:builtin"]);
  });

  it("removing a user's widget deletes it and lists nothing as removed", () => {
    const document = removeWidget(saveWidget(EMPTY_WIDGET_DOCUMENT, own), "w.mine", BUILTINS);
    expect(document).toEqual(EMPTY_WIDGET_DOCUMENT);
  });

  it("saving twice replaces, it does not add", () => {
    const twice = saveWidget(saveWidget(EMPTY_WIDGET_DOCUMENT, own), { ...own, title: "Mine too" });
    expect(twice.widgets).toHaveLength(1);
    expect(twice.widgets[0].title).toBe("Mine too");
  });

  it("a built-in that no longer exists is shown as the user's own, not lost", () => {
    const edited = saveWidget(EMPTY_WIDGET_DOCUMENT, { ...BUILTINS[0], title: "Uno" });
    expect(resolveWidgets(edited, [BUILTINS[1]]).map((w) => `${w.id}:${w.origin}`)).toEqual([
      "builtin.two:builtin",
      "builtin.one:own",
    ]);
  });
});

describe("reading what is stored", () => {
  it("round trips", () => {
    const document = saveWidget(EMPTY_WIDGET_DOCUMENT, own);
    expect(readWidgetDocument(JSON.stringify(document))).toEqual(document);
  });

  it.each([
    null,
    "",
    "{not json",
    "[]",
    JSON.stringify({ version: 2, widgets: [], removed: [] }),
    JSON.stringify({ version: 1, widgets: [{ ...own, tool: "delete_image" }], removed: [] }),
    JSON.stringify({ version: 1, widgets: [{ ...own, args: [1, 2] }], removed: [] }),
  ])("gives an empty document for %s", (text) => {
    expect(readWidgetDocument(text)).toEqual(EMPTY_WIDGET_DOCUMENT);
  });
});

describe("what ships", () => {
  it("every built-in and the starter is a valid definition with a unique id", () => {
    const document = [...BUILTIN_WIDGETS, { id: "w.new", ...STARTER_WIDGET }].reduce(saveWidget, EMPTY_WIDGET_DOCUMENT);
    expect(readWidgetDocument(JSON.stringify(document)).widgets).toHaveLength(BUILTIN_WIDGETS.length + 1);
    expect(new Set(BUILTIN_WIDGETS.map((widget) => widget.id)).size).toBe(BUILTIN_WIDGETS.length);
  });
});

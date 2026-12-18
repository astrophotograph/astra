import { describe, expect, it } from "vitest";
import { assembleWidgetView, isWidgetFragment, WIDGET_FRAGMENT_SLOT } from "./assemble";
import { inAuthorLines } from "./log";
import { BUILTIN_WIDGETS, STARTER_WIDGET } from "./builtin";
import shell from "./shell.html?raw";
import { HOST_REPORTER_LOGGER } from "@/vendor/mcp-apps/log";

describe("isWidgetFragment", () => {
  it("is a fragment unless it is a whole document or holds the conversation", () => {
    expect(isWidgetFragment("<p>hi</p><script>astra.onData(() => {})</script>")).toBe(true);
    expect(isWidgetFragment("  <!DOCTYPE html><html></html>")).toBe(false);
    expect(isWidgetFragment("<html><body></body></html>")).toBe(false);
    expect(isWidgetFragment('<script>request("ui/initialize")</script>')).toBe(false);
    expect(isWidgetFragment("   ")).toBe(false);
  });
});

describe("assembleWidgetView", () => {
  it("puts a fragment where the shell's slot is, after `astra` and before it starts", () => {
    const { document, firstLine } = assembleWidgetView("<p id=x>hi</p>");
    expect(document).not.toContain(WIDGET_FRAGMENT_SLOT);
    const at = document.indexOf("<p id=x>hi</p>");
    expect(document.indexOf("window.astra = astra")).toBeLessThan(at);
    expect(document.indexOf("astra.start()")).toBeGreaterThan(at);
    expect(document.split("\n")[firstLine - 1]).toBe("<p id=x>hi</p>");
  });

  it("draws a whole document as it is", () => {
    const html = "<!doctype html><html><body>x</body></html>";
    expect(assembleWidgetView(html)).toEqual({ document: html, firstLine: 1 });
  });

  it("the built-ins and the starter are fragments", () => {
    for (const widget of [...BUILTIN_WIDGETS, STARTER_WIDGET]) {
      expect(isWidgetFragment(widget.html)).toBe(true);
    }
  });
});

describe("the shell", () => {
  it("has exactly one slot, alone on its line", () => {
    expect(shell.split(WIDGET_FRAGMENT_SLOT)).toHaveLength(3 - 1);
    expect(shell.split("\n")).toContain(WIDGET_FRAGMENT_SLOT);
  });

  it("marks what it reports the way the host's own reporter does", () => {
    // The host tells a script error from a view's own logging by this name.
    expect(shell).toContain(`logger: "${HOST_REPORTER_LOGGER}"`);
  });
});

describe("inAuthorLines", () => {
  it("moves an error's line back to a line of the fragment", () => {
    expect(inAuthorLines({ kind: "error", text: "x is not defined (line 160)" }, 153)).toEqual({
      kind: "error",
      text: "x is not defined (line 8)",
    });
  });

  it("leaves a whole document's lines, other kinds and lines before the fragment alone", () => {
    const error = { kind: "error" as const, text: "boom (line 7)" };
    expect(inAuthorLines(error, 1)).toBe(error);
    expect(inAuthorLines(error, 153)).toEqual(error);
    const refused = { kind: "refused" as const, text: "nope (line 200)" };
    expect(inAuthorLines(refused, 153)).toBe(refused);
  });
});

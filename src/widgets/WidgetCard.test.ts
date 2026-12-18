import { describe, expect, it } from "vitest";
import { readWidgetForm } from "./WidgetCard";

const fields = { title: " Mine ", tool: "list_images", args: '{"limit": 3}', html: "<p>x</p>" };

describe("readWidgetForm", () => {
  it("reads the fields as a definition, the title trimmed", () => {
    expect(readWidgetForm("w.1", fields)).toEqual({
      widget: { id: "w.1", title: "Mine", tool: "list_images", args: { limit: 3 }, html: "<p>x</p>" },
    });
  });

  it("takes no arguments as none", () => {
    expect(readWidgetForm("w.1", { ...fields, args: "  " })).toMatchObject({ widget: { args: {} } });
  });

  it.each([
    [{ args: "{limit: 3}" }, /not JSON/],
    [{ args: "[1, 2]" }, /must be a JSON object/],
    [{ args: "null" }, /must be a JSON object/],
    [{ title: "   " }, /title/],
    [{ tool: "delete_image" }, /tool/],
    [{ html: "x".repeat(256 * 1024 + 1) }, /html/],
  ])("refuses %j, saying what is wrong", (change, message) => {
    const result = readWidgetForm("w.1", { ...fields, ...change });
    expect("error" in result && result.error).toMatch(message);
  });
});

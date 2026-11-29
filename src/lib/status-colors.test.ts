import { describe, it, expect } from "vitest";
import { altitudeColorClass, visibilityStatusClass } from "./status-colors";

describe("altitudeColorClass", () => {
  it("is muted when the altitude is unknown", () => {
    expect(altitudeColorClass(null)).toBe("text-muted-foreground");
  });

  it.each([
    [-0.1, "text-slate-500"],
    [0, "text-amber-400"],
    [19.9, "text-amber-400"],
    [20, "text-teal-300"],
    [39.9, "text-teal-300"],
    [40, "text-teal-400"],
    [90, "text-teal-400"],
  ])("gives %d degrees the class %s", (altitude, expected) => {
    expect(altitudeColorClass(altitude)).toBe(expected);
  });
});

describe("visibilityStatusClass", () => {
  it.each([
    ["good", "text-teal-400"],
    ["warning", "text-amber-400"],
    ["never", "text-red-400"],
  ] as const)("maps %s to %s", (status, expected) => {
    expect(visibilityStatusClass(status)).toBe(expected);
  });
});

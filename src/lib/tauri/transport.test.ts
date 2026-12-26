import { describe, expect, it } from "vitest";
import { HttpError, isServerBusy } from "./transport";

describe("isServerBusy", () => {
  it("is the server's slots being taken, not a run of the caller's own", () => {
    const refused = (status: number, body?: unknown) =>
      new HttpError(status, `${status}`, body);
    expect(
      isServerBusy(refused(429, { error: "busy", reason: "server_busy" })),
    ).toBe(true);
    expect(
      isServerBusy(refused(429, { error: "busy", reason: "user_busy" })),
    ).toBe(false);
    // A daemon from before the server-wide limit names no reason
    expect(isServerBusy(refused(429, { error: "busy" }))).toBe(false);
    expect(isServerBusy(refused(429))).toBe(false);
    expect(isServerBusy(refused(429, null))).toBe(false);
    // Only a 429 is a busy answer, whatever its body says
    expect(isServerBusy(refused(503, { reason: "server_busy" }))).toBe(false);
    expect(isServerBusy(new Error("offline"))).toBe(false);
    expect(isServerBusy(undefined)).toBe(false);
  });
});

// @vitest-environment jsdom
import { describe, it, expect } from "vitest";
import {
  APP_ERROR_REPORTER,
  APP_LOG_MAX_ENTRIES,
  APP_LOG_MAX_TEXT,
  appLogProblems,
  logEventFromMessage,
  pushAppLog,
  type AppLogEntry,
} from "./log";

describe("the app log", () => {
  it("keeps the last fifty entries, oldest first", () => {
    let log: AppLogEntry[] = [];
    for (let i = 0; i < 60; i++) {
      log = pushAppLog(log, { kind: "log", text: String(i) });
    }
    expect(log).toHaveLength(APP_LOG_MAX_ENTRIES);
    expect(log[0].text).toBe("10");
    expect(log[49].text).toBe("59");
  });

  it("stamps the time and clips long text", () => {
    const [entry] = pushAppLog(
      [],
      { kind: "error", text: "x".repeat(900) },
      new Date("2026-12-07T10:00:00Z")
    );
    expect(entry.at).toBe("2026-12-07T10:00:00.000Z");
    expect(entry.text).toHaveLength(APP_LOG_MAX_TEXT);
    expect(entry.text.endsWith("…")).toBe(true);
  });

  it("counts as problems everything but starting and the view's own logs", () => {
    let log: AppLogEntry[] = [];
    for (const kind of [
      "initialized",
      "log",
      "error",
      "csp",
      "tool-error",
      "refused",
      "no-handshake",
    ] as const) {
      log = pushAppLog(log, { kind, text: kind });
    }
    expect(appLogProblems(log).map((e) => e.kind)).toEqual([
      "error",
      "csp",
      "tool-error",
      "refused",
      "no-handshake",
    ]);
  });
});

describe("logEventFromMessage", () => {
  it("takes the host reporter's errors and blocked requests as what they are", () => {
    expect(
      logEventFromMessage({
        level: "error",
        logger: "nous-host",
        data: {
          kind: "csp",
          text: "Blocked by the sandbox (connect-src): https://x",
        },
      })
    ).toEqual({
      kind: "csp",
      text: "Blocked by the sandbox (connect-src): https://x",
    });
  });

  it("takes anything else as the view's own log, level in front", () => {
    expect(logEventFromMessage({ level: "warning", data: "careful" })).toEqual({
      kind: "log",
      text: "[warning] careful",
    });
    expect(logEventFromMessage({ data: { rows: 3 } })).toEqual({
      kind: "log",
      text: '{"rows":3}',
    });
  });

  it("does not let a view pass its log off as a refusal or a start", () => {
    expect(
      logEventFromMessage({
        logger: "nous-host",
        data: { kind: "initialized", text: "all fine" },
      })?.kind
    ).toBe("log");
  });

  it("ignores what is not a message", () => {
    expect(logEventFromMessage(null)).toBeNull();
    expect(logEventFromMessage("x")).toBeNull();
    expect(logEventFromMessage({})).toBeNull();
  });
});

describe("the error reporter put into every view", () => {
  /** Run the reporter's script with stand-ins, and get its listeners. */
  function install() {
    const script = /<script>([\s\S]*)<\/script>/.exec(APP_ERROR_REPORTER)![1];
    const sent: Array<Record<string, any>> = [];
    const onWindow: Record<string, (e: any) => void> = {};
    const onDocument: Record<string, (e: any) => void> = {};
    new Function("parent", "addEventListener", "document", script)(
      { postMessage: (m: Record<string, any>) => sent.push(m) },
      (type: string, fn: (e: any) => void) => (onWindow[type] = fn),
      {
        addEventListener: (type: string, fn: (e: any) => void) =>
          (onDocument[type] = fn),
      }
    );
    return { sent, onWindow, onDocument };
  }
  const event = (m: Record<string, any>) => logEventFromMessage(m.params);

  it("is one line, so the view's line numbers stay true", () => {
    expect(APP_ERROR_REPORTER).not.toContain("\n");
  });

  it("reports a script error with its line", () => {
    const { sent, onWindow } = install();
    onWindow.error({ message: "ReferenceError: x is not defined", lineno: 12 });
    expect(sent[0].jsonrpc).toBe("2.0");
    expect(sent[0].method).toBe("notifications/message");
    expect(event(sent[0])).toEqual({
      kind: "error",
      text: "ReferenceError: x is not defined (line 12)",
    });
  });

  it("reports an unhandled rejection", () => {
    const { sent, onWindow } = install();
    onWindow.unhandledrejection({ reason: new Error("no such tool") });
    onWindow.unhandledrejection({ reason: "plain" });
    expect(event(sent[0])?.text).toBe(
      "Unhandled promise rejection: no such tool"
    );
    expect(event(sent[1])?.text).toBe("Unhandled promise rejection: plain");
  });

  it("reports a request the policy blocked", () => {
    const { sent, onDocument } = install();
    onDocument.securitypolicyviolation({
      violatedDirective: "connect-src",
      blockedURI: "https://example.com/x",
    });
    expect(event(sent[0])).toEqual({
      kind: "csp",
      text: "Blocked by the sandbox (connect-src): https://example.com/x",
    });
  });
});

import { describe, it, expect, vi } from "vitest";
import {
  createAppHost,
  MCP_APPS_PROTOCOL_VERSION,
  type AppHostOptions,
} from "./host";
import { hostStyleVariables } from "./theme";

type Message = Record<string, unknown>;

function setup(extra: Partial<AppHostOptions> = {}) {
  const sent: Message[] = [];
  const onSize = vi.fn();
  const context = vi.fn(() => ({ theme: "dark" as const }));
  const show = vi.fn(async (args: Record<string, unknown>) =>
    JSON.stringify({ shown: args })
  );
  const host = createAppHost({
    post: (m) => sent.push(m),
    tools: { show_database: show },
    toolCall: { name: "show_database", arguments: { database: "Tasks" } },
    context,
    onSize,
    ...extra,
  });
  const say = (message: Message) => host.receive({ jsonrpc: "2.0", ...message });
  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
  const handshake = async () => {
    say({ id: 1, method: "ui/initialize", params: {} });
    say({ method: "ui/notifications/initialized" });
    await flush();
  };
  return { host, sent, say, flush, handshake, onSize, context, show };
}

describe("createAppHost", () => {
  it("answers ui/initialize with what the view is running in", () => {
    const { sent, say } = setup();
    say({
      id: 7,
      method: "ui/initialize",
      params: {
        appInfo: { name: "v", version: "1" },
        appCapabilities: {},
        protocolVersion: MCP_APPS_PROTOCOL_VERSION,
      },
    });
    expect(sent).toEqual([
      {
        jsonrpc: "2.0",
        id: 7,
        result: {
          protocolVersion: "2026-01-26",
          hostInfo: { name: "nous", version: "1" },
          hostCapabilities: { serverTools: {}, logging: {} },
          hostContext: { theme: "dark" },
        },
      },
    ]);
  });

  it("sends nothing until the view says it is initialised, then input and result", async () => {
    const { sent, say, flush, show } = setup();
    say({ id: 1, method: "ui/initialize", params: {} });
    await flush();
    expect(sent).toHaveLength(1);
    expect(show).not.toHaveBeenCalled();

    say({ method: "ui/notifications/initialized" });
    await flush();
    expect(sent.slice(1)).toEqual([
      {
        jsonrpc: "2.0",
        method: "ui/notifications/tool-input",
        params: { arguments: { database: "Tasks" } },
      },
      {
        jsonrpc: "2.0",
        method: "ui/notifications/tool-result",
        params: {
          content: [{ type: "text", text: '{"shown":{"database":"Tasks"}}' }],
        },
      },
    ]);
    // A second "initialised" does not run the tool again.
    say({ method: "ui/notifications/initialized" });
    await flush();
    expect(show).toHaveBeenCalledTimes(1);
  });

  it("does not start for a view that skipped the handshake", async () => {
    const { sent, say, flush, show } = setup();
    say({ method: "ui/notifications/initialized" });
    await flush();
    expect(sent).toEqual([]);
    expect(show).not.toHaveBeenCalled();
  });

  it("a tool that fails gives the view an error result it can show", async () => {
    const { sent, handshake } = setup({
      tools: {
        show_database: async () => {
          throw new Error('No database is called "Tasks" in this notebook.');
        },
      },
    });
    await handshake();
    expect(sent[sent.length - 1].params).toEqual({
      content: [
        { type: "text", text: 'No database is called "Tasks" in this notebook.' },
      ],
      isError: true,
    });
  });

  it("says so when the view's tool is not one it has", async () => {
    const { sent, handshake } = setup({ tools: {} });
    await handshake();
    expect(sent[sent.length - 1].params).toEqual({
      content: [
        { type: "text", text: 'The tool "show_database" is not available here.' },
      ],
      isError: true,
    });
  });

  it("proxies the view's own tool calls to the tools it was given", async () => {
    const { sent, say, flush, handshake, show } = setup();
    await handshake();
    sent.length = 0;
    say({
      id: 42,
      method: "tools/call",
      params: { name: "show_database", arguments: { database: "Tasks", view: "Open" } },
    });
    await flush();
    expect(show).toHaveBeenLastCalledWith({ database: "Tasks", view: "Open" });
    expect(sent).toEqual([
      {
        jsonrpc: "2.0",
        id: 42,
        result: {
          content: [
            { type: "text", text: '{"shown":{"database":"Tasks","view":"Open"}}' },
          ],
        },
      },
    ]);
  });

  it("refuses tools it was not given, inherited names included", async () => {
    const { sent, say, flush, handshake } = setup();
    await handshake();
    sent.length = 0;
    for (const name of ["delete_page", "toString", "__proto__", "constructor"]) {
      say({ id: name, method: "tools/call", params: { name, arguments: {} } });
    }
    say({ id: "bad", method: "tools/call", params: { name: 3 } });
    say({ id: "worse", method: "tools/call", params: { name: "show_database", arguments: [] } });
    await flush();
    expect(sent.map((m) => (m.error as { code: number }).code)).toEqual([
      -32602, -32602, -32602, -32602, -32602, -32602,
    ]);
    expect((sent[0].error as { message: string }).message).toBe(
      "Unknown tool: delete_page"
    );
  });

  it("refuses what would reach outside the frame", async () => {
    const { sent, say, handshake } = setup();
    await handshake();
    sent.length = 0;
    for (const method of [
      "ui/open-link",
      "ui/message",
      "ui/update-model-context",
      "resources/read",
      "sampling/createMessage",
    ]) {
      say({ id: method, method, params: {} });
    }
    expect(sent.map((m) => [m.id, (m.error as { code: number }).code])).toEqual([
      ["ui/open-link", -32601],
      ["ui/message", -32601],
      ["ui/update-model-context", -32601],
      ["resources/read", -32601],
      ["sampling/createMessage", -32601],
    ]);
  });

  it("makes no tool call for a view that has not been initialised", async () => {
    const { sent, say, flush, show } = setup();
    say({ id: 1, method: "tools/call", params: { name: "show_database", arguments: {} } });
    await flush();
    expect(show).not.toHaveBeenCalled();
    expect((sent[0].error as { code: number }).code).toBe(-32601);
  });

  it("answers ping, and stays inline whatever display mode is asked for", async () => {
    const { sent, say, handshake } = setup();
    say({ id: "p", method: "ping" });
    expect(sent).toEqual([{ jsonrpc: "2.0", id: "p", result: {} }]);
    await handshake();
    sent.length = 0;
    say({ id: 9, method: "ui/request-display-mode", params: { mode: "fullscreen" } });
    expect(sent).toEqual([{ jsonrpc: "2.0", id: 9, result: { mode: "inline" } }]);
  });

  it("passes on a sane size and ignores the rest", async () => {
    const { say, handshake, onSize } = setup();
    say({ method: "ui/notifications/size-changed", params: { height: 300 } });
    expect(onSize).not.toHaveBeenCalled(); // not initialised yet
    await handshake();
    say({ method: "ui/notifications/size-changed", params: { width: 800, height: 231.4 } });
    expect(onSize).toHaveBeenLastCalledWith({ width: 800, height: 231.4 });
    onSize.mockClear();
    for (const params of [
      { height: -1 },
      { height: Number.POSITIVE_INFINITY },
      { height: 1e9 },
      { height: "300" },
      null,
      "tall",
    ]) {
      say({ method: "ui/notifications/size-changed", params });
    }
    expect(onSize).not.toHaveBeenCalled();
  });

  it("tells a ready view when the context changes", async () => {
    const { host, sent, handshake, context } = setup();
    host.contextChanged();
    expect(sent).toEqual([]);
    await handshake();
    sent.length = 0;
    context.mockReturnValue({ theme: "light" } as never);
    host.contextChanged();
    expect(sent).toEqual([
      {
        jsonrpc: "2.0",
        method: "ui/notifications/host-context-changed",
        params: { theme: "light" },
      },
    ]);
  });

  it("ignores what is not JSON-RPC, and answers to questions it never asked", () => {
    const { host, sent } = setup();
    for (const message of [
      null,
      "ui/initialize",
      [],
      { method: "ui/initialize", id: 1 },
      { jsonrpc: "1.0", method: "ui/initialize", id: 1 },
      { jsonrpc: "2.0", id: 5, result: {} },
      { jsonrpc: "2.0", id: {}, method: "ping" },
      { type: "nous-theme", theme: "dark" },
    ]) {
      host.receive(message);
    }
    expect(sent).toEqual([]);
  });

  it("is silent once disposed, a slow tool's result included", async () => {
    let finish: (text: string) => void = () => {};
    const { host, sent, say, flush } = setup({
      tools: {
        show_database: () => new Promise<string>((resolve) => (finish = resolve)),
      },
    });
    say({ id: 1, method: "ui/initialize", params: {} });
    say({ method: "ui/notifications/initialized" });
    await flush();
    const before = sent.length; // initialise answer + tool-input
    host.dispose();
    finish("{}");
    await flush();
    say({ id: 2, method: "ping" });
    expect(sent).toHaveLength(before);
  });
});

describe("hostStyleVariables", () => {
  it("gives the app's colours the standard names, colours only", () => {
    const page: Record<string, string> = {
      "--color-bg-primary": " #fffff8 ",
      "--color-text-primary": "rgb(26, 26, 26)",
      "--color-border": "#ccc",
      "--color-accent": "url(https://example.com/x)",
      "--color-error": "red; background: url(x)",
    };
    expect(hostStyleVariables((name) => page[name] ?? "")).toEqual({
      "--color-background-primary": "#fffff8",
      "--color-text-primary": "rgb(26, 26, 26)",
      "--color-border-primary": "#ccc",
      // No muted border of its own: the border's.
      "--color-border-secondary": "#ccc",
    });
  });

  describe("what it tells the view's author", () => {
    const events = () => {
      const seen: Array<{ kind: string; text: string }> = [];
      return { seen, onEvent: (e: { kind: string; text: string }) => seen.push(e) };
    };

    it("says when the view initialised", async () => {
      const { seen, onEvent } = events();
      const { handshake } = setup({ onEvent });
      await handshake();
      expect(seen).toEqual([{ kind: "initialized", text: "The view initialised." }]);
    });

    it("reports a failed first tool call and a failed later one", async () => {
      const { seen, onEvent } = events();
      const { handshake, say, flush } = setup({
        onEvent,
        tools: {
          show_database: async () => {
            throw new Error("No database is called that.");
          },
        },
      });
      await handshake();
      say({ id: 2, method: "tools/call", params: { name: "show_database", arguments: {} } });
      await flush();
      expect(seen.filter((e) => e.kind === "tool-error")).toEqual([
        { kind: "tool-error", text: "show_database: No database is called that." },
        { kind: "tool-error", text: "show_database: No database is called that." },
      ]);
    });

    it("reports a tool call for a tool the view does not have", async () => {
      const { seen, onEvent } = events();
      const { handshake } = setup({
        onEvent,
        toolCall: { name: "delete_page", arguments: {} },
      });
      await handshake();
      expect(seen[1].kind).toBe("tool-error");
      expect(seen[1].text).toContain("delete_page");
    });

    it("reports what it refused", async () => {
      const { seen, onEvent } = events();
      const { handshake, say } = setup({ onEvent });
      await handshake();
      say({ id: 2, method: "tools/call", params: { name: "delete_page", arguments: {} } });
      say({ id: 3, method: "ui/open-link", params: { url: "https://example.com" } });
      expect(seen.slice(1)).toEqual([
        { kind: "refused", text: "Unknown tool: delete_page" },
        { kind: "refused", text: "ui/open-link is not supported in Nous" },
      ]);
    });

    it("hears a view's errors before the handshake, when they matter most", () => {
      const { seen, onEvent } = events();
      const onLog = vi.fn();
      const { say } = setup({ onEvent, onLog });
      say({
        method: "notifications/message",
        params: {
          level: "error",
          logger: "nous-host",
          data: { kind: "error", text: "Unexpected token (line 3)" },
        },
      });
      expect(seen).toEqual([{ kind: "error", text: "Unexpected token (line 3)" }]);
      expect(onLog).toHaveBeenCalledTimes(1);
    });

    it("passes on the view's own logging", async () => {
      const { seen, onEvent } = events();
      const { handshake, say } = setup({ onEvent });
      await handshake();
      say({ method: "notifications/message", params: { level: "info", data: "drew 3 rows" } });
      expect(seen[1]).toEqual({ kind: "log", text: "[info] drew 3 rows" });
    });

    it("says nothing once it is disposed", async () => {
      const { seen, onEvent } = events();
      const { handshake, say, host } = setup({ onEvent });
      await handshake();
      host.dispose();
      say({ id: 9, method: "ui/open-link", params: {} });
      expect(seen).toHaveLength(1);
    });
  });
});

describe("createAppHost refresh", () => {
  const results = (sent: Message[]) =>
    sent.filter((m) => m.method === "ui/notifications/tool-result");

  it("runs the tool call again and hands the view the new result, input not repeated", async () => {
    let rows = 1;
    const show = vi.fn(async () => JSON.stringify({ rows: rows++ }));
    const { host, sent, handshake, flush } = setup({ tools: { show_database: show } });
    await handshake();
    host.refresh();
    await flush();
    expect(show).toHaveBeenCalledTimes(2);
    expect(show).toHaveBeenLastCalledWith({ database: "Tasks" });
    expect(results(sent).map((m) => m.params)).toEqual([
      { content: [{ type: "text", text: '{"rows":1}' }] },
      { content: [{ type: "text", text: '{"rows":2}' }] },
    ]);
    expect(
      sent.filter((m) => m.method === "ui/notifications/tool-input")
    ).toHaveLength(1);
  });

  it("does nothing before the view is ready or after it is gone", async () => {
    const { host, sent, show, handshake, flush } = setup();
    host.refresh();
    await flush();
    expect(show).not.toHaveBeenCalled();
    await handshake();
    host.dispose();
    host.refresh();
    await flush();
    expect(show).toHaveBeenCalledTimes(1);
    expect(results(sent)).toHaveLength(1);
  });

  it("sends only the later result when two runs overlap", async () => {
    const waiting: Array<(text: string) => void> = [];
    const show = vi.fn(
      () => new Promise<string>((resolve) => waiting.push(resolve))
    );
    const { host, sent, handshake, flush } = setup({ tools: { show_database: show } });
    await handshake();
    host.refresh();
    // The second run answers first; the first run's answer is then stale.
    waiting[1]('"new"');
    await flush();
    waiting[0]('"old"');
    await flush();
    expect(results(sent).map((m) => m.params)).toEqual([
      { content: [{ type: "text", text: '"new"' }] },
    ]);
  });
});

describe("createAppHost links", () => {
  it("offers links only where it was told how to open them", () => {
    const capabilities = (extra: Partial<AppHostOptions>) => {
      const { sent, say } = setup(extra);
      say({ id: 1, method: "ui/initialize", params: {} });
      return (sent[0].result as { hostCapabilities: object }).hostCapabilities;
    };
    expect(capabilities({})).toEqual({ serverTools: {}, logging: {} });
    expect(capabilities({ openLink: async () => {} })).toEqual({
      openLinks: {},
      serverTools: {},
      logging: {},
    });
  });

  it("hands the link over as the view sent it and answers when it opened", async () => {
    const openLink = vi.fn(async () => {});
    const { sent, say, handshake, flush } = setup({ openLink });
    await handshake();
    sent.length = 0;
    say({ id: 4, method: "ui/open-link", params: { url: "nous:page/Plan" } });
    await flush();
    expect(openLink).toHaveBeenCalledWith("nous:page/Plan");
    expect(sent).toEqual([{ jsonrpc: "2.0", id: 4, result: {} }]);
  });

  it("tells the view, and the log, why a link was not opened", async () => {
    const seen: unknown[] = [];
    const openLink = vi.fn(async () => {
      throw new Error("No page is called that.");
    });
    const { sent, say, handshake, flush } = setup({
      openLink,
      onEvent: (event) => seen.push(event),
    });
    await handshake();
    sent.length = 0;
    say({ id: 5, method: "ui/open-link", params: { url: "nous:page/Nope" } });
    await flush();
    expect(sent).toEqual([
      {
        jsonrpc: "2.0",
        id: 5,
        error: { code: -32000, message: "No page is called that." },
      },
    ]);
    expect(seen.slice(1)).toEqual([
      { kind: "refused", text: "No page is called that." },
    ]);
  });

  it("opens nothing for a request with no url, or before the handshake", async () => {
    const openLink = vi.fn(async () => {});
    const { sent, say, handshake, flush } = setup({ openLink });
    say({ id: 1, method: "ui/open-link", params: { url: "nous:page/Plan" } });
    await handshake();
    sent.length = 0;
    for (const params of [{}, { url: 7 }, { url: "  " }, null]) {
      say({ id: 6, method: "ui/open-link", params });
    }
    await flush();
    expect(openLink).not.toHaveBeenCalled();
    expect(sent.map((m) => (m.error as { code: number }).code)).toEqual([
      -32602, -32602, -32602, -32602,
    ]);
  });
});

// @vitest-environment jsdom
import { describe, it, expect, vi, afterEach } from "vitest";
import "@testing-library/jest-dom/vitest";
import { render, screen, cleanup, act } from "@testing-library/react";
import {
  APP_FRAME_CSP,
  buildAppSrcdoc,
  HANDSHAKE_TIMEOUT_MS,
  McpAppFrame,
} from "./McpAppFrame";
import { APP_ERROR_REPORTER } from "./log";

afterEach(cleanup);

describe("buildAppSrcdoc", () => {
  it("puts the policy first in the head, before anything of the view's", () => {
    const doc = buildAppSrcdoc(
      '<!doctype html><html><head lang="en"><script>early()</script></head><body>x</body></html>'
    );
    const policy = doc.indexOf("Content-Security-Policy");
    expect(policy).toBeGreaterThan(doc.indexOf("<head"));
    expect(policy).toBeLessThan(doc.indexOf("<script>early()"));
  });

  it("gives a document with no head one, so the policy still applies", () => {
    const doc = buildAppSrcdoc("<p>just a fragment</p>");
    expect(doc).toContain(`content="${APP_FRAME_CSP}"`);
    expect(doc).toContain("<body><p>just a fragment</p></body>");
  });

  it("puts the error reporter right after the policy, ahead of the view's script", () => {
    const doc = buildAppSrcdoc(
      "<!doctype html><html><head><script>early()</script></head><body>x</body></html>"
    );
    const reporter = doc.indexOf(APP_ERROR_REPORTER);
    expect(reporter).toBeGreaterThan(doc.indexOf("Content-Security-Policy"));
    expect(reporter).toBeLessThan(doc.indexOf("<script>early()"));
    // No line is added, so an error's line number is the view's own.
    expect(doc.split("\n")).toHaveLength(1);
    expect(buildAppSrcdoc("<p>fragment</p>")).toContain(APP_ERROR_REPORTER);
  });

  it("allows no network and no origin of its own", () => {
    expect(APP_FRAME_CSP).toContain("default-src 'none'");
    expect(APP_FRAME_CSP).toContain("connect-src 'none'");
    expect(APP_FRAME_CSP).toContain("frame-src 'none'");
    expect(APP_FRAME_CSP).toContain("form-action 'none'");
    expect(APP_FRAME_CSP).not.toMatch(/https?:|\*|'self'|blob:/);
  });
});

describe("McpAppFrame", () => {
  const html = "<!doctype html><html><head></head><body>view</body></html>";

  const onEvent = vi.fn();
  function mount(
    tools = { show_database: vi.fn(async () => '{"rows":[]}') },
    openLink?: (url: string) => Promise<void>
  ) {
    onEvent.mockReset();
    const view = render(
      <McpAppFrame
        html={html}
        toolCall={{ name: "show_database", arguments: { database: "Tasks" } }}
        tools={tools}
        openLink={openLink}
        title="Widget: show_database (Tasks)"
        onEvent={onEvent}
      />
    );
    const frame = screen.getByTitle(
      "Widget: show_database (Tasks)"
    ) as HTMLIFrameElement;
    const post = vi.fn();
    // jsdom gives the iframe a window; watch what the host sends it.
    Object.defineProperty(frame.contentWindow, "postMessage", {
      value: post,
      configurable: true,
    });
    const fromView = (data: unknown, source: unknown = frame.contentWindow) =>
      act(async () => {
        window.dispatchEvent(
          new MessageEvent("message", { data, source: source as Window })
        );
        await Promise.resolve();
        await Promise.resolve();
      });
    return { ...view, frame, post, fromView, tools };
  }

  it("reports a view that loads and never starts the handshake", () => {
    vi.useFakeTimers();
    try {
      const { frame } = mount();
      frame.dispatchEvent(new Event("load"));
      vi.advanceTimersByTime(HANDSHAKE_TIMEOUT_MS - 1);
      expect(onEvent).not.toHaveBeenCalled();
      vi.advanceTimersByTime(1);
      expect(onEvent).toHaveBeenCalledTimes(1);
      expect(onEvent.mock.calls[0][0].kind).toBe("no-handshake");
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not report one that did, and passes its events on", async () => {
    const { frame, fromView } = mount();
    frame.dispatchEvent(new Event("load"));
    await fromView({ jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    await fromView({ jsonrpc: "2.0", method: "ui/notifications/initialized" });
    await fromView({ jsonrpc: "2.0", id: 2, method: "ui/open-link", params: {} });
    expect(onEvent.mock.calls.map(([e]) => e.kind)).toEqual(["initialized", "refused"]);
    vi.useFakeTimers();
    try {
      vi.advanceTimersByTime(HANDSHAKE_TIMEOUT_MS * 2);
    } finally {
      vi.useRealTimers();
    }
    expect(onEvent).toHaveBeenCalledTimes(2);
  });

  it("sandboxes the view: scripts only, no origin, no referrer", () => {
    const { frame } = mount();
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("srcdoc")).toContain("Content-Security-Policy");
    expect(frame.getAttribute("src")).toBeNull();
  });

  it("holds the conversation with its own frame and follows its height", async () => {
    const { frame, post, fromView, tools } = mount();
    await fromView({ jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    expect(post).toHaveBeenCalledTimes(1);
    const [answer, target] = post.mock.calls[0];
    expect(target).toBe("*");
    expect(answer.result.hostInfo.name).toBe("nous");
    expect(answer.result.hostContext.displayMode).toBe("inline");
    expect(answer.result.hostContext.containerDimensions).toEqual({
      maxHeight: 640,
    });

    await fromView({ jsonrpc: "2.0", method: "ui/notifications/initialized" });
    expect(tools.show_database).toHaveBeenCalledWith({ database: "Tasks" });
    expect(post.mock.calls.map(([m]) => m.method)).toEqual([
      undefined,
      "ui/notifications/tool-input",
      "ui/notifications/tool-result",
    ]);

    await fromView({
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { height: 231.2 },
    });
    expect(frame.style.height).toBe("232px");
    // Never taller than the limit, never collapsed to nothing.
    await fromView({
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { height: 5000 },
    });
    expect(frame.style.height).toBe("640px");
    await fromView({
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { height: 0 },
    });
    expect(frame.style.height).toBe("48px");
  });

  it("does not listen to any other window", async () => {
    const { post, fromView } = mount();
    await fromView(
      { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} },
      window
    );
    await fromView(
      { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} },
      null
    );
    expect(post).not.toHaveBeenCalled();
  });

  it("stops listening when it is taken away", async () => {
    const { frame, post, fromView, unmount } = mount();
    const source = frame.contentWindow;
    unmount();
    await fromView(
      { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} },
      source
    );
    expect(post).not.toHaveBeenCalled();
  });
  it("opens a link only while the frame has the focus a click gives it", async () => {
    const openLink = vi.fn(async () => {});
    const { frame, post, fromView } = mount(undefined, openLink);
    await fromView({ jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    expect(post.mock.calls[0][0].result.hostCapabilities.openLinks).toEqual({});
    await fromView({ jsonrpc: "2.0", method: "ui/notifications/initialized" });
    post.mockClear();

    // The view asks on its own, the reader's focus being elsewhere.
    await fromView({
      jsonrpc: "2.0",
      id: 2,
      method: "ui/open-link",
      params: { url: "nous:page/Plan" },
    });
    expect(openLink).not.toHaveBeenCalled();
    expect(post.mock.calls[post.mock.calls.length - 1][0].error.message).toMatch(/click inside/);

    frame.tabIndex = 0; // jsdom focuses an iframe only when it can be tabbed to
    frame.focus();
    expect(document.activeElement).toBe(frame);
    await fromView({
      jsonrpc: "2.0",
      id: 3,
      method: "ui/open-link",
      params: { url: "nous:page/Plan" },
    });
    expect(openLink).toHaveBeenCalledWith("nous:page/Plan");
    expect(post.mock.calls[post.mock.calls.length - 1][0]).toEqual({ jsonrpc: "2.0", id: 3, result: {} });
  });
});

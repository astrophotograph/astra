/**
 * The host half of MCP Apps (SEP-1865, `io.modelcontextprotocol/ui`), for
 * drawing a view inside Nous.
 *
 * A view is one HTML document in a sandboxed iframe. It and its host talk
 * JSON-RPC 2.0 over `postMessage`: the view asks to be initialised, the host
 * tells it what it is running in, then hands it the arguments and the result
 * of one tool call, and afterwards answers the view's own tool calls. What
 * was found reading the specification is in docs/malleable-nous.md, "A Nous
 * component as an MCP App".
 *
 * This module is the conversation and nothing else: no DOM, no iframe, no
 * React, so it can be tested as messages in and messages out. `McpAppFrame`
 * puts an iframe around it.
 *
 * A view is not trusted. It gets the tools it is given here and no others;
 * requests that would reach outside the frame (speaking in a chat, changing
 * what a model reads) are refused. Opening a link is refused too unless the
 * host was given `openLink`, which then decides what each link may open.
 */

import { logEventFromMessage, type AppLogEvent } from "./log";

export const MCP_APPS_PROTOCOL_VERSION = "2026-01-26";

/** The result of a tool call, as MCP gives it (text parts only here). */
export interface AppToolResult {
  content: Array<{ type: "text"; text: string }>;
  isError?: boolean;
}

/**
 * A tool a view may call. It returns the text of its result; an error it
 * throws becomes an error result the view can show.
 */
export type AppHostTool = (args: Record<string, unknown>) => Promise<string>;

/** What the view is told about where it is running (`McpUiHostContext`). */
export interface AppHostContext {
  theme?: "light" | "dark";
  styles?: { variables?: Record<string, string> };
  displayMode?: "inline";
  availableDisplayModes?: string[];
  containerDimensions?: { maxHeight?: number; width?: number };
  locale?: string;
  timeZone?: string;
  userAgent?: string;
  platform?: "web" | "desktop" | "mobile";
}

export interface AppHostOptions {
  /** Send a message to the view. */
  post: (message: Record<string, unknown>) => void;
  /** The tools the view may call, by name. */
  tools: Record<string, AppHostTool>;
  /**
   * The tool call the view is the view of. The protocol has one per view;
   * for a widget on a page the host makes it up and runs it itself.
   */
  toolCall: { name: string; arguments: Record<string, unknown> };
  /** Read when the view initialises and whenever `contextChanged` is called. */
  context: () => AppHostContext;
  /**
   * Who the host says it is (`hostInfo`), and the name a refusal uses
   * (`title`, else `name`). Left out: Nous.
   */
  hostInfo?: { name: string; version: string; title?: string };
  /**
   * Open what a link names (`ui/open-link`). Given the URL as the view
   * sent it; an error it throws is the refusal the view is told. Left out,
   * every link is refused.
   */
  openLink?: (url: string) => Promise<void>;
  /** The view says how big its content is. */
  onSize?: (size: { width?: number; height?: number }) => void;
  /** The view logged something (`notifications/message`). */
  onLog?: (params: unknown) => void;
  /**
   * Something worth telling whoever wrote the view: it initialised, a tool
   * call failed, the host refused it something, it logged or broke.
   */
  onEvent?: (event: AppLogEvent) => void;
}

export interface AppHost {
  /** Hand over a message that arrived from the view's window. */
  receive: (message: unknown) => void;
  /** The theme or the container changed: tell the view, if it is ready. */
  contextChanged: () => void;
  /**
   * The data behind the view changed: run its tool call again and hand it
   * the new result, as a second `tool-result`. The protocol has no word
   * for this, and needs none: a view draws whatever result it is given.
   * Nothing happens before the view is ready.
   */
  refresh: () => void;
  /** Stop: the view is going away. Late tool results are dropped. */
  dispose: () => void;
}

const METHOD_NOT_FOUND = -32601;
const INVALID_PARAMS = -32602;
/** A link the host would not or could not open (a server-defined code). */
const LINK_NOT_OPENED = -32000;

/** The most a view may say its content measures, in CSS pixels. */
const MAX_REPORTED_SIZE = 20_000;

type Id = string | number;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** An own property, so `toString` and `__proto__` are not tools. */
function hasOwn(record: object, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

function isId(value: unknown): value is Id {
  return typeof value === "string" || typeof value === "number";
}

/** Run a tool and give its outcome as a result, whichever way it went. */
async function runTool(
  tool: AppHostTool,
  args: Record<string, unknown>
): Promise<AppToolResult> {
  try {
    return { content: [{ type: "text", text: await tool(args) }] };
  } catch (error) {
    const text = error instanceof Error ? error.message : String(error);
    return { content: [{ type: "text", text }], isError: true };
  }
}

function size(value: unknown): number | undefined {
  return typeof value === "number" &&
    Number.isFinite(value) &&
    value >= 0 &&
    value <= MAX_REPORTED_SIZE
    ? value
    : undefined;
}

export function createAppHost(options: AppHostOptions): AppHost {
  const { post, tools, toolCall } = options;
  const { title: hostTitle, ...hostInfo } = options.hostInfo ?? {
    name: "nous",
    version: "1",
    title: "Nous",
  };
  let initializeAnswered = false;
  let ready = false;
  let disposed = false;

  const send = (message: Record<string, unknown>) => {
    if (!disposed) post({ jsonrpc: "2.0", ...message });
  };
  const answer = (id: Id, result: unknown) => send({ id, result });
  const tell = (event: AppLogEvent) => {
    if (!disposed) options.onEvent?.(event);
  };
  const refuse = (id: Id, code: number, message: string) => {
    tell({ kind: "refused", text: message });
    send({ id, error: { code, message } });
  };
  const failed = (name: string, result: AppToolResult) => {
    if (!result.isError) return;
    const text = result.content.map((part) => part.text).join("");
    tell({ kind: "tool-error", text: `${name}: ${text}` });
  };

  // The view's tool call, run and its result sent. Of two runs under way
  // only the later one's result is sent, so an old answer never lands last.
  let run = 0;
  const showResult = async () => {
    const mine = ++run;
    const tool = hasOwn(tools, toolCall.name)
      ? tools[toolCall.name]
      : undefined;
    const result: AppToolResult = tool
      ? await runTool(tool, toolCall.arguments)
      : {
          content: [
            {
              type: "text",
              text: `The tool "${toolCall.name}" is not available here.`,
            },
          ],
          isError: true,
        };
    if (mine !== run) return;
    failed(toolCall.name, result);
    send({ method: "ui/notifications/tool-result", params: result });
  };

  // The view is ready: the arguments of its tool call, then the result.
  const start = async () => {
    send({
      method: "ui/notifications/tool-input",
      params: { arguments: toolCall.arguments },
    });
    await showResult();
  };

  const request = (id: Id, method: string, params: unknown) => {
    if (method === "ui/initialize") {
      initializeAnswered = true;
      answer(id, {
        protocolVersion: MCP_APPS_PROTOCOL_VERSION,
        hostInfo,
        // Tool calls are proxied, and links are opened where the host was
        // told how; nothing else is offered (no messages to a chat, no
        // resources).
        hostCapabilities: {
          ...(options.openLink ? { openLinks: {} } : {}),
          serverTools: {},
          logging: {},
        },
        hostContext: options.context(),
      });
      return;
    }
    if (method === "ping") {
      answer(id, {});
      return;
    }
    if (!ready) {
      refuse(id, METHOD_NOT_FOUND, `${method} before the view is initialised`);
      return;
    }
    if (method === "tools/call") {
      const name = isRecord(params) ? params.name : undefined;
      const args = isRecord(params) ? (params.arguments ?? {}) : undefined;
      if (typeof name !== "string" || !isRecord(args)) {
        refuse(id, INVALID_PARAMS, "tools/call needs a name and arguments");
        return;
      }
      if (!hasOwn(tools, name)) {
        refuse(id, INVALID_PARAMS, `Unknown tool: ${name}`);
        return;
      }
      void runTool(tools[name], args).then((result) => {
        failed(name, result);
        answer(id, result);
      });
      return;
    }
    if (method === "ui/open-link" && options.openLink) {
      const url = isRecord(params) ? params.url : undefined;
      if (typeof url !== "string" || !url.trim()) {
        refuse(id, INVALID_PARAMS, "ui/open-link needs a url");
        return;
      }
      void options.openLink(url).then(
        () => answer(id, {}),
        (error: unknown) =>
          refuse(
            id,
            LINK_NOT_OPENED,
            error instanceof Error ? error.message : String(error)
          )
      );
      return;
    }
    if (method === "ui/request-display-mode") {
      // Inline is the only mode there is.
      answer(id, { mode: "inline" });
      return;
    }
    refuse(id, METHOD_NOT_FOUND, `${method} is not supported in ${hostTitle ?? hostInfo.name}`);
  };

  const notification = (method: string, params: unknown) => {
    if (method === "ui/notifications/initialized") {
      // Only once, and only after the handshake it finishes.
      if (!initializeAnswered || ready) return;
      ready = true;
      tell({ kind: "initialized", text: "The view initialised." });
      void start();
      return;
    }
    // A view that breaks while loading never gets as far as the handshake,
    // and that is when its errors matter most: logs are heard at any time.
    if (method === "notifications/message") {
      options.onLog?.(params);
      const event = logEventFromMessage(params);
      if (event) tell(event);
      return;
    }
    if (!ready) return;
    if (method === "ui/notifications/size-changed") {
      if (!isRecord(params)) return;
      const width = size(params.width);
      const height = size(params.height);
      if (width !== undefined || height !== undefined) {
        options.onSize?.({ width, height });
      }
    }
  };

  return {
    receive(message) {
      if (disposed || !isRecord(message) || message.jsonrpc !== "2.0") return;
      const { id, method, params } = message;
      if (typeof method !== "string") return; // an answer; we ask nothing
      if (id === undefined || id === null) notification(method, params);
      else if (isId(id)) request(id, method, params);
    },
    contextChanged() {
      if (!ready) return;
      send({
        method: "ui/notifications/host-context-changed",
        params: options.context(),
      });
    },
    refresh() {
      if (ready && !disposed) void showResult();
    },
    dispose() {
      disposed = true;
    },
  };
}

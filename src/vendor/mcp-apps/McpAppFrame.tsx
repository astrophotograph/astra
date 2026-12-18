/**
 * An MCP Apps view on screen: the HTML in a sandboxed iframe, with
 * `createAppHost` as the other end of its conversation.
 *
 * The sandbox is the animation block's (`blocks/animation.tsx`): scripts
 * run, but with no `allow-same-origin` the frame has an opaque origin and
 * cannot reach this page, its storage or the daemon; the CSP put into the
 * document stops every network request. It is the specification's default
 * policy for a view that declares no origins, minus `'self'` (an opaque
 * origin has no self to load from).
 *
 * React is the only dependency: the guest editor bundles this too.
 */
import { useEffect, useRef, useState } from "react";
import type * as React from "react";
import {
  createAppHost,
  type AppHost,
  type AppHostOptions,
  type AppHostTool,
} from "./host";
import { APP_ERROR_REPORTER, type AppLogEvent } from "./log";
import { pageStyleVariables, pageTheme } from "./theme";

export const APP_FRAME_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; " +
  "img-src data:; media-src data:; font-src data:; connect-src 'none'; " +
  "frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

const MIN_HEIGHT = 48;
/** How long a loaded view has to start the handshake before it is reported. */
export const HANDSHAKE_TIMEOUT_MS = 5000;
const DEFAULT_MAX_HEIGHT = 640;

/** A short fingerprint of the document, to tell one view from another. */
function fingerprint(text: string): string {
  let hash = 5381;
  for (let i = 0; i < text.length; i++) {
    hash = ((hash << 5) + hash + text.charCodeAt(i)) | 0;
  }
  return `${text.length}.${hash >>> 0}`;
}

/**
 * The view's document with the policy in it. The policy goes first in the
 * head so nothing in the view's own markup comes before it; a document
 * with no head gets one. Right after it comes the host's error reporter
 * (`log.ts`), so a view that breaks is reported whether or not it reports
 * anything itself.
 */
export function buildAppSrcdoc(html: string): string {
  const meta =
    `<meta http-equiv="Content-Security-Policy" content="${APP_FRAME_CSP}">` +
    APP_ERROR_REPORTER;
  const head = /<head(\s[^>]*)?>/i.exec(html);
  if (head) {
    const at = head.index + head[0].length;
    return html.slice(0, at) + meta + html.slice(at);
  }
  return `<!doctype html><html><head><meta charset="utf-8">${meta}</head><body>${html}</body></html>`;
}

export interface McpAppFrameProps {
  /** The view: one HTML document. Untrusted. */
  html: string;
  /** The tool call the view shows the result of. */
  toolCall: { name: string; arguments: Record<string, unknown> };
  /** The tools the view may call. */
  tools: Record<string, AppHostTool>;
  /** For assistive technology: what this frame is. */
  title: string;
  /**
   * Open what a link the view asks for names; it throws to refuse. Asked
   * only while the frame has the focus, which a click inside it gives, so
   * a view cannot take the reader somewhere on its own. Left out: links
   * are refused.
   */
  openLink?: (url: string) => Promise<void>;
  /**
   * Change it to say the data behind the view changed: the tool call is
   * run again and the view given the new result, without starting over.
   */
  refreshKey?: number;
  /** The tallest the frame grows before the view scrolls inside itself. */
  maxHeight?: number;
  /** What the view did and what went wrong in it (`log.ts`). */
  onEvent?: (event: AppLogEvent) => void;
  /** Who the host says it is; see `AppHostOptions.hostInfo`. Left out: Nous. */
  hostInfo?: AppHostOptions["hostInfo"];
  /** Where the app runs. Left out: "desktop". */
  platform?: "web" | "desktop" | "mobile";
  /**
   * The app's theme and its colours under the standard names. Left out:
   * read off the root element as Nous keeps them (`theme.ts`).
   */
  theme?: AppFrameTheme;
  style?: React.CSSProperties;
}

export interface AppFrameTheme {
  theme: () => "light" | "dark";
  variables: () => Record<string, string>;
}

const PAGE_THEME: AppFrameTheme = {
  theme: pageTheme,
  variables: pageStyleVariables,
};

export function McpAppFrame({
  html,
  toolCall,
  tools,
  title,
  openLink,
  refreshKey,
  maxHeight = DEFAULT_MAX_HEIGHT,
  onEvent,
  hostInfo,
  platform = "desktop",
  theme = PAGE_THEME,
  style,
}: McpAppFrameProps) {
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const hostRef = useRef<AppHost | null>(null);
  const [height, setHeight] = useState(MIN_HEIGHT);
  const openLinkRef = useRef(openLink);
  openLinkRef.current = openLink;
  const linksOffered = Boolean(openLink);
  // The latest tools without restarting the view when their identity changes.
  const toolsRef = useRef(tools);
  toolsRef.current = tools;
  const maxHeightRef = useRef(maxHeight);
  maxHeightRef.current = maxHeight;
  const onEventRef = useRef(onEvent);
  onEventRef.current = onEvent;
  const themeRef = useRef(theme);
  themeRef.current = theme;
  const args = JSON.stringify(toolCall.arguments);
  // What makes this view this view. The iframe is remounted, and the host
  // made anew, exactly when it changes, so the two never get out of step.
  const identity = `${toolCall.name}\u0000${args}\u0000${fingerprint(html)}\u0000${linksOffered ? "links" : ""}`;

  useEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    const names = Object.keys(toolsRef.current);
    let initialised = false;
    const host = createAppHost({
      hostInfo,
      onEvent: (event) => {
        if (event.kind === "initialized") initialised = true;
        onEventRef.current?.(event);
      },
      post: (message) => frame.contentWindow?.postMessage(message, "*"),
      // Looked up at call time, so a provider that arrives late still works.
      tools: Object.fromEntries(
        names.map((name) => [
          name,
          (callArgs: Record<string, unknown>) => {
            const tool = toolsRef.current[name];
            if (!tool) throw new Error(`The tool "${name}" is not available here.`);
            return tool(callArgs);
          },
        ])
      ),
      toolCall: {
        name: toolCall.name,
        arguments: JSON.parse(args) as Record<string, unknown>,
      },
      openLink: linksOffered
        ? async (url) => {
            const open = openLinkRef.current;
            if (!open) throw new Error("Links cannot be opened here.");
            if (document.activeElement !== frame) {
              throw new Error(
                "A link is opened only after a click inside the widget."
              );
            }
            await open(url);
          }
        : undefined,
      context: () => ({
        theme: themeRef.current.theme(),
        styles: { variables: themeRef.current.variables() },
        displayMode: "inline",
        availableDisplayModes: ["inline"],
        containerDimensions: { maxHeight: maxHeightRef.current },
        locale: typeof navigator !== "undefined" ? navigator.language : undefined,
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        userAgent: hostInfo?.name ?? "nous",
        platform,
      }),
      onSize: ({ height: reported }) => {
        if (reported === undefined) return;
        setHeight(
          Math.min(
            maxHeightRef.current,
            Math.max(MIN_HEIGHT, Math.ceil(reported))
          )
        );
      },
    });

    hostRef.current = host;

    const onMessage = (event: MessageEvent) => {
      // Only this frame's own window speaks to this host.
      if (event.source !== frame.contentWindow) return;
      host.receive(event.data);
    };
    window.addEventListener("message", onMessage);

    // A view whose script never runs, or never speaks the protocol, sends
    // nothing at all; say so once it has had time to.
    let waiting: ReturnType<typeof setTimeout> | undefined;
    const onLoad = () => {
      clearTimeout(waiting);
      waiting = setTimeout(() => {
        if (initialised) return;
        onEventRef.current?.({
          kind: "no-handshake",
          text: `The view sent no ui/initialize within ${HANDSHAKE_TIMEOUT_MS / 1000} seconds of loading.`,
        });
      }, HANDSHAKE_TIMEOUT_MS);
    };
    frame.addEventListener("load", onLoad);

    // The app's theme is `data-theme` on the root; tell the view when it flips.
    let observer: MutationObserver | undefined;
    if (typeof MutationObserver !== "undefined") {
      observer = new MutationObserver(() => host.contextChanged());
      observer.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["data-theme", "style", "class"],
      });
    }
    return () => {
      window.removeEventListener("message", onMessage);
      frame.removeEventListener("load", onLoad);
      clearTimeout(waiting);
      observer?.disconnect();
      host.dispose();
      if (hostRef.current === host) hostRef.current = null;
    };
    // `identity` stands for the document, the tool, its arguments and
    // whether links are offered.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [identity]);

  // Not on the first draw: the host runs the call itself when the view
  // is ready.
  const lastRefresh = useRef(refreshKey);
  useEffect(() => {
    if (lastRefresh.current === refreshKey) return;
    lastRefresh.current = refreshKey;
    hostRef.current?.refresh();
  }, [refreshKey]);

  return (
    <iframe
      // Remounted when what it shows changes, so no state leaks across.
      key={identity}
      ref={frameRef}
      title={title}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      srcDoc={buildAppSrcdoc(html)}
      style={{
        display: "block",
        width: "100%",
        height,
        border: "1px solid var(--color-border, #8884)",
        borderRadius: 6,
        background: "var(--color-bg-primary, transparent)",
        ...style,
      }}
    />
  );
}

/**
 * What a view did and what went wrong in it, as its host saw it.
 *
 * A widget's HTML is often written by a model, which has to be told what
 * broke to fix it. The host collects that itself (script errors, requests
 * the sandbox blocked, calls it refused) so a view that reports nothing is
 * still reported on. The list is kept short and in memory: it is about the
 * last runs, not a record.
 */

export const APP_LOG_KINDS = [
  /** The handshake finished. */
  "initialized",
  /** A tool call, the view's first or a later one, gave an error. */
  "tool-error",
  /** A script error or an unhandled promise rejection in the view. */
  "error",
  /** A request the sandbox's policy blocked. */
  "csp",
  /** A method or a tool the host refused. */
  "refused",
  /** What the view logged itself (`notifications/message`). */
  "log",
  /** The view never sent `ui/initialize`. */
  "no-handshake",
] as const;

export type AppLogKind = (typeof APP_LOG_KINDS)[number];

export interface AppLogEntry {
  /** When, ISO 8601. */
  at: string;
  kind: AppLogKind;
  text: string;
}

/** What the host reports; the time is added where it is collected. */
export type AppLogEvent = Omit<AppLogEntry, "at">;

export const APP_LOG_MAX_ENTRIES = 50;
export const APP_LOG_MAX_TEXT = 500;

/** The kinds that are not problems: a count of problems leaves them out. */
const QUIET: ReadonlySet<AppLogKind> = new Set(["initialized", "log"]);

export function isAppLogKind(value: unknown): value is AppLogKind {
  return (
    typeof value === "string" &&
    (APP_LOG_KINDS as readonly string[]).includes(value)
  );
}

export function clipLogText(text: string): string {
  return text.length > APP_LOG_MAX_TEXT
    ? `${text.slice(0, APP_LOG_MAX_TEXT - 1)}…`
    : text;
}

/** The list with one more entry, the oldest dropped past the limit. */
export function pushAppLog(
  entries: readonly AppLogEntry[],
  event: AppLogEvent,
  now: Date = new Date()
): AppLogEntry[] {
  const next = [
    ...entries,
    { at: now.toISOString(), kind: event.kind, text: clipLogText(event.text) },
  ];
  return next.length > APP_LOG_MAX_ENTRIES
    ? next.slice(next.length - APP_LOG_MAX_ENTRIES)
    : next;
}

export function appLogProblems(entries: readonly AppLogEntry[]): AppLogEntry[] {
  return entries.filter((entry) => !QUIET.has(entry.kind));
}

/**
 * A `notifications/message` from the view as a log event. The reporter the
 * host puts into every view (`APP_ERROR_REPORTER`) marks what it sends with
 * the logger name below; anything else is the view's own logging. A view
 * can forge the mark, which gets it nothing: it is its own log.
 */
export const HOST_REPORTER_LOGGER = "nous-host";

export function logEventFromMessage(params: unknown): AppLogEvent | null {
  if (typeof params !== "object" || params === null) return null;
  const { level, logger, data } = params as Record<string, unknown>;
  if (
    logger === HOST_REPORTER_LOGGER &&
    typeof data === "object" &&
    data !== null
  ) {
    const { kind, text } = data as Record<string, unknown>;
    if ((kind === "error" || kind === "csp") && typeof text === "string") {
      return { kind, text };
    }
  }
  let text: string;
  if (typeof data === "string") text = data;
  else {
    try {
      text = JSON.stringify(data) ?? "";
    } catch {
      text = String(data);
    }
  }
  if (!text) return null;
  return {
    kind: "log",
    text: typeof level === "string" ? `[${level}] ${text}` : text,
  };
}

/**
 * The script the host puts at the top of every view, ahead of the view's
 * own: it sends script errors, unhandled rejections and requests the policy
 * blocked to the host. One line, so the view's own line numbers stay true.
 */
export const APP_ERROR_REPORTER =
  "<script>(function(){" +
  'var s=function(k,t){try{parent.postMessage({jsonrpc:"2.0",method:"notifications/message",' +
  `params:{level:"error",logger:"${HOST_REPORTER_LOGGER}",data:{kind:k,text:String(t).slice(0,${APP_LOG_MAX_TEXT})}}},"*")}catch(e){}};` +
  'addEventListener("error",function(e){s("error",(e.message||"Script error")+(e.lineno?" (line "+e.lineno+")":""))});' +
  'addEventListener("unhandledrejection",function(e){var r=e.reason;s("error","Unhandled promise rejection: "+(r&&r.message?r.message:r))});' +
  'document.addEventListener("securitypolicyviolation",function(e){s("csp","Blocked by the sandbox ("+e.violatedDirective+"): "+(e.blockedURI||"inline"))});' +
  "})();</script>";

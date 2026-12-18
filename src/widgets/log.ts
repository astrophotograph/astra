/**
 * A widget's log, told in the author's terms.
 *
 * The host reports a script error with its line in the document that was
 * drawn. For a fragment that document is the shell with the fragment in
 * it, so the line is moved back to a line of what the author wrote.
 */
import type { AppLogEvent } from "@/vendor/mcp-apps/log";

/** `firstLine` is the line of the drawn document the widget's HTML starts on. */
export function inAuthorLines(event: AppLogEvent, firstLine: number): AppLogEvent {
  if (firstLine <= 1 || event.kind !== "error") return event;
  const text = event.text.replace(/\(line (\d+)\)/, (whole, digits: string) => {
    const line = Number(digits) - firstLine + 1;
    return line >= 1 ? `(line ${line})` : whole;
  });
  return { ...event, text };
}

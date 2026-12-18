/**
 * One widget on screen: its view in a sandboxed frame, what went wrong in
 * it, and the form that changes it.
 *
 * The view is not trusted. It runs in `McpAppFrame` with no network and no
 * access to the app, and reaches the library only through the tools it is
 * handed. The form is drawn above the running view, which starts over only
 * when its HTML, tool or arguments are saved.
 */
import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, Pencil, RotateCcw, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { isTauri } from "@/lib/tauri/transport";
import type { AppHostTool } from "@/vendor/mcp-apps/host";
import {
  appLogProblems,
  pushAppLog,
  type AppLogEntry,
  type AppLogEvent,
} from "@/vendor/mcp-apps/log";
import { McpAppFrame } from "@/vendor/mcp-apps/McpAppFrame";
import { assembleWidgetView } from "./assemble";
import { inAuthorLines } from "./log";
import {
  WidgetDefinitionSchema,
  type ResolvedWidget,
  type WidgetDefinition,
} from "./store";
import { ASTRA_FRAME_THEME, ASTRA_HOST_INFO } from "./theme";
import { WIDGET_TOOLS, type WidgetToolName } from "./tools";

export interface WidgetCardProps {
  widget: ResolvedWidget;
  tools: Record<string, AppHostTool>;
  openLink: (url: string) => Promise<void>;
  /** Changes when the library did: the view is given its data again. */
  refreshKey: number;
  onSave: (widget: WidgetDefinition) => void;
  onRemove: (id: string) => void;
  onReset: (id: string) => void;
  /** Open the form at once: the widget was just made. */
  startEditing?: boolean;
}

/** The form's fields as a definition, or what is wrong with them. */
export function readWidgetForm(
  id: string,
  fields: { title: string; tool: string; args: string; html: string }
): { widget: WidgetDefinition } | { error: string } {
  let args: unknown;
  try {
    args = fields.args.trim() ? JSON.parse(fields.args) : {};
  } catch (error) {
    return { error: `Arguments are not JSON: ${error instanceof Error ? error.message : String(error)}` };
  }
  if (typeof args !== "object" || args === null || Array.isArray(args)) {
    return { error: 'Arguments must be a JSON object, such as {"limit": 10}.' };
  }
  const parsed = WidgetDefinitionSchema.safeParse({ id, title: fields.title, tool: fields.tool, args, html: fields.html });
  if (!parsed.success) {
    return {
      error: parsed.error.issues
        .map((issue) => `${issue.path.join(".")}: ${issue.message}`)
        .join("; "),
    };
  }
  return { widget: parsed.data };
}

export function WidgetCard({
  widget,
  tools,
  openLink,
  refreshKey,
  onSave,
  onRemove,
  onReset,
  startEditing = false,
}: WidgetCardProps) {
  const view = useMemo(() => assembleWidgetView(widget.html), [widget.html]);
  const args = JSON.stringify(widget.args);
  const toolCall = useMemo(
    () => ({ name: widget.tool, arguments: JSON.parse(args) as Record<string, unknown> }),
    [widget.tool, args]
  );

  // What the view did and what broke in it, about this version only.
  const [log, setLog] = useState<AppLogEntry[]>([]);
  const [showLog, setShowLog] = useState(false);
  useEffect(() => setLog([]), [widget.html, widget.tool, args]);
  const onEvent = (event: AppLogEvent) =>
    setLog((entries) => pushAppLog(entries, inAuthorLines(event, view.firstLine)));
  const problems = appLogProblems(log);

  const [editing, setEditing] = useState(startEditing);
  const [fields, setFields] = useState({ title: "", tool: "", args: "", html: "" });
  const [formError, setFormError] = useState<string | null>(null);
  const edit = () => {
    setFields({
      title: widget.title,
      tool: widget.tool,
      args: JSON.stringify(widget.args, null, 2),
      html: widget.html,
    });
    setFormError(null);
    setEditing(true);
  };
  // Opened already for a new widget: fill the form once.
  useEffect(() => {
    if (startEditing) edit();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const save = () => {
    const result = readWidgetForm(widget.id, fields);
    if ("error" in result) {
      setFormError(result.error);
      return;
    }
    onSave(result.widget);
    setEditing(false);
  };

  return (
    <section
      data-widget={widget.id}
      className="rounded-xl border border-border bg-card text-card-foreground"
    >
      <header className="flex items-center gap-2 px-4 py-3">
        <h2 className="min-w-0 flex-1 truncate font-serif text-lg font-light tracking-wide text-slate-100">
          {widget.title}
        </h2>
        {problems.length > 0 && (
          <Button
            variant="ghost"
            size="sm"
            className="text-amber-400 hover:text-amber-300"
            onClick={() => setShowLog((shown) => !shown)}
          >
            <AlertTriangle className="size-4" />
            {problems.length === 1 ? "1 problem" : `${problems.length} problems`}
          </Button>
        )}
        <Button variant="ghost" size="icon" title="Edit widget" aria-label="Edit widget" onClick={edit}>
          <Pencil className="size-4" />
        </Button>
        {widget.origin === "changed" && (
          <Button
            variant="ghost"
            size="icon"
            title="Reset to the built-in"
            aria-label="Reset to the built-in"
            onClick={() => onReset(widget.id)}
          >
            <RotateCcw className="size-4" />
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon"
          title={widget.origin === "own" ? "Delete widget" : "Remove widget"}
          aria-label={widget.origin === "own" ? "Delete widget" : "Remove widget"}
          onClick={() => onRemove(widget.id)}
        >
          <Trash2 className="size-4" />
        </Button>
      </header>

      {editing && (
        <div className="space-y-3 border-t border-border px-4 py-4">
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <Label htmlFor={`${widget.id}-title`}>Title</Label>
              <Input
                id={`${widget.id}-title`}
                value={fields.title}
                onChange={(event) => setFields({ ...fields, title: event.target.value })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor={`${widget.id}-tool`}>Data</Label>
              <select
                id={`${widget.id}-tool`}
                className="h-9 w-full rounded-md border border-input bg-input/30 px-3 text-sm"
                value={fields.tool}
                onChange={(event) => setFields({ ...fields, tool: event.target.value })}
              >
                {(Object.keys(WIDGET_TOOLS) as WidgetToolName[]).map((name) => (
                  <option key={name} value={name}>
                    {name}: {WIDGET_TOOLS[name]}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor={`${widget.id}-args`}>Arguments (JSON)</Label>
            <Textarea
              id={`${widget.id}-args`}
              className="font-mono md:text-xs"
              spellCheck={false}
              value={fields.args}
              onChange={(event) => setFields({ ...fields, args: event.target.value })}
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor={`${widget.id}-html`}>HTML</Label>
            <Textarea
              id={`${widget.id}-html`}
              className="max-h-96 min-h-40 font-mono md:text-xs"
              spellCheck={false}
              value={fields.html}
              onChange={(event) => setFields({ ...fields, html: event.target.value })}
            />
            <p className="text-xs text-muted-foreground">
              Your own style, markup and script. The script gets{" "}
              <code>astra.onData(handler)</code>, <code>astra.call(tool, args)</code> and{" "}
              <code>astra.openImage(id)</code>. It runs with no network and cannot reach the app.
            </p>
          </div>
          {formError && (
            <p role="alert" className="text-sm text-red-400">
              {formError}
            </p>
          )}
          <div className="flex gap-2">
            <Button size="sm" onClick={save}>
              Save
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setEditing(false)}>
              Cancel
            </Button>
          </div>
        </div>
      )}

      {showLog && problems.length > 0 && (
        <ul className="space-y-1 border-t border-border px-4 py-3 font-mono text-xs text-amber-200/90">
          {problems.map((entry, index) => (
            <li key={`${entry.at}-${index}`}>
              <span className="text-muted-foreground">{entry.kind}</span> {entry.text}
            </li>
          ))}
        </ul>
      )}

      <div className="border-t border-border p-2">
        <McpAppFrame
          html={view.document}
          toolCall={toolCall}
          tools={tools}
          title={widget.title}
          openLink={openLink}
          refreshKey={refreshKey}
          onEvent={onEvent}
          hostInfo={ASTRA_HOST_INFO}
          platform={isTauri() ? "desktop" : "web"}
          theme={ASTRA_FRAME_THEME}
          style={{ border: "none", background: "transparent" }}
        />
      </div>
    </section>
  );
}

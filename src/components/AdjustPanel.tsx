/**
 * The viewer's one place for changing how an image's picture looks. The
 * tools that each had a button on the toolbar (refine, attach, crop,
 * stretch, process) are rows here, in the order the work is done, each
 * with a line saying what it is for.
 *
 * The panel only lays the rows out: each row's control is the page's own,
 * with the page's rules for when it applies.
 */

import type { ReactNode } from "react";
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";

interface PanelProps {
  /** Layout classes from the page (where the panel sits in its grid, and
   *  whether it is hidden: the page keeps it mounted so a row's own
   *  polling goes on while the panel is closed). */
  className?: string;
  onClose: () => void;
  children: ReactNode;
}

export function AdjustPanel({ className, onClose, children }: PanelProps) {
  return (
    <Card
      className={`bg-slate-800/50 ${className ?? ""}`}
      data-testid="adjust-panel"
    >
      <CardHeader>
        <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100">
          Adjust
        </CardTitle>
        <CardAction>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={onClose}
            aria-label="Close Adjust"
            title="Close"
          >
            <X className="w-4 h-4" />
          </Button>
        </CardAction>
      </CardHeader>
      <CardContent className="divide-y divide-border">{children}</CardContent>
    </Card>
  );
}

interface RowProps {
  title: string;
  /** What the tool is for, in a line. */
  hint: string;
  children: ReactNode;
}

/** One tool: its name, what it is for, and its control underneath. */
export function AdjustRow({ title, hint, children }: RowProps) {
  return (
    <section className="py-3 first:pt-0 last:pb-0" aria-label={title}>
      <h3 className="text-sm font-medium text-slate-100">{title}</h3>
      <p className="text-xs text-muted-foreground">{hint}</p>
      <div className="mt-2 flex flex-wrap items-center gap-2">{children}</div>
    </section>
  );
}

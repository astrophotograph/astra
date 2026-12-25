/**
 * The crop tool of the image page: a rectangle dragged over the picture
 * (`CropOverlay`) and the bar that says what it selects and applies it
 * (`CropBar`).
 *
 * The overlay covers the picture exactly and knows nothing about pixels:
 * its selection is in fractions of the picture (`@/lib/crop`). The page
 * owns the selection and turns it into frame pixels.
 */

import { useCallback, useEffect, useRef } from "react";
import { Crop, Loader2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  HANDLES,
  dragSelection,
  type CropRect,
  type Handle,
  type Selection,
} from "@/lib/crop";

interface CropOverlayProps {
  selection: Selection;
  onChange: (selection: Selection) => void;
  /** The shortest the selection's sides may get, as fractions. */
  min: { x: number; y: number };
  disabled?: boolean;
}

const CURSOR: Record<Handle, string> = {
  move: "cursor-move",
  n: "cursor-ns-resize",
  s: "cursor-ns-resize",
  e: "cursor-ew-resize",
  w: "cursor-ew-resize",
  ne: "cursor-nesw-resize",
  sw: "cursor-nesw-resize",
  nw: "cursor-nwse-resize",
  se: "cursor-nwse-resize",
};

/** Where a handle sits: just inside the selection's border, so the ones
 *  of a selection that reaches the picture's edge are not cut off by it.
 *  Tailwind classes for the handle's box and for the mark within it. */
function handlePlace(handle: Exclude<Handle, "move">): string {
  const x = handle.includes("w")
    ? "left-0 justify-start"
    : handle.includes("e")
      ? "right-0 justify-end"
      : "left-1/2 -translate-x-1/2 justify-center";
  const y = handle.includes("n")
    ? "top-0 items-start"
    : handle.includes("s")
      ? "bottom-0 items-end"
      : "top-1/2 -translate-y-1/2 items-center";
  return `${x} ${y}`;
}

const percent = (fraction: number) => `${fraction * 100}%`;

/** The selection rectangle over the picture: dimmed outside, eight
 *  handles, and the inside drags the whole of it. Fill its parent, which
 *  must be the picture's own box. */
export function CropOverlay({
  selection,
  onChange,
  min,
  disabled,
}: CropOverlayProps) {
  const root = useRef<HTMLDivElement>(null);
  // The drag in progress: what was taken hold of, where, and the
  // selection as it was then (a drag is always measured from its start)
  const drag = useRef<{
    handle: Handle;
    x: number;
    y: number;
    start: Selection;
  } | null>(null);
  const latest = useRef({ onChange, min });
  latest.current = { onChange, min };

  const onMove = useCallback((event: PointerEvent | MouseEvent) => {
    const held = drag.current;
    const box = root.current?.getBoundingClientRect();
    if (!held || !box || box.width <= 0 || box.height <= 0) return;
    latest.current.onChange(
      dragSelection(
        held.start,
        held.handle,
        (event.clientX - held.x) / box.width,
        (event.clientY - held.y) / box.height,
        latest.current.min,
      ),
    );
  }, []);

  const onUp = useCallback(() => {
    drag.current = null;
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", onUp);
    window.removeEventListener("pointercancel", onUp);
  }, [onMove]);

  useEffect(() => onUp, [onUp]);

  const begin = (handle: Handle) => (event: React.PointerEvent) => {
    if (disabled) return;
    // Not a pan of the picture, not a text selection
    event.preventDefault();
    event.stopPropagation();
    drag.current = {
      handle,
      x: event.clientX,
      y: event.clientY,
      start: selection,
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  };

  const { left, top, right, bottom } = selection;
  const shade = "absolute bg-black/60";
  return (
    <div
      ref={root}
      data-testid="crop-overlay"
      className="absolute inset-0 z-20 touch-none select-none"
      onMouseDown={(event) => event.stopPropagation()}
    >
      {/* What is cut away, in four pieces around the selection */}
      <div
        className={shade}
        style={{ left: 0, top: 0, right: 0, height: percent(top) }}
      />
      <div
        className={shade}
        style={{ left: 0, bottom: 0, right: 0, height: percent(1 - bottom) }}
      />
      <div
        className={shade}
        style={{
          left: 0,
          top: percent(top),
          width: percent(left),
          height: percent(bottom - top),
        }}
      />
      <div
        className={shade}
        style={{
          right: 0,
          top: percent(top),
          width: percent(1 - right),
          height: percent(bottom - top),
        }}
      />
      <div
        data-testid="crop-selection"
        className={`absolute border border-white/90 shadow-[0_0_0_1px_rgba(0,0,0,0.6)] ${CURSOR.move}`}
        style={{
          left: percent(left),
          top: percent(top),
          width: percent(right - left),
          height: percent(bottom - top),
        }}
        onPointerDown={begin("move")}
      >
        {HANDLES.map((handle) => (
          <div
            key={handle}
            data-testid={`crop-handle-${handle}`}
            // A target larger than the mark, so it can be caught by a finger
            className={`absolute w-6 h-6 flex ${handlePlace(handle)} ${CURSOR[handle]}`}
            onPointerDown={begin(handle)}
          >
            <div className="w-2.5 h-2.5 bg-white border border-slate-900 rounded-sm" />
          </div>
        ))}
      </div>
    </div>
  );
}

interface CropBarProps {
  /** What the selection is in frame pixels. */
  rect: CropRect;
  /** The size of the whole frame. */
  frame: { width: number; height: number };
  /** Whether the image has a crop now (so it can be removed). */
  hasCrop: boolean;
  /** Whether the selection differs from what the picture shows. */
  changed: boolean;
  busy: boolean;
  error: string | null;
  onApply: () => void;
  onRemove: () => void;
  onCancel: () => void;
}

/** What the selection keeps, and the three things to do with it. Enter
 *  applies and Escape cancels, wherever the focus is. */
export function CropBar({
  rect,
  frame,
  hasCrop,
  changed,
  busy,
  error,
  onApply,
  onRemove,
  onCancel,
}: CropBarProps) {
  const latest = useRef({ onApply, onCancel, busy, changed });
  latest.current = { onApply, onCancel, busy, changed };
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const now = latest.current;
      if (now.busy) return;
      if (event.key === "Escape") {
        event.preventDefault();
        now.onCancel();
      } else if (event.key === "Enter" && now.changed) {
        event.preventDefault();
        now.onApply();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <div
      className="mb-2 flex flex-wrap items-center gap-x-3 gap-y-2 rounded-lg border border-border bg-card px-3 py-2 text-sm"
      data-testid="crop-bar"
    >
      <Crop className="w-4 h-4 text-muted-foreground" aria-hidden />
      <span>
        Keep{" "}
        <span className="font-medium tabular-nums" data-testid="crop-size">
          {rect.w} × {rect.h}
        </span>{" "}
        <span className="text-muted-foreground">
          of {frame.width} × {frame.height} px
        </span>
      </span>
      <span className="text-muted-foreground">
        Drag the edges or corners of the picture.
      </span>
      <div className="ml-auto flex items-center gap-2">
        {busy && (
          <span className="flex items-center gap-1 text-muted-foreground">
            <Loader2 className="w-4 h-4 animate-spin" aria-hidden />
            Drawing the picture again...
          </span>
        )}
        {hasCrop && (
          <Button
            variant="outline"
            size="sm"
            onClick={onRemove}
            disabled={busy}
          >
            Remove crop
          </Button>
        )}
        <Button variant="outline" size="sm" onClick={onCancel} disabled={busy}>
          Cancel
        </Button>
        <Button size="sm" onClick={onApply} disabled={busy || !changed}>
          Apply crop
        </Button>
      </div>
      {error && (
        <p role="alert" className="basis-full text-sm text-red-400">
          {error}
        </p>
      )}
    </div>
  );
}

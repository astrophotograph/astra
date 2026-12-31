/**
 * Two versions of an image's picture, compared in place
 * (`@/lib/versions`). Three ways of looking:
 *
 * - Flip: one picture on screen; holding Space (or the Hold button) shows
 *   the other, letting go goes back. The eye sees a change best in place.
 * - Split: both in place, a divider dragged left and right.
 * - Side by side: two panes.
 *
 * Zoom and pan are shared by both pictures in every mode. Two versions
 * with different crops are placed by their crop rectangles in the frame,
 * so a star stays where it is. When zoomed past the previews' own pixels
 * the full-size pictures are fetched, where both versions have one.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { Size } from "@/lib/crop";
import {
  placeTwo,
  versionTitle,
  type Placement,
  type Version,
} from "@/lib/versions";

type Mode = "flip" | "split" | "side";
type Side = "a" | "b";

const MODES: { value: Mode; label: string }[] = [
  { value: "flip", label: "Flip" },
  { value: "split", label: "Split" },
  { value: "side", label: "Side by side" },
];

const MAX_ZOOM = 16;

interface Props {
  /** Every version that can be shown, for the two pickers. */
  versions: Version[];
  a: Version;
  b: Version;
  /** The size of the original's frame, to place a crop in it. */
  frame: Size | null;
  onChange: (a: Version, b: Version) => void;
  onMakeDefault: (version: Version) => unknown;
  onClose: () => void;
}

const percent = (n: number) => `${n * 100}%`;

function placed(p: Placement): React.CSSProperties {
  return {
    left: percent(p.left),
    top: percent(p.top),
    width: percent(p.width),
    height: percent(p.height),
  };
}

/** The picture of a version: its preview, and its full-size picture once
 *  that is wanted and has loaded. */
function usePicture(version: Version, wantFull: boolean): string {
  const [full, setFull] = useState<string | null>(null);
  const url = version.full_url ?? null;
  useEffect(() => {
    setFull(null);
    if (!wantFull || !url) return;
    let live = true;
    const loader = new window.Image();
    loader.onload = () => live && setFull(url);
    loader.src = url;
    return () => {
      live = false;
    };
  }, [wantFull, url]);
  return full ?? version.preview_url ?? "";
}

export function VersionCompare({
  versions,
  a,
  b,
  frame,
  onChange,
  onMakeDefault,
  onClose,
}: Props) {
  const [mode, setMode] = useState<Mode>("flip");
  const [flipped, setFlipped] = useState(false);
  const [split, setSplit] = useState(0.5);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [area, setArea] = useState<Size>({ width: 0, height: 0 });
  const [natural, setNatural] = useState<Size | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const drag = useRef<{
    x: number;
    y: number;
    pan: { x: number; y: number };
  } | null>(null);
  const dividing = useRef(false);

  const layout = useMemo(
    () => placeTwo(frame, a.crop, b.crop),
    [frame, a.crop, b.crop],
  );
  // Without a known frame the box takes the first picture's shape
  const aspect =
    layout.aspect ?? (natural ? natural.width / natural.height : 1.5);

  // The size of the area the pictures have, kept up with the window
  useEffect(() => {
    const element = stage.current;
    if (!element) return;
    const measure = () =>
      setArea({ width: element.clientWidth, height: element.clientHeight });
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [mode]);

  // The box that holds both pictures, fitted into a pane
  const panes = mode === "side" ? 2 : 1;
  const pane = { width: area.width / panes, height: area.height };
  const box =
    pane.width / Math.max(pane.height, 1) > aspect
      ? { width: pane.height * aspect, height: pane.height }
      : { width: pane.width, height: pane.width / aspect };

  // Past the previews' own pixels: the full-size pictures, when both have one
  const previewWidth = natural?.width ?? 1920;
  const shownWidth =
    box.width * zoom * Math.max(layout.a.width, layout.b.width);
  const wantFull =
    !!a.full_url && !!b.full_url && shownWidth > previewWidth * 1.1;
  const pictureA = usePicture(a, wantFull);
  const pictureB = usePicture(b, wantFull);

  const reset = useCallback(() => {
    setZoom(1);
    setPan({ x: 0, y: 0 });
  }, []);

  // Space held shows the other picture; Escape leaves
  useEffect(() => {
    const typing = (e: KeyboardEvent) =>
      e.target instanceof HTMLElement &&
      ["INPUT", "TEXTAREA", "SELECT"].includes(e.target.tagName);
    const down = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      } else if (e.key === " " && !typing(e)) {
        e.preventDefault();
        setFlipped(true);
      }
    };
    const up = (e: KeyboardEvent) => {
      if (e.key === " ") setFlipped(false);
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
    };
  }, [onClose]);

  const onWheel = (e: React.WheelEvent) => {
    const next = Math.min(
      MAX_ZOOM,
      Math.max(1, zoom * (e.deltaY < 0 ? 1.2 : 1 / 1.2)),
    );
    setZoom(next);
    if (next === 1) setPan({ x: 0, y: 0 });
  };
  const onPointerDown = (e: React.PointerEvent) => {
    if (dividing.current) return;
    drag.current = { x: e.clientX, y: e.clientY, pan };
  };
  const onPointerMove = (e: React.PointerEvent) => {
    if (dividing.current && stage.current) {
      const rect = stage.current.getBoundingClientRect();
      // The divider is a place in the box, which zoom and pan move
      const boxLeft =
        rect.left + rect.width / 2 + pan.x - (box.width * zoom) / 2;
      setSplit(
        Math.min(1, Math.max(0, (e.clientX - boxLeft) / (box.width * zoom))),
      );
      return;
    }
    if (!drag.current || zoom === 1) return;
    setPan({
      x: drag.current.pan.x + e.clientX - drag.current.x,
      y: drag.current.pan.y + e.clientY - drag.current.y,
    });
  };
  const onPointerUp = () => {
    drag.current = null;
    dividing.current = false;
  };

  const onScreen: Side = flipped ? "b" : "a";
  const sides = {
    a: { version: a, src: pictureA, at: layout.a },
    b: { version: b, src: pictureB, at: layout.b },
  };

  /** One picture in the shared box. */
  const picture = (side: Side, style: React.CSSProperties = {}) => (
    <img
      key={side}
      src={sides[side].src}
      alt={versionTitle(sides[side].version)}
      data-side={side}
      draggable={false}
      className="absolute max-w-none select-none"
      style={{ ...placed(sides[side].at), ...style }}
      onLoad={(e) => {
        if (side === "a" && !natural && !wantFull) {
          setNatural({
            width: e.currentTarget.naturalWidth,
            height: e.currentTarget.naturalHeight,
          });
        }
      }}
    />
  );

  /** The shared box, zoomed and panned, holding what a mode puts in it. */
  const boxOf = (children: React.ReactNode, key?: string) => (
    <div
      key={key}
      className="relative flex h-full flex-1 items-center justify-center overflow-hidden"
    >
      <div
        className="relative shrink-0"
        style={{
          width: box.width,
          height: box.height,
          transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
        }}
      >
        {children}
      </div>
    </div>
  );

  const label = (side: Side, corner: string) => (
    <span
      className={`pointer-events-none absolute ${corner} z-20 rounded bg-black/70 px-2 py-1 text-xs text-slate-100`}
      data-testid={`label-${side}`}
    >
      {side.toUpperCase()}: {versionTitle(sides[side].version)}
    </span>
  );

  const picker = (side: Side) => {
    const [mine, other] = side === "a" ? [a, b] : [b, a];
    return (
      <label className="flex items-center gap-1.5 text-xs text-slate-300">
        <span className="font-medium text-slate-100">{side.toUpperCase()}</span>
        <select
          aria-label={`Version ${side.toUpperCase()}`}
          className="h-7 max-w-44 rounded border border-border bg-slate-900 px-1.5 text-xs text-slate-100"
          value={mine.id}
          onChange={(e) => {
            const chosen = versions.find((v) => v.id === e.target.value);
            if (!chosen) return;
            // Choosing the other side's version swaps the two
            const rest = chosen.id === other.id ? mine : other;
            onChange(
              side === "a" ? chosen : rest,
              side === "a" ? rest : chosen,
            );
          }}
        >
          {versions
            .filter((v) => !v.stale)
            .map((v) => (
              <option key={v.id} value={v.id}>
                {versionTitle(v)}
                {v.is_default ? " (default)" : ""}
              </option>
            ))}
        </select>
      </label>
    );
  };

  return (
    <div
      className="fixed inset-0 z-50 flex flex-col bg-black"
      role="dialog"
      aria-modal="true"
      aria-label="Compare versions"
    >
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-border bg-slate-900 px-3 py-2">
        {picker("a")}
        {picker("b")}
        <div
          className="inline-flex rounded-md"
          role="group"
          aria-label="How to compare"
        >
          {MODES.map((m, i) => (
            <Button
              key={m.value}
              size="sm"
              variant={mode === m.value ? "default" : "outline"}
              className={`h-7 px-2 text-xs ${i > 0 ? "rounded-l-none border-l-0" : ""} ${
                i < MODES.length - 1 ? "rounded-r-none" : ""
              }`}
              aria-pressed={mode === m.value}
              onClick={() => setMode(m.value)}
            >
              {m.label}
            </Button>
          ))}
        </div>
        {mode === "flip" && (
          <Button
            size="sm"
            variant="outline"
            className="h-7 px-2 text-xs"
            title="Hold to see the other picture (or hold Space)"
            onPointerDown={() => setFlipped(true)}
            onPointerUp={() => setFlipped(false)}
            onPointerLeave={() => setFlipped(false)}
          >
            Hold for {flipped ? "A" : "B"}
          </Button>
        )}
        {zoom > 1 && (
          <Button
            size="sm"
            variant="outline"
            className="h-7 px-2 text-xs"
            onClick={reset}
          >
            {Math.round(zoom * 100)}% · Reset
          </Button>
        )}
        <span className="flex-1" />
        {[a, b].map((version, i) => (
          <Button
            key={version.id}
            size="sm"
            variant="outline"
            className="h-7 px-2 text-xs"
            disabled={version.is_default}
            onClick={() => onMakeDefault(version)}
            title={
              version.is_default
                ? "This is the default already"
                : "Make this the picture everyone sees"
            }
          >
            Make {i === 0 ? "A" : "B"} default
          </Button>
        ))}
        <Button
          size="sm"
          variant="ghost"
          className="h-7 w-7 p-0"
          onClick={onClose}
          aria-label="Close compare"
          title="Close (Esc)"
        >
          <X className="h-4 w-4" />
        </Button>
      </div>

      <div
        ref={stage}
        className="relative flex min-h-0 flex-1 touch-none"
        style={{ cursor: zoom > 1 ? "grab" : "default" }}
        data-testid="compare-stage"
        onWheel={onWheel}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerLeave={onPointerUp}
      >
        {mode === "flip" && (
          <>
            {boxOf(
              (["a", "b"] as const).map((side) =>
                picture(side, {
                  // The other one stays loaded underneath; where only it
                  // covers the frame it shows through, dimmed
                  opacity: side === onScreen ? 1 : layout.same ? 0 : 0.25,
                  zIndex: side === onScreen ? 10 : 0,
                }),
              ),
            )}
            {label(onScreen, "left-3 top-3")}
          </>
        )}
        {mode === "split" && (
          <>
            {boxOf(
              <>
                <div
                  className="absolute inset-0"
                  style={{ clipPath: `inset(0 ${percent(1 - split)} 0 0)` }}
                >
                  {picture("a")}
                </div>
                <div
                  className="absolute inset-0"
                  style={{ clipPath: `inset(0 0 0 ${percent(split)})` }}
                >
                  {picture("b")}
                </div>
                <div
                  role="slider"
                  aria-label="Divider between A and B"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={Math.round(split * 100)}
                  tabIndex={0}
                  className="absolute inset-y-0 z-20 -ml-2 w-4 cursor-ew-resize"
                  style={{ left: percent(split) }}
                  onPointerDown={(e) => {
                    e.stopPropagation();
                    dividing.current = true;
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "ArrowLeft")
                      setSplit((s) => Math.max(0, s - 0.02));
                    if (e.key === "ArrowRight")
                      setSplit((s) => Math.min(1, s + 0.02));
                  }}
                >
                  <div className="mx-auto h-full w-px bg-white/80" />
                </div>
              </>,
            )}
            {label("a", "left-3 top-3")}
            {label("b", "right-3 top-3")}
          </>
        )}
        {mode === "side" && (
          <>
            {boxOf(picture("a"), "a")}
            <div className="w-px bg-border" />
            {boxOf(picture("b"), "b")}
            {label("a", "left-3 top-3")}
            {label("b", "right-3 top-3")}
          </>
        )}
      </div>
    </div>
  );
}

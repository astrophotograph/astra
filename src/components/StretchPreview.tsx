/**
 * Live GPU stretch editor: a WebGL2 canvas, the stretch sliders and curves.
 *
 * Fetches the pre-stretch float payload once (`get_stretch_data`); after
 * that every slider move or curve drag redraws on the GPU, with no Rust
 * round-trip until Apply. The drawing, the linked solver and the curve
 * editor are the stretchinator library's; the state and its transitions
 * are `@/lib/stretch/view-state`.
 *
 * Two modes: **linked** (background and sigma solve one stretch for all
 * channels) and **per channel** (each channel has its own black, white and
 * midtone). Curves, per channel and for the whole picture, work in both.
 *
 * Apply hands the caller a `StretchApply`. With a linked stretch and no
 * curves that is the four slider values, as it always was; otherwise it
 * also carries the view, and the pipeline applies that view at full
 * resolution with the same arithmetic the shader used here.
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { Check, History, Link2, Loader2, Unlink2, X, Zap } from "lucide-react";
import { parseDisplayPayload, type DisplayPayload } from "stretchinator";
import {
  CurveEditor,
  planesFromPayload,
  StretchCanvas,
} from "stretchinator/react";

import { Button } from "@/components/ui/button";
import { Slider } from "@/components/ui/slider";
import { Switch } from "@/components/ui/switch";
import { imageApi } from "@/lib/tauri/commands";
import {
  defaultList,
  recipeFromList,
  rows,
  type StepList,
  type StepRow,
} from "@/lib/recipe/step-list";
import {
  applyRequest,
  autoChannel,
  hasCurves,
  isIdentity,
  resetCurves,
  setChannel,
  setColour,
  setLinked,
  setLinkedParams,
  setMaster,
  solverFor,
  startState,
  stretchedHistogram32,
  type LiveState,
  type StretchApply,
} from "@/lib/stretch/view-state";

interface StretchPreviewProps {
  imageId: string;
  initialBgPercent: number;
  initialSigma: number;
  /** The image's last live stretch, when it has one (`stretchStart`). The
   *  editor then opens on it: `initialBgPercent`/`initialSigma` carry its
   *  first two numbers and this carries the colour ones, which otherwise
   *  come from the payload header's pipeline defaults, and the view when
   *  that run had curves or a stretch per channel. `complete: false` means
   *  that run had steps this editor does not show. */
  lastUsed?: {
    greenRemoval: number;
    saturation: number;
    complete: boolean;
    view?: unknown;
    /** Whether that run removed the background gradient; absent means yes. */
    gradient?: boolean;
    /** That run's contrast; absent or 1 means none. */
    contrast?: number;
  };
  /** Web: the recipe's steps the editor carries around its own (colour
   *  calibration, noise reduction, a switched-off step...). With it the
   *  editor lists the run's steps and Apply sends the run as a recipe;
   *  without it (desktop) the editor is its sliders alone. */
  steps?: StepList;
  /** What "Use defaults" goes back to when the editor opened on `lastUsed`. */
  defaults?: { bgPercent: number; sigma: number };
  /** Apply is running (disables controls, shows spinner). */
  isApplying: boolean;
  onApply: (request: StretchApply) => void;
  onCancel: () => void;
  /** Payload fetch or WebGL2 setup failed — caller falls back to presets. */
  onUnavailable: (reason: string) => void;
}

/** Which curve the curve editor shows: the whole picture's or a channel's. */
type Selected = "master" | string;

const STROKES: Record<string, string> = {
  master: "#e5e7eb",
  L: "#e5e7eb",
  R: "#f87171",
  G: "#4ade80",
  B: "#60a5fa",
};

export function StretchPreview({
  imageId,
  initialBgPercent,
  initialSigma,
  lastUsed,
  steps,
  defaults,
  isApplying,
  onApply,
  onCancel,
  onUnavailable,
}: StretchPreviewProps) {
  const [payload, setPayload] = useState<DisplayPayload | null>(null);
  const [state, setState] = useState<LiveState | null>(null);
  const [selected, setSelected] = useState<Selected>("master");
  // Whether the editor still shows the last run (until "Use defaults")
  const [fromLast, setFromLast] = useState(!!lastUsed);
  // Background gradient removal. It happens before the stretch, in the
  // payload's own pixels, so changing it fetches another payload
  const [gradient, setGradient] = useState(lastUsed?.gradient ?? true);
  // Contrast is not in the view: the canvas draws it last, around the
  // picture's mean, and Apply sends it as a step after everything else
  const [contrast, setContrast] = useState(lastUsed?.contrast ?? 1);
  // The steps carried around the editor's own; null on the desktop
  const [list, setList] = useState<StepList | null>(steps ?? null);
  // The editor as it stands, for carrying over a payload change
  // The image whose payload the editor has shown: a later fetch for the
  // same image is the gradient switch, not a fresh start
  const loadedRef = useRef<string | null>(null);
  const stateRef = useRef<LiveState | null>(null);
  stateRef.current = state ?? stateRef.current;

  // Read once, when the payload arrives; later changes of these props must
  // not refetch or reset the editor
  const startRef = useRef({ initialBgPercent, initialSigma, lastUsed });
  const onUnavailableRef = useRef(onUnavailable);
  onUnavailableRef.current = onUnavailable;

  const solver = useMemo(
    () => (payload ? solverFor(payload) : null),
    [payload],
  );
  const planes = useMemo(
    () => (payload ? planesFromPayload(payload, imageId) : {}),
    [payload, imageId],
  );
  const isColor = (payload?.channels ?? 1) > 1;
  const isLoading = !payload || !state || !solver;
  const disabled = isLoading || isApplying;

  useEffect(() => {
    let cancelled = false;
    setPayload(null);
    setState(null);
    imageApi
      .getStretchData(imageId, undefined, gradient)
      .then((buf) => {
        if (cancelled) return;
        const parsed = parseDisplayPayload(buf);
        const start = startRef.current;
        const current = stateRef.current;
        if (current && loadedRef.current === imageId) {
          // The gradient switch changed: same sliders and curves over the
          // new pixels. A linked stretch is solved again, because the
          // channels' statistics moved
          setState(
            startState(solverFor(parsed), {
              bgPercent: current.bgPercent,
              sigma: current.sigma,
              greenRemoval: current.view.greenRemoval,
              saturation: current.view.saturation,
              view: current.view,
            }),
          );
        } else {
          // The colour sliders open on the last run when there was one, and
          // on the header's pipeline defaults otherwise
          const colour = start.lastUsed ?? parsed;
          setState(
            startState(solverFor(parsed), {
              bgPercent: start.initialBgPercent,
              sigma: start.initialSigma,
              greenRemoval: colour.greenRemoval,
              saturation: colour.saturation,
              view: start.lastUsed?.view,
            }),
          );
        }
        loadedRef.current = imageId;
        setPayload(parsed);
      })
      .catch((err) => {
        if (!cancelled) onUnavailableRef.current(String(err));
      });
    return () => {
      cancelled = true;
    };
  }, [imageId, gradient]);

  const channel =
    selected === "master"
      ? null
      : (state?.view.channels.find((ch) => ch.id === selected) ?? null);

  // The selected channel's histogram after its stretch, behind its curve
  const histogram = useMemo(() => {
    if (!payload || !channel) return null;
    const index = state!.view.channels.findIndex((ch) => ch.id === channel.id);
    const plane = payload.planes[index];
    if (!(plane instanceof Float32Array)) return null;
    return stretchedHistogram32(plane, channel);
    // Only the numbers that shape the histogram, not the curve being dragged
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [payload, channel?.id, channel?.black, channel?.white, channel?.mid]);

  const update = (change: (s: LiveState) => LiveState) =>
    setState((s) => (s ? change(s) : s));

  const handleDefaults = () => {
    if (!payload || !solver) return;
    setState(
      startState(solver, {
        bgPercent: defaults?.bgPercent ?? initialBgPercent,
        sigma: defaults?.sigma ?? initialSigma,
        greenRemoval: payload.greenRemoval,
        saturation: payload.saturation,
      }),
    );
    setSelected("master");
    setFromLast(false);
    setGradient(true);
    setContrast(1);
    // The defaults are the editor's own recipe: nothing carried
    setList((current) => (current ? defaultList() : null));
  };

  const view = state?.view;
  const linked = view?.linked ?? true;
  const curve = channel ? channel.curve : (view?.master ?? null);
  const tabs: { id: Selected; label: string }[] = isColor
    ? [
        { id: "master", label: "RGB" },
        ...(view?.channels ?? []).map((ch) => ({ id: ch.id, label: ch.id })),
      ]
    : [];
  const marked = (id: Selected) =>
    !!view &&
    (id === "master"
      ? !isIdentity(view.master)
      : !isIdentity(view.channels.find((ch) => ch.id === id)?.curve ?? []));

  return (
    <div className="space-y-2">
      <div className="rounded-lg overflow-hidden bg-muted relative">
        <div className="absolute top-2 left-2 z-10 flex items-center gap-1 bg-slate-900/80 border border-border text-slate-100 text-xs px-2 h-7 rounded">
          <Zap className="w-3.5 h-3.5 text-amber-400" />
          Live stretch
        </div>
        {isLoading ? (
          <div className="flex flex-col items-center justify-center gap-3 aspect-video">
            <Loader2 className="w-8 h-8 animate-spin text-indigo-400" />
            <p className="text-sm text-muted-foreground">Loading FITS data…</p>
          </div>
        ) : (
          // The box has the image's shape, capped at 70vh so a portrait
          // frame can't push the controls below the fold; the canvas
          // letterboxes inside it instead of distorting
          <StretchCanvas
            view={state.view}
            planes={planes}
            contrast={contrast}
            onError={(message) => onUnavailableRef.current(message)}
            className="w-full max-h-[70vh]"
            style={{ aspectRatio: `${payload.width} / ${payload.height}` }}
          />
        )}
      </div>

      {fromLast && lastUsed && (
        <div className="flex items-center gap-2 text-xs text-muted-foreground px-1">
          <History className="w-3.5 h-3.5 shrink-0" />
          <span>
            Opened on this image's last stretch.
            {!lastUsed.complete &&
              !list &&
              " That run also had steps this editor doesn't show; Apply replaces them."}
          </span>
          <Button
            variant="link"
            size="sm"
            className="h-auto p-0 text-xs"
            onClick={handleDefaults}
            disabled={disabled}
          >
            Use defaults
          </Button>
        </div>
      )}

      <div className="rounded-lg border border-border bg-card px-4 py-3 flex flex-wrap gap-x-6 gap-y-4">
        {/* Curves */}
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-1 h-7">
            {tabs.map((tab) => (
              <Button
                key={tab.id}
                variant={selected === tab.id ? "secondary" : "ghost"}
                size="sm"
                className="h-7 px-2 text-xs"
                style={{
                  color: tab.id === "master" ? undefined : STROKES[tab.id],
                }}
                onClick={() => setSelected(tab.id)}
                disabled={disabled}
                aria-pressed={selected === tab.id}
              >
                {tab.label}
                {marked(tab.id) && <span aria-label="has a curve">•</span>}
              </Button>
            ))}
            {!isColor && (
              <span className="text-xs text-muted-foreground">Curve</span>
            )}
          </div>
          {curve && (
            <div className={disabled ? "pointer-events-none opacity-60" : ""}>
              <CurveEditor
                points={curve}
                onChange={(points) =>
                  update((s) =>
                    channel
                      ? setChannel(s, channel.id, { curve: points })
                      : setMaster(s, points),
                  )
                }
                histogram={histogram}
                stroke={STROKES[selected] ?? STROKES.master}
                label={channel ? `${channel.id} channel` : "Whole picture"}
                size={180}
              />
            </div>
          )}
          <Button
            variant="link"
            size="sm"
            className="h-auto p-0 text-xs self-start"
            onClick={() => update(resetCurves)}
            disabled={disabled || !view || !hasCurves(view)}
          >
            Reset curves
          </Button>
        </div>

        {/* Stretch and colour */}
        <div className="flex-1 min-w-[260px] flex flex-col gap-3">
          {isColor && (
            <div className="flex items-center gap-2 h-7">
              <Button
                variant={linked ? "secondary" : "ghost"}
                size="sm"
                className="h-7 px-2 text-xs"
                onClick={() =>
                  solver && update((s) => setLinked(s, solver, true))
                }
                disabled={disabled}
                aria-pressed={linked}
              >
                <Link2 className="w-3.5 h-3.5 mr-1" />
                Linked
              </Button>
              <Button
                variant={linked ? "ghost" : "secondary"}
                size="sm"
                className="h-7 px-2 text-xs"
                onClick={() => {
                  if (!solver) return;
                  update((s) => setLinked(s, solver, false));
                  if (selected === "master") setSelected("R");
                }}
                disabled={disabled}
                aria-pressed={!linked}
              >
                <Unlink2 className="w-3.5 h-3.5 mr-1" />
                Per channel
              </Button>
            </div>
          )}

          {linked ? (
            <>
              <Row
                label={`Background ${((state?.bgPercent ?? 0) * 100).toFixed(0)}%`}
              >
                <Slider
                  value={[state?.bgPercent ?? initialBgPercent]}
                  min={0.02}
                  max={0.5}
                  step={0.005}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    solver &&
                    update((s) => setLinkedParams(s, solver, { bgPercent: v }))
                  }
                />
              </Row>
              <Row label={`Shadows σ ${(state?.sigma ?? 0).toFixed(1)}`}>
                <Slider
                  value={[state?.sigma ?? initialSigma]}
                  min={0}
                  max={5}
                  step={0.1}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    solver &&
                    update((s) => setLinkedParams(s, solver, { sigma: v }))
                  }
                />
              </Row>
            </>
          ) : channel ? (
            <>
              <Row label={`${channel.id} black ${channel.black.toFixed(3)}`}>
                <Slider
                  value={[channel.black]}
                  min={0}
                  max={1}
                  step={0.001}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    update((s) => setChannel(s, channel.id, { black: v }))
                  }
                />
              </Row>
              <Row label={`${channel.id} white ${channel.white.toFixed(3)}`}>
                <Slider
                  value={[channel.white]}
                  min={0}
                  max={1}
                  step={0.001}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    update((s) => setChannel(s, channel.id, { white: v }))
                  }
                />
              </Row>
              <Row label={`${channel.id} midtone ${channel.mid.toFixed(3)}`}>
                <Slider
                  value={[channel.mid]}
                  min={0.001}
                  max={0.999}
                  step={0.001}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    update((s) => setChannel(s, channel.id, { mid: v }))
                  }
                />
              </Row>
              <Button
                variant="link"
                size="sm"
                className="h-auto p-0 text-xs self-start"
                disabled={disabled}
                onClick={() => {
                  const index = view!.channels.findIndex(
                    (ch) => ch.id === channel.id,
                  );
                  const stats = payload?.stats[index];
                  if (stats) update((s) => autoChannel(s, channel.id, stats));
                }}
              >
                Auto-stretch {channel.id} from its own statistics
              </Button>
            </>
          ) : (
            <p className="text-xs text-muted-foreground">
              Pick R, G or B to set that channel's black point, white point and
              midtone.
            </p>
          )}

          {isColor && view && (
            <>
              <Row label={`SCNR ${(view.greenRemoval * 100).toFixed(0)}%`}>
                <Slider
                  value={[view.greenRemoval]}
                  min={0}
                  max={1}
                  step={0.05}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    update((s) => setColour(s, { greenRemoval: v }))
                  }
                />
              </Row>
              <Row label={`Saturation ${view.saturation.toFixed(2)}`}>
                <Slider
                  value={[view.saturation]}
                  min={0}
                  max={2}
                  step={0.05}
                  disabled={disabled}
                  onValueChange={([v]) =>
                    update((s) => setColour(s, { saturation: v }))
                  }
                />
              </Row>
            </>
          )}

          <Row
            label={
              contrast > 1 ? `Contrast ${contrast.toFixed(2)}` : "Contrast off"
            }
          >
            <Slider
              value={[contrast]}
              min={1}
              max={2.5}
              step={0.05}
              disabled={disabled}
              aria-label="Contrast"
              onValueChange={([v]) => setContrast(v)}
            />
          </Row>

          <Row label="Remove gradient">
            <Switch
              checked={gradient}
              onCheckedChange={setGradient}
              disabled={disabled}
              aria-label="Remove background gradient"
            />
            <span className="text-xs text-muted-foreground">
              {gradient
                ? "Background gradient is subtracted before the stretch."
                : "Off: the picture keeps its background gradient."}
            </span>
          </Row>

          <div className="flex items-center gap-2 ml-auto mt-auto">
            <Button
              variant="ghost"
              size="sm"
              onClick={onCancel}
              disabled={isApplying}
            >
              <X className="w-4 h-4 mr-1" />
              Cancel
            </Button>
            <Button
              size="sm"
              onClick={() => {
                if (!state) return;
                const request = {
                  ...applyRequest(state, isColor),
                  gradient,
                  contrast,
                };
                onApply(
                  list
                    ? {
                        ...request,
                        recipe: recipeFromList(list, {
                          ...state,
                          gradient,
                          contrast,
                        }),
                      }
                    : request,
                );
              }}
              disabled={disabled}
            >
              {isApplying ? (
                <Loader2 className="w-4 h-4 mr-1 animate-spin" />
              ) : (
                <Check className="w-4 h-4 mr-1" />
              )}
              Apply
            </Button>
          </div>
        </div>
      </div>

      {list && state && (
        <StepRows
          rows={rows(list, { ...state, gradient, contrast })}
          isColor={isColor}
        />
      )}
    </div>
  );
}

const GROUPS: { id: StepRow["group"]; title: string }[] = [
  { id: "before", title: "Before the stretch" },
  { id: "stretch", title: "Stretch" },
  { id: "after", title: "After the stretch" },
];

/** The run Apply will make, step by step. Read-only: the editor's own
 *  steps follow its controls, the rest are carried as they were stored. */
function StepRows({ rows, isColor }: { rows: StepRow[]; isColor: boolean }) {
  const unseen = rows.some((r) => !r.previewed);
  return (
    <section
      aria-label="Steps"
      className="rounded-lg border border-border bg-card px-4 py-3 text-xs"
    >
      <div className="flex items-baseline gap-2 mb-2">
        <h3 className="font-medium text-foreground">Steps</h3>
        <span className="text-muted-foreground">
          What Apply runs, in order.
          {unseen &&
            " Steps marked \u201cnot in the preview\u201d are applied but not drawn above."}
        </span>
      </div>
      <div className="grid gap-x-6 gap-y-2 sm:grid-cols-3">
        {GROUPS.map((group) => {
          const mine = rows.filter((r) => r.group === group.id);
          return (
            <div key={group.id}>
              <div className="text-muted-foreground mb-1">{group.title}</div>
              {mine.length === 0 ? (
                <div className="text-muted-foreground/60">Nothing</div>
              ) : (
                <ol className="space-y-1">
                  {mine.map((r, i) => (
                    <li
                      key={`${r.op}-${i}`}
                      data-step={r.op}
                      className={
                        r.enabled ? undefined : "text-muted-foreground/60"
                      }
                    >
                      <span className={r.enabled ? "text-foreground" : ""}>
                        {r.label}
                      </span>
                      {r.detail && (
                        <span className="text-muted-foreground">
                          {" "}
                          {r.detail}
                        </span>
                      )}
                      {!r.enabled && <span> (off)</span>}
                      {!r.previewed && (
                        <span className="ml-1 whitespace-nowrap rounded bg-amber-500/15 px-1 text-amber-500">
                          not in the preview
                        </span>
                      )}
                      {!isColor &&
                        (r.op === "greenRemoval" || r.op === "saturation") &&
                        r.enabled && (
                          <span className="text-muted-foreground">
                            {" "}
                            (does nothing to a mono image)
                          </span>
                        )}
                    </li>
                  ))}
                </ol>
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function Row({
  label,
  children,
}: {
  label: string;
  children: React.ReactNode;
}) {
  return (
    <div className="flex items-center gap-3">
      <span className="text-xs text-muted-foreground whitespace-nowrap w-32">
        {label}
      </span>
      {children}
    </div>
  );
}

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
import { StepListPanel, type StepFault } from "@/components/StepListPanel";
import {
  addStep,
  defaultList,
  moveStep,
  recipeFromList,
  recipeProblem,
  removeStep,
  rows,
  setStepParams,
  toggleStep,
  type ListEdit,
  type StepList,
  ownsCalibrate,
} from "@/lib/recipe/step-list";
import {
  applyRequest,
  autoChannel,
  hasCurves,
  isIdentity,
  resetCurves,
  setChannel,
  setColour,
  setShoulder,
  SHOULDER_DEFAULT,
  SHOULDER_HIGH,
  SHOULDER_LOW,
  setLinked,
  setLinkedParams,
  setMaster,
  solverFor,
  startState,
  stretchedHistogram32,
  type LiveState,
  type StretchApply,
} from "@/lib/stretch/view-state";
import { DENOISES, type Denoise, type LinearBase } from "@/lib/versions";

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
    /** Whether that run calibrated colour before the stretch, where the
     *  editor's switch can say so; absent means no. */
    calibrate?: boolean;
    /** That run's contrast; absent or 1 means none. */
    contrast?: number;
    /** That run's highlight protection, when its stretch was a plain one
     *  (a view carries its own); absent means none. */
    shoulder?: number;
  };
  /** Web: the recipe's steps the editor carries around its own (colour
   *  calibration, noise reduction, a switched-off step...). With it the
   *  editor lists the run's steps and Apply sends the run as a recipe;
   *  without it (desktop) the editor is its sliders alone. */
  steps?: StepList;
  /** What the route said when it refused the recipe Apply last sent
   *  (`invalid_recipe`): the list marks that step until the recipe changes. */
  fault?: StepFault | null;
  /** What "Use defaults" goes back to when the editor opened on `lastUsed`. */
  defaults?: { bgPercent: number; sigma: number };
  /** Web: start from the linear data a refined version's pass kept, not
   *  from the original (`linearBase`). The pass already removed the
   *  gradient and calibrated the colour, so both switches start off, and
   *  Apply names the noise reduction the run ends with. */
  linear?: LinearBase;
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
  fault,
  defaults,
  linear,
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
  const [gradient, setGradient] = useState(lastUsed?.gradient ?? !linear);
  // The noise reduction a run over the refined linear data ends with
  const [denoise, setDenoise] = useState<Denoise>("suite");
  // Colour calibration, the other step before the stretch with a switch:
  // also in the payload's own pixels, also another payload. Web only (it is
  // a step of the recipe the web editor sends), and off unless asked for
  const [calibrate, setCalibrate] = useState(lastUsed?.calibrate ?? false);
  // Contrast is not in the view: the canvas draws it last, around the
  // picture's mean, and Apply sends it as a step after everything else
  const [contrast, setContrast] = useState(lastUsed?.contrast ?? 1);
  // The steps carried around the editor's own; null on the desktop
  const [list, setList] = useState<StepList | null>(steps ?? null);
  // What the payload is asked for: the switch, while the editor owns the
  // recipe's calibration step (a recipe that calibrates twice, or before a
  // gradient step, is not what the payload can be; its steps are carried)
  const ownsCalibration = !!list && ownsCalibrate(list);
  const calibrating = calibrate && ownsCalibration;
  // The editor as it stands, for carrying over a payload change
  // The image whose payload the editor has shown: a later fetch for the
  // same image is the gradient switch, not a fresh start
  const loadedRef = useRef<string | null>(null);
  const stateRef = useRef<LiveState | null>(null);
  stateRef.current = state ?? stateRef.current;

  // Read once, when the payload arrives; later changes of these props must
  // not refetch or reset the editor
  const startRef = useRef({ initialBgPercent, initialSigma, lastUsed, linear });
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
      .getStretchData(
        imageId,
        undefined,
        gradient,
        undefined,
        calibrating,
        linear?.versionId,
      )
      .then((buf) => {
        if (cancelled) return;
        const parsed = parseDisplayPayload(buf);
        const start = startRef.current;
        const current = stateRef.current;
        if (current && loadedRef.current === imageId) {
          // A switch before the stretch changed: same sliders and curves over the
          // new pixels. A linked stretch is solved again, because the
          // channels' statistics moved
          setState(
            startState(solverFor(parsed), {
              bgPercent: current.bgPercent,
              sigma: current.sigma,
              greenRemoval: current.view.greenRemoval,
              saturation: current.view.saturation,
              view: current.view,
              shoulder: current.view.shoulder,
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
              // A refined pass has no recipe to open on; when its own
              // stretch protected highlights, the editor starts there too
              shoulder: start.lastUsed
                ? start.lastUsed.shoulder
                : start.linear?.shoulder,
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
  }, [imageId, gradient, calibrating, linear?.versionId]);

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
    return stretchedHistogram32(plane, {
      ...channel,
      shoulder: state!.view.shoulder,
    });
    // Only the numbers that shape the histogram, not the curve being dragged
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    payload,
    channel?.id,
    channel?.black,
    channel?.white,
    channel?.mid,
    state?.view.shoulder,
  ]);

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
    setGradient(!linear);
    setCalibrate(false);
    setContrast(1);
    // The defaults are the editor's own recipe: nothing carried
    setList((current) => (current ? defaultList() : null));
  };

  // The list and the controls together are the recipe. An edit of the list
  // can hand a step to a slider or take one from it, so it sets both
  const values = state ? { ...state, gradient, calibrate, contrast } : null;
  const listRows = list && values ? rows(list, values) : null;
  const problem = list && values ? recipeProblem(list, values) : null;
  const edit = (change: ListEdit | null): boolean => {
    if (!change || !state) return false;
    setList(change.list);
    setGradient(change.gradient);
    setCalibrate(change.calibrate);
    setContrast(change.contrast);
    if (
      change.greenRemoval !== state.view.greenRemoval ||
      change.saturation !== state.view.saturation
    ) {
      update((s) =>
        setColour(s, {
          greenRemoval: change.greenRemoval,
          saturation: change.saturation,
        }),
      );
    }
    return true;
  };
  // A refusal is about the recipe that was sent: once the recipe is another
  // one, the mark would point at the wrong thing
  const recipeKey = listRows ? JSON.stringify(listRows.map((r) => r.step)) : "";
  const recipeKeyRef = useRef(recipeKey);
  recipeKeyRef.current = recipeKey;
  const [faultKey, setFaultKey] = useState<string | null>(null);
  useEffect(() => {
    setFaultKey(fault ? recipeKeyRef.current : null);
  }, [fault]);
  const shownFault = fault && faultKey === recipeKey ? fault : null;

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
            contrastKeepsHighlights={state.view.shoulder !== undefined}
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

          <Row
            label={
              view?.shoulder === undefined
                ? "Protect highlights"
                : `Highlights from ${(view.shoulder * 100).toFixed(0)}%`
            }
          >
            <Switch
              checked={view?.shoulder !== undefined}
              onCheckedChange={(on) =>
                update((s) => setShoulder(s, on ? SHOULDER_DEFAULT : null))
              }
              disabled={disabled}
              aria-label="Protect highlights"
            />
            {view?.shoulder === undefined ? (
              <span className="text-xs text-muted-foreground">
                Off: the brightest parts run to white. Switch on to keep
                structure and stars in a bright core.
              </span>
            ) : (
              // Further right protects more: the roll-off starts lower
              <Slider
                value={[SHOULDER_HIGH - view.shoulder]}
                min={0}
                max={SHOULDER_HIGH - SHOULDER_LOW}
                step={0.01}
                disabled={disabled}
                aria-label="Highlight protection strength"
                onValueChange={([v]) =>
                  update((s) => setShoulder(s, round2(SHOULDER_HIGH - v)))
                }
              />
            )}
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
                : linear?.gradientRemoved
                  ? "Off: the refined pass already removed it."
                  : linear
                    ? "Off: the refined pass ran without gradient removal. Switch on to remove it here."
                    : "Off: the picture keeps its background gradient."}
            </span>
          </Row>

          {isColor && ownsCalibration && (
            <Row label="Colour calibration">
              <Switch
                checked={calibrate}
                onCheckedChange={setCalibrate}
                disabled={disabled}
                aria-label="Colour calibration"
              />
              <span className="text-xs text-muted-foreground">
                {calibrate
                  ? "The channels' backgrounds are made equal before the stretch."
                  : linear
                    ? "Off: the refined pass calibrated the colour against a star catalogue."
                    : "Off: the channels keep their own background levels."}
              </span>
            </Row>
          )}

          {linear && (
            <Row label="Noise reduction">
              <select
                className="h-8 rounded-md border border-input bg-background px-2 text-xs"
                value={denoise}
                disabled={disabled}
                aria-label="Noise reduction"
                onChange={(e) => setDenoise(e.target.value as Denoise)}
              >
                {DENOISES.map((d) => (
                  <option key={d.value} value={d.value}>
                    {d.label}
                  </option>
                ))}
              </select>
              <span className="text-xs text-muted-foreground">
                {DENOISES.find((d) => d.value === denoise)?.hint}
              </span>
            </Row>
          )}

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
                  ...(linear ? { denoise } : {}),
                };
                onApply(
                  list
                    ? {
                        ...request,
                        recipe: recipeFromList(list, {
                          ...state,
                          gradient,
                          calibrate,
                          contrast,
                        }),
                      }
                    : request,
                );
              }}
              disabled={disabled || !!problem}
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

      {list && values && listRows && (
        <StepListPanel
          rows={listRows}
          isColor={isColor}
          disabled={disabled}
          fault={shownFault}
          problem={problem}
          onToggle={(index) => edit(toggleStep(list, values, index))}
          onRemove={(index) => edit(removeStep(list, values, index))}
          onMove={(index, by) => edit(moveStep(list, values, index, by))}
          onAdd={(op) => edit(addStep(list, values, op))}
          onParams={(index, patch) =>
            edit(setStepParams(list, values, index, patch))
          }
        />
      )}
    </div>
  );
}

/** A level to two decimals, so a recipe holds 0.85 and not 0.8499999. */
const round2 = (v: number) => Math.round(v * 100) / 100;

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

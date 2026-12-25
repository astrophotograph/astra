/**
 * Live editor for a composite image: a picture made of several filter
 * stacks (H, O and S; or the R, G and B planes of a colour camera).
 *
 * Like the live stretch editor it fetches the linear planes once
 * (`get_stretch_data`; a composite's payload names its planes) and redraws
 * on the GPU as the controls move. What a composite adds is colour: a
 * palette, a colour per channel, channels switched on and off. Each channel
 * has its own stretch and curve.
 *
 * Each channel is also prepared before the mix: its gradient taken out,
 * its noise reduced. Those run on the daemon, on the full planes, so a
 * change of them fetches the planes again, prepared that way
 * (`get_stretch_data` with `prep`); nothing is stored until Apply. The
 * stretch numbers stay as they are when the planes change: a denoised
 * plane measures less noise, and solving the stretch again from that
 * would stretch it much harder.
 *
 * Apply hands the caller the view, and the preparation when it changed;
 * the daemon draws it at full resolution
 * (`POST /api/composites/{id}/render`) with the arithmetic the shader used.
 *
 * The state and its changes are plain functions in
 * `@/lib/stretch/composite-state`, `composite-prep`, `palettes` and
 * `view-state`.
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Layers, Loader2, X } from "lucide-react";
import { parseDisplayPayload, type Rgb, type View } from "stretchinator";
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
  customChannels,
  DENOISE,
  DENOISE_STRENGTHS,
  GRADIENT_ORDERS,
  prepKey,
  readChannel,
  setChannelPrep,
  setEveryChannelPrep,
  shared,
  startPrep,
  type ChannelPrep,
  type Prep,
} from "@/lib/stretch/composite-prep";
import {
  canApply,
  isNamedPayload,
  setChannelColour,
  setChannelEnabled,
  setPalette,
  startComposite,
  type NamedPayload,
} from "@/lib/stretch/composite-state";
import {
  cssColour,
  matchingPalette,
  palettesFor,
} from "@/lib/stretch/palettes";
import {
  autoChannel,
  hasCurves,
  isIdentity,
  resetCurves,
  setChannel,
  setColour,
  setMaster,
  stretchedHistogram32,
  type LiveState,
} from "@/lib/stretch/view-state";

interface CompositeEditorProps {
  imageId: string;
  /** The look the composite was last rendered with
   *  (`metadata.composite.view`); the editor opens on it. */
  storedView?: unknown;
  /** What its channels are prepared with (`metadata.composite.prep`). */
  storedPrep?: unknown;
  /** Apply is running (disables controls, shows a spinner). */
  isApplying: boolean;
  /** `prep` is given only when the editor changed it. */
  onApply: (view: View, prep?: Prep) => void;
  onCancel: () => void;
  /** The payload could not be fetched, or WebGL2 is not available. */
  onUnavailable: (reason: string) => void;
}

/** Which curve the curve editor shows: the whole picture's or a channel's. */
type Selected = "master" | string;

const MASTER_STROKE = "#e5e7eb";
const WEIGHTS = ["Red", "Green", "Blue"] as const;

/** How long the preparation controls must rest before the planes are
 *  fetched again: each fetch is seconds of work on the daemon. */
export const PREP_DELAY_MS = 500;

export function CompositeEditor({
  imageId,
  storedView,
  storedPrep,
  isApplying,
  onApply,
  onCancel,
  onUnavailable,
}: CompositeEditorProps) {
  const [payload, setPayload] = useState<NamedPayload | null>(null);
  const [state, setState] = useState<LiveState | null>(null);
  const [selected, setSelected] = useState<Selected>("master");
  // What each channel is to be prepared with, what the planes on screen
  // were prepared with, and what the composite has stored.
  const [prep, setPrep] = useState<Prep | null>(null);
  const [shownPrep, setShownPrep] = useState<Prep | null>(null);
  const [startKey, setStartKey] = useState<string | null>(null);
  const [preparing, setPreparing] = useState(false);
  const [prepError, setPrepError] = useState<string | null>(null);

  // Read once, when the payload arrives: later changes of these props must
  // not refetch or reset the editor
  const storedRef = useRef(storedView);
  const storedPrepRef = useRef(storedPrep);
  const onUnavailableRef = useRef(onUnavailable);
  onUnavailableRef.current = onUnavailable;
  // The image the editor is showing: a fetch that comes back for another
  // one, or after the editor closed, is dropped
  const showing = useRef<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    showing.current = imageId;
    setPayload(null);
    setState(null);
    setPrep(null);
    setShownPrep(null);
    setStartKey(null);
    setPreparing(false);
    setPrepError(null);
    imageApi
      .getStretchData(imageId)
      .then((buf) => {
        if (cancelled) return;
        const parsed = parseDisplayPayload(buf);
        if (!isNamedPayload(parsed)) {
          throw new Error("the server did not name this composite's channels");
        }
        // These planes are prepared as stored
        const stored = startPrep(storedPrepRef.current, parsed.channelIds);
        setState(startComposite(parsed, storedRef.current));
        setPrep(stored);
        setShownPrep(stored);
        setStartKey(prepKey(stored, parsed.channelIds));
        setPayload(parsed);
      })
      .catch((err) => {
        if (!cancelled) onUnavailableRef.current(String(err));
      });
    return () => {
      cancelled = true;
      showing.current = null;
    };
  }, [imageId]);

  const ids = payload?.channelIds;
  const wantedKey = prep && ids ? prepKey(prep, ids) : null;
  const shownKey = shownPrep && ids ? prepKey(shownPrep, ids) : null;
  // The planes on screen are not prepared the way the controls say
  const behind = wantedKey !== shownKey;

  // The planes again, prepared the way the controls now say. One fetch at
  // a time (the daemon runs one job per user): a change made while one is
  // out is picked up when it lands.
  useEffect(() => {
    if (!prep || !ids || !behind || preparing) return;
    const wanted = prep;
    const timer = setTimeout(() => {
      setPreparing(true);
      setPrepError(null);
      imageApi
        .getStretchData(imageId, undefined, undefined, wanted)
        .then((buf) => {
          if (showing.current !== imageId) return;
          const parsed = parseDisplayPayload(buf);
          if (!isNamedPayload(parsed)) {
            throw new Error("the server did not name the channels");
          }
          setPayload(parsed);
          setShownPrep(wanted);
        })
        .catch((err) => {
          if (showing.current !== imageId) return;
          // Back to what the picture shows
          setPrepError(err instanceof Error ? err.message : String(err));
          setPrep((current) => (current === wanted ? shownPrep : current));
        })
        .finally(() => {
          if (showing.current === imageId) setPreparing(false);
        });
    }, PREP_DELAY_MS);
    return () => clearTimeout(timer);
    // `shownPrep` is read when a fetch fails, and changes only with `behind`
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prep, ids, behind, preparing, imageId]);

  const planes = useMemo(
    () =>
      payload
        ? // Another preparation is other pixels: the canvas must load them
          planesFromPayload(
            payload,
            `${imageId}:${shownKey ?? ""}`,
            payload.channelIds,
          )
        : {},
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [payload, imageId],
  );
  const palettes = useMemo(
    () => (payload ? palettesFor(payload.channelIds) : []),
    [payload],
  );

  const view = state?.view;
  const isLoading = !payload || !state || !view;
  const disabled = isLoading || isApplying;
  const channel =
    selected === "master"
      ? null
      : (view?.channels.find((ch) => ch.id === selected) ?? null);
  const palette = view ? matchingPalette(view) : null;

  // The selected channel's histogram after its stretch, behind its curve
  const histogram = useMemo(() => {
    if (!payload || !channel) return null;
    const plane = payload.planes[payload.channelIds.indexOf(channel.id)];
    if (!(plane instanceof Float32Array)) return null;
    return stretchedHistogram32(plane, channel);
    // Only the numbers that shape the histogram, not the curve being dragged
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [payload, channel?.id, channel?.black, channel?.white, channel?.mid]);

  const update = (change: (s: LiveState) => LiveState) =>
    setState((s) => (s ? change(s) : s));

  // The preparation controls: one channel's on its tab, every channel's
  // at once on the first tab
  const everyId = ids ?? [];
  const prepOf = (key: keyof ChannelPrep) => {
    if (!prep) return null;
    if (!channel) return shared(prep, everyId, key);
    const read = readChannel(prep[channel.id]);
    return read === "custom" ? null : read[key];
  };
  const changePrep = (change: Partial<ChannelPrep>) => {
    setPrepError(null);
    setPrep((p) =>
      !p
        ? p
        : channel
          ? setChannelPrep(p, channel.id, change)
          : setEveryChannelPrep(p, everyId, change),
    );
  };
  const custom = prep ? customChannels(prep, everyId) : [];
  const isCustom = !!channel && custom.includes(channel.id);
  const gradient = prepOf("gradient");
  const denoise = prepOf("denoise");
  const whose = channel ? `the ${channel.id} channel` : "every channel";

  const curve = channel ? channel.curve : (view?.master ?? null);
  const stroke = channel ? cssColour(channel.color) : MASTER_STROKE;
  const marked = (id: Selected) =>
    !!view &&
    (id === "master"
      ? !isIdentity(view.master)
      : !isIdentity(view.channels.find((ch) => ch.id === id)?.curve ?? []));

  return (
    <div className="space-y-2">
      <div className="rounded-lg overflow-hidden bg-muted relative">
        <div className="absolute top-2 left-2 z-10 flex items-center gap-1 bg-slate-900/80 border border-border text-slate-100 text-xs px-2 h-7 rounded">
          <Layers className="w-3.5 h-3.5 text-amber-400" />
          Composite
        </div>
        {(preparing || behind) && !isLoading && (
          <div
            role="status"
            className="absolute top-2 right-2 z-10 flex items-center gap-1.5 bg-slate-900/80 border border-border text-slate-100 text-xs px-2 h-7 rounded"
          >
            <Loader2 className="w-3.5 h-3.5 animate-spin text-indigo-400" />
            Preparing the channels…
          </div>
        )}
        {isLoading ? (
          <div className="flex flex-col items-center justify-center gap-3 aspect-video">
            <Loader2 className="w-8 h-8 animate-spin text-indigo-400" />
            <p className="text-sm text-muted-foreground">
              Loading the channels…
            </p>
          </div>
        ) : (
          <StretchCanvas
            view={view}
            planes={planes}
            onError={(message) => onUnavailableRef.current(message)}
            className="w-full max-h-[70vh]"
            style={{ aspectRatio: `${payload.width} / ${payload.height}` }}
          />
        )}
      </div>

      <div className="rounded-lg border border-border bg-card px-4 py-3 flex flex-wrap gap-x-6 gap-y-4">
        {/* Curves */}
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-1 h-7">
            <Button
              variant={selected === "master" ? "secondary" : "ghost"}
              size="sm"
              className="h-7 px-2 text-xs"
              onClick={() => setSelected("master")}
              disabled={disabled}
              aria-pressed={selected === "master"}
            >
              All
              {marked("master") && <span aria-label="has a curve">•</span>}
            </Button>
            {(view?.channels ?? []).map((ch) => (
              <Button
                key={ch.id}
                variant={selected === ch.id ? "secondary" : "ghost"}
                size="sm"
                className={`h-7 px-2 text-xs gap-1.5 ${ch.enabled ? "" : "opacity-50"}`}
                onClick={() => setSelected(ch.id)}
                disabled={disabled}
                aria-pressed={selected === ch.id}
                aria-label={
                  ch.enabled ? `${ch.id} channel` : `${ch.id} channel, off`
                }
              >
                <span
                  className="inline-block w-2.5 h-2.5 rounded-full border border-white/30"
                  style={{ backgroundColor: cssColour(ch.color) }}
                />
                {ch.id}
                {marked(ch.id) && <span aria-label="has a curve">•</span>}
              </Button>
            ))}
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
                stroke={stroke}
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

        {/* Palette, channel and colour */}
        <div className="flex-1 min-w-[260px] flex flex-col gap-3">
          <div className="flex items-center gap-2 h-7" aria-label="Palette">
            <span className="text-xs text-muted-foreground w-32">Palette</span>
            {palettes.map((p) => (
              <Button
                key={p.id}
                variant={palette === p.id ? "secondary" : "ghost"}
                size="sm"
                className="h-7 px-2 text-xs"
                onClick={() => update((s) => setPalette(s, p.id))}
                disabled={disabled}
                aria-pressed={palette === p.id}
                title={p.hint}
              >
                {p.name}
              </Button>
            ))}
            {view && palette === null && (
              <span
                className="text-xs text-muted-foreground"
                title="The colours were set by hand"
              >
                Custom
              </span>
            )}
          </div>

          {channel ? (
            <>
              <Row label={`${channel.id} channel`}>
                <Switch
                  checked={channel.enabled}
                  onCheckedChange={(on) =>
                    update((s) => setChannelEnabled(s, channel.id, on))
                  }
                  disabled={disabled}
                  aria-label={`Show the ${channel.id} channel`}
                />
                <span
                  className="inline-block w-5 h-5 rounded border border-border"
                  style={{ backgroundColor: cssColour(channel.color) }}
                  title="The colour this channel is drawn in"
                />
                <span className="text-xs text-muted-foreground">
                  {channel.enabled ? "In the picture" : "Left out"}
                </span>
              </Row>
              {WEIGHTS.map((name, i) => (
                <Row
                  key={name}
                  label={`${name} ${channel.color[i].toFixed(2)}`}
                >
                  <Slider
                    value={[channel.color[i]]}
                    min={0}
                    max={2}
                    step={0.05}
                    disabled={disabled}
                    aria-label={`How much of ${channel.id} goes to ${name.toLowerCase()}`}
                    onValueChange={([v]) => {
                      const colour = [...channel.color] as Rgb;
                      colour[i] = v;
                      update((s) => setChannelColour(s, channel.id, colour));
                    }}
                  />
                </Row>
              ))}
              <Row label={`Black ${channel.black.toFixed(3)}`}>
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
              <Row label={`White ${channel.white.toFixed(3)}`}>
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
              <Row label={`Midtone ${channel.mid.toFixed(3)}`}>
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
                  const stats =
                    payload?.stats[payload.channelIds.indexOf(channel.id)];
                  if (stats) update((s) => autoChannel(s, channel.id, stats));
                }}
              >
                Auto-stretch {channel.id} from its own statistics
              </Button>
            </>
          ) : (
            <p className="text-xs text-muted-foreground">
              Pick a channel to set its colour, switch it off, or change its
              black point, white point and midtone. The curve here bends the
              whole picture.
            </p>
          )}

          {prep && (
            <div
              className="flex flex-col gap-3 border-t border-border pt-3"
              aria-label="Preparation"
            >
              {isCustom ? (
                <Row label="Before the mix">
                  <span className="text-xs text-muted-foreground">
                    Custom steps, set outside this editor.
                  </span>
                  <Button
                    variant="link"
                    size="sm"
                    className="h-auto p-0 text-xs"
                    disabled={disabled}
                    onClick={() => changePrep({})}
                  >
                    Use the controls instead
                  </Button>
                </Row>
              ) : (
                <>
                  <Row label="Gradient">
                    <Switch
                      checked={gradient !== null && gradient !== "mixed"}
                      onCheckedChange={(on) =>
                        changePrep({ gradient: on ? 1 : null })
                      }
                      disabled={disabled}
                      aria-label={`Remove the gradient from ${whose}`}
                    />
                    {GRADIENT_ORDERS.map((order) => (
                      <Button
                        key={order}
                        variant={gradient === order ? "secondary" : "ghost"}
                        size="sm"
                        className="h-7 px-2 text-xs"
                        disabled={disabled}
                        aria-pressed={gradient === order}
                        aria-label={`Gradient order ${order}`}
                        title={
                          order === 1
                            ? "Takes out the tilt of the sky"
                            : "Follows a curved background; can dim a nebula that fills the frame"
                        }
                        onClick={() => changePrep({ gradient: order })}
                      >
                        {order}
                      </Button>
                    ))}
                    {gradient === "mixed" && <Mixed />}
                  </Row>
                  <Row label="Denoise">
                    <Switch
                      checked={denoise !== null && denoise !== "mixed"}
                      onCheckedChange={(on) =>
                        changePrep({ denoise: on ? "medium" : null })
                      }
                      disabled={disabled}
                      aria-label={`Denoise ${whose}`}
                    />
                    {DENOISE_STRENGTHS.map((strength) => (
                      <Button
                        key={strength}
                        variant={denoise === strength ? "secondary" : "ghost"}
                        size="sm"
                        className="h-7 px-2 text-xs"
                        disabled={disabled}
                        aria-pressed={denoise === strength}
                        aria-label={`${DENOISE[strength].name} denoise`}
                        onClick={() => changePrep({ denoise: strength })}
                      >
                        {DENOISE[strength].name}
                      </Button>
                    ))}
                    {denoise === "mixed" && <Mixed />}
                  </Row>
                </>
              )}
              {!channel && custom.length > 0 && (
                <p className="text-xs text-muted-foreground">
                  {custom.join(", ")}{" "}
                  {custom.length === 1 ? "keeps its" : "keep their"} custom
                  steps; change {custom.length === 1 ? "it" : "them"} on{" "}
                  {custom.length === 1 ? "its" : "their"} own tab.
                </p>
              )}
              {prepError && (
                <p role="alert" className="text-xs text-amber-500">
                  The channels could not be prepared that way: {prepError}
                </p>
              )}
            </div>
          )}

          {view && (
            <>
              <Row label={`SCNR ${(view.greenRemoval * 100).toFixed(0)}%`}>
                <Slider
                  value={[view.greenRemoval]}
                  min={0}
                  max={1}
                  step={0.05}
                  disabled={disabled}
                  aria-label="Green removal"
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
                  aria-label="Saturation"
                  onValueChange={([v]) =>
                    update((s) => setColour(s, { saturation: v }))
                  }
                />
              </Row>
            </>
          )}

          <div className="flex items-center gap-2 ml-auto mt-auto">
            {view && !canApply(view) && (
              <span className="text-xs text-amber-500">
                Every channel is off.
              </span>
            )}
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
              onClick={() =>
                view &&
                onApply(view, prep && wantedKey !== startKey ? prep : undefined)
              }
              // Not while the picture is behind the controls: what is
              // applied is what was seen
              disabled={
                disabled || !view || !canApply(view) || behind || preparing
              }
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
    </div>
  );
}

/** Beside a control that stands for several channels that differ. */
function Mixed() {
  return (
    <span
      className="text-xs text-muted-foreground"
      title="The channels differ; pick a channel to see its own"
    >
      differs by channel
    </span>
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

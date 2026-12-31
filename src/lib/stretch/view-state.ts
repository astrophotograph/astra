/**
 * The live stretch editor's state, and every change to it, as plain
 * functions: no React, no WebGL.
 *
 * The state is a stretchinator view (per channel a stretch and a curve, then
 * green removal, saturation and a master curve) plus the two numbers of the
 * linked stretch, background and sigma, which the view does not hold.
 *
 * Two modes, one view:
 * - **linked**: background and sigma solve one stretch for all channels
 *   (`computeMtfSolution`, the same solution the Rust pipeline finds), and
 *   the result is written into every channel of the view.
 * - **per channel** (`view.linked = false`): each channel's black, white and
 *   midtone are its own. Switching from linked starts from the linked
 *   numbers, so the picture does not jump.
 *
 * Curves, per channel and master, work in both modes: they run after the
 * stretch. Channels never use the view's `auto`: the numbers are always
 * written out, so the Rust side applies exactly what the preview drew.
 */
import {
  autoStretch,
  computeMtfSolution,
  IDENTITY_CURVE,
  parseView,
  solutionToStretches,
  solverInput,
  stretcher,
  type ChannelSettings,
  type Curve,
  type DisplayPayload,
  type LinkedSolverInput,
  type Rgb,
  type Stretch,
  type View,
} from "stretchinator";

export interface LiveState {
  /** Where the linked stretch puts the sky background, 0..1 of output. */
  bgPercent: number;
  /** How many sigma below the background the linked stretch clips. */
  sigma: number;
  view: View;
}

/** What Apply sends. `view` is absent when the four sliders say it all. */
export interface StretchApply {
  bgPercent: number;
  sigma: number;
  /** Colour images only; both do nothing to a mono image. */
  greenRemoval?: number;
  saturation?: number;
  view?: View;
  /** The editor's gradient switch; absent means on. The payload the editor
   *  drew was built with the same switch. */
  gradient?: boolean;
  /** The editor's contrast slider; absent or at most 1 means off. It is
   *  not in the view: it becomes a `contrast` step after everything else. */
  contrast?: number;
  /** Web: the whole run as a recipe (processinator's format), built by the
   *  editor from its controls and the steps it carries. When present it is
   *  what is sent, and the fields above only describe it. */
  recipe?: unknown;
  /** Set when the editor started from a refined version's linear data:
   *  the noise reduction the run ends with ("suite", "astra" or "none"). */
  denoise?: string;
}

/** The smallest distance kept between a channel's black and white points. */
export const MIN_RANGE = 0.001;

const COLOURS: Record<string, Rgb> = {
  R: [1, 0, 0],
  G: [0, 1, 0],
  B: [0, 0, 1],
  L: [1, 1, 1],
};

/** The channel ids of a payload: R, G, B for colour, L for mono. */
export function channelIds(channels: number): string[] {
  return channels === 1 ? ["L"] : ["R", "G", "B"];
}

const identity = (): Curve => structuredClone(IDENTITY_CURVE);

export function isIdentity(curve: Curve): boolean {
  return (
    curve.length === 2 &&
    curve[0][0] === 0 &&
    curve[0][1] === 0 &&
    curve[1][0] === 1 &&
    curve[1][1] === 1
  );
}

function channel(id: string, stretch: Stretch, curve: Curve): ChannelSettings {
  return {
    id,
    enabled: true,
    color: COLOURS[id] ?? [1, 1, 1],
    auto: false,
    black: stretch.black,
    // The solver's white is black + 1/scale, which can land a rounding
    // error above 1; the view's schema stops at 1
    white: Math.min(stretch.white, 1),
    mid: stretch.mid,
    curve,
  };
}

/** The linked stretch for these numbers, one entry per channel. */
export function linkedStretches(
  solver: LinkedSolverInput,
  bgPercent: number,
  sigma: number,
): Stretch[] {
  return solutionToStretches(
    computeMtfSolution(solver, bgPercent, sigma),
    solver.channels,
  );
}

/** Writes the linked stretch for the state's numbers into every channel. */
function solve(state: LiveState, solver: LinkedSolverInput): LiveState {
  const stretches = linkedStretches(solver, state.bgPercent, state.sigma);
  const ids = channelIds(solver.channels);
  return {
    ...state,
    view: {
      ...state.view,
      background: state.bgPercent,
      channels: ids.map((id, c) =>
        channel(
          id,
          stretches[c],
          state.view.channels.find((ch) => ch.id === id)?.curve ?? identity(),
        ),
      ),
    },
  };
}

export interface StartOptions {
  bgPercent: number;
  sigma: number;
  greenRemoval: number;
  saturation: number;
  /** A stored view to open on (from the image's last run); ignored when it
   *  is not a view for this image's channels. */
  view?: unknown;
  /** Highlight protection to open with, when no stored view says: the
   *  `shoulder` of the last run's plain stretch. */
  shoulder?: number;
}

/** Whether `view` is a view of exactly these channels. */
function fits(view: View, ids: string[]): boolean {
  return (
    view.channels.length === ids.length &&
    ids.every((id, c) => view.channels[c].id === id && view.channels[c].enabled)
  );
}

/** The state the editor opens on. */
export function startState(
  solver: LinkedSolverInput,
  options: StartOptions,
): LiveState {
  const ids = channelIds(solver.channels);
  const stored = options.view === undefined ? null : parseView(options.view);
  if (stored && fits(stored, ids)) {
    const state: LiveState = {
      bgPercent: options.bgPercent,
      sigma: options.sigma,
      view: {
        ...stored,
        channels: stored.channels.map((ch) => ({ ...ch, auto: false })),
      },
    };
    // A linked view's channel numbers are whatever the solver gives here
    return stored.linked ? solve(state, solver) : state;
  }
  return solve(
    {
      bgPercent: options.bgPercent,
      sigma: options.sigma,
      view: {
        channels: [],
        linked: true,
        master: identity(),
        saturation: options.saturation,
        greenRemoval: options.greenRemoval,
        background: options.bgPercent,
        ...(validShoulder(options.shoulder)
          ? { shoulder: options.shoulder }
          : {}),
      },
    },
    solver,
  );
}

/** The highest and lowest levels the editor's highlight slider reaches. */
export const SHOULDER_HIGH = 0.95;
export const SHOULDER_LOW = 0.6;
/** Where "Protect highlights" starts when it is switched on. */
export const SHOULDER_DEFAULT = 0.85;

const validShoulder = (level: number | undefined): level is number =>
  level !== undefined && level >= 0.5 && level <= 0.99;

/**
 * Highlight protection: above the output level `level` the stretch rolls
 * off logarithmically (stretchinator's `shoulderFor`), so a bright core
 * keeps its structure and stars instead of running into white. Lower
 * protects more and flattens the bright parts more. `null` switches it off.
 * It is part of the view, so the canvas draws it and the run applies it.
 */
export function setShoulder(state: LiveState, level: number | null): LiveState {
  const view = { ...state.view };
  if (level === null) delete view.shoulder;
  else view.shoulder = clamp(level, 0.5, 0.99);
  return { ...state, view };
}

/** Moves the background or sigma slider. In per-channel mode the numbers
 *  are kept (for going back to linked) but the channels are left alone. */
export function setLinkedParams(
  state: LiveState,
  solver: LinkedSolverInput,
  params: { bgPercent?: number; sigma?: number },
): LiveState {
  const next = { ...state, ...params };
  return state.view.linked ? solve(next, solver) : next;
}

/** Switches between linked and per channel. Unlinking keeps every number;
 *  linking solves the channels again from background and sigma. */
export function setLinked(
  state: LiveState,
  solver: LinkedSolverInput,
  linked: boolean,
): LiveState {
  const next = { ...state, view: { ...state.view, linked } };
  return linked ? solve(next, solver) : next;
}

/** One channel's black, white, midtone or curve. Only the curve takes
 *  effect in linked mode: the stretch numbers there are the solver's. */
export function setChannel(
  state: LiveState,
  id: string,
  patch: Partial<Pick<ChannelSettings, "black" | "white" | "mid" | "curve">>,
): LiveState {
  return {
    ...state,
    view: {
      ...state.view,
      channels: state.view.channels.map((ch) => {
        if (ch.id !== id) return ch;
        const next = { ...ch };
        if (patch.curve) next.curve = patch.curve;
        if (!state.view.linked) {
          if (patch.black !== undefined) {
            next.black = clamp(patch.black, 0, next.white - MIN_RANGE);
          }
          if (patch.white !== undefined) {
            next.white = clamp(patch.white, next.black + MIN_RANGE, 1);
          }
          if (patch.mid !== undefined) {
            next.mid = clamp(patch.mid, 0.0001, 0.9999);
          }
        }
        return next;
      }),
    },
  };
}

/** Per-channel mode: black and midtone for one channel from its own
 *  statistics, aiming its background at the state's background level. */
export function autoChannel(
  state: LiveState,
  id: string,
  stats: { median: number; mad: number },
): LiveState {
  const { black, mid } = autoStretch(stats.median, stats.mad, state.bgPercent);
  const withWhite = setChannel(state, id, { white: 1 });
  return setChannel(withWhite, id, { black, mid });
}

export function setMaster(state: LiveState, curve: Curve): LiveState {
  return { ...state, view: { ...state.view, master: curve } };
}

export function setColour(
  state: LiveState,
  patch: { greenRemoval?: number; saturation?: number },
): LiveState {
  return { ...state, view: { ...state.view, ...patch } };
}

/** Every curve back to a straight line. */
export function resetCurves(state: LiveState): LiveState {
  return {
    ...state,
    view: {
      ...state.view,
      master: identity(),
      channels: state.view.channels.map((ch) => ({ ...ch, curve: identity() })),
    },
  };
}

export function hasCurves(view: View): boolean {
  return (
    !isIdentity(view.master) ||
    view.channels.some((ch) => !isIdentity(ch.curve))
  );
}

/**
 * Whether the four sliders say everything: a linked stretch and no curves.
 * Apply then sends no view, and the run is the same recipe (gradient,
 * linked stretch, green removal, saturation) the live stretch has always
 * made.
 */
export function isPlain(view: View): boolean {
  return view.linked && !hasCurves(view) && view.shoulder === undefined;
}

/** What Apply sends for this state. */
export function applyRequest(state: LiveState, isColor: boolean): StretchApply {
  const request: StretchApply = {
    bgPercent: state.bgPercent,
    sigma: state.sigma,
  };
  if (isColor) {
    request.greenRemoval = state.view.greenRemoval;
    request.saturation = state.view.saturation;
  }
  if (!isPlain(state.view)) request.view = state.view;
  return request;
}

/** The solver's input for a parsed payload (stretchinator's `solverInput`). */
export function solverFor(payload: DisplayPayload): LinkedSolverInput {
  return solverInput(payload);
}

/**
 * Histogram of a float channel after its stretch, for drawing behind the
 * curve: sampled (every `stride`th pixel shows the shape), log-scaled and
 * normalised to 0..1. stretchinator's `stretchedHistogram` is the same for
 * half-float planes; Astra's payload is float32.
 */
export function stretchedHistogram32(
  plane: Float32Array,
  stretch: Stretch,
  bins = 128,
  stride = 7,
): Float32Array {
  const counts = new Float32Array(bins);
  // The stretch as the canvas draws it, highlight roll-off included
  const curve = stretcher({
    ...stretch,
    white: Math.max(stretch.white, stretch.black + 1e-6),
  });
  for (let i = 0; i < plane.length; i += stride) {
    const v = curve(plane[i]);
    counts[Math.min(bins - 1, Math.floor(v * bins))]++;
  }
  // Log scale, so the faint tail shows next to the background peak
  let max = 0;
  for (let i = 0; i < bins; i++) {
    counts[i] = Math.log1p(counts[i]);
    max = Math.max(max, counts[i]);
  }
  if (max > 0) for (let i = 0; i < bins; i++) counts[i] /= max;
  return counts;
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.min(Math.max(v, lo), hi);
}

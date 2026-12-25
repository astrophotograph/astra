/**
 * The composite editor's state: a stretchinator view over the named planes
 * of a composite image (H, O, S…), and the changes only a composite has
 * (a palette, a colour per channel, channels switched on and off).
 *
 * The state is the live editor's `LiveState` (`./view-state`), always in
 * per-channel mode: every channel carries its own black, white and midtone,
 * written out as numbers. The stretch and curve transitions are that
 * module's (`setChannel`, `autoChannel`, `setMaster`, `setColour`,
 * `resetCurves`).
 *
 * Apply sends the view to `POST /api/composites/{id}/render`, which draws
 * it at full resolution with the same arithmetic the shader used.
 */
import {
  computeMtfSolution,
  defaultChannel,
  IDENTITY_CURVE,
  parseView,
  solutionToStretches,
  solverInput,
  stretchFor,
  type DisplayPayload,
  type Rgb,
  type Stretch,
  type View,
} from "stretchinator";

import {
  applyPalette,
  defaultPalette,
  orderedChannels,
  paletteColours,
  type PaletteId,
} from "./palettes";
import type { LiveState } from "./view-state";

/** A payload whose planes are named: a composite's. */
export type NamedPayload = DisplayPayload & { channelIds: string[] };

/** Whether a parsed payload names its planes (a composite), as opposed to
 *  being the R, G, B or single plane of one image. */
export function isNamedPayload(
  payload: DisplayPayload,
): payload is NamedPayload {
  const ids = (payload as { channelIds?: unknown }).channelIds;
  return Array.isArray(ids) && ids.length === payload.channels;
}

/** Where an auto stretch puts the sky: the daemon's `DEFAULT_BACKGROUND`. */
export const DEFAULT_BACKGROUND = 0.2;

/** The sigma the daemon solves a linked R, G, B composite with
 *  (`StretchParams::default().sigma`); the editor has no slider for it. */
export const LINKED_SIGMA = 3;

const identity = () => structuredClone(IDENTITY_CURVE);

/**
 * The view a composite of these channels starts from under `palette`: the
 * daemon's `composite::palette::default_view`. Every channel is on `auto`;
 * R, G and B planes share one stretch (`linked`), filters do not.
 */
export function defaultCompositeView(
  ids: readonly string[],
  palette: PaletteId = defaultPalette(ids),
): View {
  const colours = paletteColours(ids, palette);
  return {
    channels: orderedChannels(ids, palette).map((id) => ({
      ...defaultChannel(id, colours[id] ?? [1, 1, 1]),
      enabled: colours[id] !== null,
      auto: true,
      black: 0,
      white: 1,
      mid: 0.5,
      curve: identity(),
    })),
    linked: palette === "rgb",
    master: identity(),
    saturation: 1,
    // H is by far the strongest line and sits in green under SHO
    greenRemoval: palette === "sho" ? 0.5 : 0,
    background: DEFAULT_BACKGROUND,
  };
}

/** Whether `view` is a view of exactly these channels (in any order). */
function fits(view: View, ids: readonly string[]): boolean {
  return (
    view.channels.length === ids.length &&
    new Set(view.channels.map((ch) => ch.id)).size === ids.length &&
    view.channels.every((ch) => ids.includes(ch.id))
  );
}

const isRgb = (ids: readonly string[]) =>
  ids.length === 3 && ["R", "G", "B"].every((id) => ids.includes(id));

/**
 * `view` with every channel's stretch written out as numbers and `linked`
 * off, drawing the same picture: an `auto` channel gets the stretch its
 * statistics give, and a linked R, G, B view gets the one stretch the
 * daemon would solve for the three planes.
 */
function writtenOut(view: View, payload: NamedPayload): View {
  const ids = payload.channelIds;
  let linked: Stretch[] | null = null;
  if (view.linked && isRgb(ids) && payload.linkedStats.length === ids.length) {
    linked = solutionToStretches(
      computeMtfSolution(solverInput(payload), view.background, LINKED_SIGMA),
      ids.length,
    );
  }
  return {
    ...view,
    linked: false,
    channels: view.channels.map((ch) => {
      const index = ids.indexOf(ch.id);
      const stats = payload.stats[index];
      const stretch =
        linked && ch.auto
          ? linked[index]
          : stretchFor(
              ch,
              { median: stats.median, mad: stats.mad },
              view.background,
            );
      return {
        ...ch,
        auto: false,
        black: stretch.black,
        // A solved white can land a rounding error above 1; the schema stops at 1
        white: Math.min(stretch.white, 1),
        mid: stretch.mid,
      };
    }),
  };
}

/**
 * The state the composite editor opens on: the look the composite was last
 * rendered with (`stored`, its `metadata.composite.view`) when that is a
 * view of the payload's channels, else the default look of those channels.
 */
export function startComposite(
  payload: NamedPayload,
  stored?: unknown,
): LiveState {
  const parsed =
    stored === undefined || stored === null ? null : parseView(stored);
  const view =
    parsed && fits(parsed, payload.channelIds)
      ? parsed
      : {
          ...defaultCompositeView(payload.channelIds),
          greenRemoval: payload.greenRemoval,
          saturation: payload.saturation,
        };
  return {
    bgPercent: view.background,
    sigma: LINKED_SIGMA,
    view: writtenOut(view, payload),
  };
}

/** The colours of `palette`; stretches and curves are left alone. */
export function setPalette(state: LiveState, palette: PaletteId): LiveState {
  return { ...state, view: applyPalette(state.view, palette) };
}

/** One channel's colour: how much of it goes to red, green and blue (0..2). */
export function setChannelColour(
  state: LiveState,
  id: string,
  colour: Rgb,
): LiveState {
  const clipped = colour.map((v) => Math.min(Math.max(v, 0), 2)) as Rgb;
  return {
    ...state,
    view: {
      ...state.view,
      channels: state.view.channels.map((ch) =>
        ch.id === id ? { ...ch, color: clipped } : ch,
      ),
    },
  };
}

/** Switches a channel on or off. */
export function setChannelEnabled(
  state: LiveState,
  id: string,
  enabled: boolean,
): LiveState {
  return {
    ...state,
    view: {
      ...state.view,
      channels: state.view.channels.map((ch) =>
        ch.id === id ? { ...ch, enabled } : ch,
      ),
    },
  };
}

/** Whether there is anything to draw: a view with every channel off is
 *  refused by the daemon. */
export function canApply(view: View): boolean {
  return view.channels.some((ch) => ch.enabled);
}

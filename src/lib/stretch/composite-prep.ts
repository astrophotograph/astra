/**
 * What each channel of a composite is prepared with before the mix:
 * gradient removal and denoise, per channel.
 *
 * The daemon keeps it under `metadata.composite.prep` as processinator
 * recipe steps by channel id (`src-tauri/src/composite/prep.rs`):
 *
 *     { "H": [{ "op": "gradient", "order": 1, "sigma": 2.5 }],
 *       "O": [{ "op": "gradient", "order": 1, "sigma": 2.5 },
 *             { "op": "denoise", "scales": 4, "threshold": 3, "mode": "hard" }] }
 *
 * The composite editor has two controls for a channel: a gradient switch
 * with an order, and a denoise switch with a strength. This module turns
 * a channel's steps into those two controls and back. Steps the controls
 * cannot say (several gradients, another sigma, a step switched off) are
 * "custom": the editor shows them as such and sends them back as they
 * came.
 */
import { z } from "zod";

const stepSchema = z.looseObject({ op: z.string() });
const prepSchema = z.record(z.string(), z.array(stepSchema));

/** One step, as stored. Only `op` is known for sure. */
export type PrepStep = z.infer<typeof stepSchema>;
/** Steps by channel id. A channel that is not named has none. */
export type Prep = Record<string, PrepStep[]>;

/** The sigma the daemon's default gradient step clips at; the editor has
 *  no control for it. */
export const GRADIENT_SIGMA = 2.5;

export const GRADIENT_ORDERS = [1, 2, 3] as const;
export type GradientOrder = (typeof GRADIENT_ORDERS)[number];

/** Denoise strengths: wavelet scales, and the threshold in noise sigmas.
 *  Medium is processinator's default. */
export const DENOISE = {
  light: { name: "Light", scales: 3, threshold: 2 },
  medium: { name: "Medium", scales: 4, threshold: 3 },
  strong: { name: "Strong", scales: 5, threshold: 4 },
} as const;
export type DenoiseStrength = keyof typeof DENOISE;
export const DENOISE_STRENGTHS = Object.keys(DENOISE) as DenoiseStrength[];

/** A channel's preparation as the editor's two controls. */
export interface ChannelPrep {
  /** Order of the gradient taken out, or null for none. */
  gradient: GradientOrder | null;
  denoise: DenoiseStrength | null;
}

/** What the daemon gives a new composite's channels. */
export const DEFAULT_CHANNEL_PREP: ChannelPrep = { gradient: 1, denoise: null };

/** `metadata.composite.prep` read; empty when absent or not that shape. */
export function parsePrep(value: unknown): Prep {
  const parsed = prepSchema.safeParse(value ?? {});
  return parsed.success ? parsed.data : {};
}

function gradientOf(step: PrepStep): GradientOrder | null {
  if (step.op !== "gradient" || step.enabled === false) return null;
  const order = GRADIENT_ORDERS.find((o) => o === step.order);
  const sigma = step.sigma ?? GRADIENT_SIGMA;
  return order !== undefined && sigma === GRADIENT_SIGMA ? order : null;
}

function denoiseOf(step: PrepStep): DenoiseStrength | null {
  if (step.op !== "denoise" || step.enabled === false) return null;
  if ((step.mode ?? "hard") !== "hard") return null;
  return (
    DENOISE_STRENGTHS.find(
      (s) =>
        DENOISE[s].scales === step.scales &&
        DENOISE[s].threshold === step.threshold,
    ) ?? null
  );
}

/**
 * A channel's steps as the two controls, or `"custom"` when the controls
 * cannot say them. The controls say: nothing; a gradient; a denoise; a
 * gradient and then a denoise.
 */
export function readChannel(
  steps: readonly PrepStep[] | undefined,
): ChannelPrep | "custom" {
  const list = steps ?? [];
  if (list.length > 2) return "custom";
  let rest = list;
  let gradient: GradientOrder | null = null;
  if (rest.length > 0 && rest[0].op === "gradient") {
    gradient = gradientOf(rest[0]);
    if (gradient === null) return "custom";
    rest = rest.slice(1);
  }
  let denoise: DenoiseStrength | null = null;
  if (rest.length > 0 && rest[0].op === "denoise") {
    denoise = denoiseOf(rest[0]);
    if (denoise === null) return "custom";
    rest = rest.slice(1);
  }
  return rest.length === 0 ? { gradient, denoise } : "custom";
}

/** The steps the two controls stand for. */
export function writeChannel(channel: ChannelPrep): PrepStep[] {
  const steps: PrepStep[] = [];
  if (channel.gradient !== null) {
    steps.push({
      op: "gradient",
      order: channel.gradient,
      sigma: GRADIENT_SIGMA,
    });
  }
  if (channel.denoise !== null) {
    const { scales, threshold } = DENOISE[channel.denoise];
    steps.push({ op: "denoise", scales, threshold, mode: "hard" });
  }
  return steps;
}

/**
 * The preparation the editor opens on: every channel of `ids` named, in
 * one written form, so that two preparations that mean the same compare
 * equal. Custom steps stay exactly as stored.
 */
export function startPrep(stored: unknown, ids: readonly string[]): Prep {
  const prep = parsePrep(stored);
  return Object.fromEntries(
    ids.map((id) => {
      const read = readChannel(prep[id]);
      return [id, read === "custom" ? (prep[id] ?? []) : writeChannel(read)];
    }),
  );
}

/** A string two preparations of `ids` share exactly when they are the same. */
export function prepKey(prep: Prep, ids: readonly string[]): string {
  return JSON.stringify(ids.map((id) => prep[id] ?? []));
}

/** `prep` with one channel's controls changed. A custom channel that is
 *  touched starts from the default. */
export function setChannelPrep(
  prep: Prep,
  id: string,
  change: Partial<ChannelPrep>,
): Prep {
  const read = readChannel(prep[id]);
  const from = read === "custom" ? DEFAULT_CHANNEL_PREP : read;
  return { ...prep, [id]: writeChannel({ ...from, ...change }) };
}

/** `prep` with the controls of every channel of `ids` changed, except the
 *  custom ones, which only their own tab changes. */
export function setEveryChannelPrep(
  prep: Prep,
  ids: readonly string[],
  change: Partial<ChannelPrep>,
): Prep {
  return ids.reduce(
    (next, id) =>
      readChannel(next[id]) === "custom"
        ? next
        : setChannelPrep(next, id, change),
    prep,
  );
}

/** One control across the channels: the value they all have, `"mixed"`
 *  when they differ. Custom channels are left out; with none left, null. */
export function shared<K extends keyof ChannelPrep>(
  prep: Prep,
  ids: readonly string[],
  key: K,
): ChannelPrep[K] | "mixed" {
  const values = ids
    .map((id) => readChannel(prep[id]))
    .filter((read): read is ChannelPrep => read !== "custom")
    .map((read) => read[key]);
  if (values.length === 0) return null;
  return values.every((v) => v === values[0]) ? values[0] : "mixed";
}

/** The channels of `ids` whose steps the controls cannot say. */
export function customChannels(prep: Prep, ids: readonly string[]): string[] {
  return ids.filter((id) => readChannel(prep[id]) === "custom");
}

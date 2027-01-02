/**
 * The refined picture: a second, slower pass the daemon runs over an
 * uploaded stack on a machine with a GPU (colour calibrated against a star
 * catalogue, sharpened, denoised). See `src-tauri/src/refine/mod.rs`.
 *
 * The daemon keeps the state of the pass on the image
 * (`metadata.refined`) and stores the result beside the picture an upload
 * gets. Which of the two is shown is `metadata.processing.engine`:
 * "refined" for the refined one, absent for the fast one, anything else
 * for a picture the owner made.
 */

import { z } from "zod";
import type { Image } from "@/lib/tauri/commands";

const metadataSchema = z.looseObject({
  refined: z
    .looseObject({
      state: z.enum(["queued", "running", "done", "failed", "skipped"]),
      reason: z.string().nullish(),
      error: z.string().nullish(),
      seconds: z.number().nullish(),
      gradient: z.string().nullish(),
      /** The level the pass's stretch protected highlights from. */
      shoulder: z.number().nullish(),
    })
    .nullish(),
  processing: z.looseObject({ engine: z.string().nullish() }).nullish(),
});

const progressSchema = z.object({
  step: z.string(),
  percent: z.number().nullish(),
  waiting: z.boolean().nullish(),
  steps: z.array(z.string()),
});

/** What each step of the pass is called in the viewer. */
const STEP_LABELS: Record<string, string> = {
  send: "Sending the stack",
  calibrate: "Calibrating colour and background",
  sharpen: "Sharpening",
  stretch: "Stretching",
  denoise: "Reducing noise",
  save: "Saving the picture",
};

export interface RefineStep {
  key: string;
  label: string;
  state: "done" | "current" | "todo";
}

/** Where a running pass is. */
export interface RefineProgress {
  steps: RefineStep[];
  /** The step in hand, as a few words: "Sharpening". */
  label: string;
  /** Its number among the steps, from 1. */
  number: number;
  /** How far the step in hand is, 0 to 100, when the service says. */
  percent: number | null;
  /** The service is busy with another picture; this step has not begun. */
  waiting: boolean;
}

function progressOf(raw: unknown): RefineProgress | null {
  const parsed = progressSchema.safeParse(raw);
  if (!parsed.success) return null;
  const { step, steps, percent, waiting } = parsed.data;
  const at = steps.indexOf(step);
  if (at < 0) return null;
  const label = (key: string) => STEP_LABELS[key] ?? key;
  return {
    steps: steps.map((key, i) => ({
      key,
      label: label(key),
      state: i < at ? "done" : i === at ? "current" : "todo",
    })),
    label: label(step),
    number: at + 1,
    percent:
      typeof percent === "number"
        ? Math.max(0, Math.min(100, Math.round(percent)))
        : null,
    waiting: !!waiting,
  };
}

/** How much gradient removal takes out, by the daemon's names. */
export type Gradient = "full" | "plane" | "off";

/** The choices as the viewer offers them, the default first. No one of
 *  them suits every stack: the full model flattens corners and takes faint
 *  nebulosity with them; the gentle one keeps both. */
export const GRADIENTS: { value: Gradient; label: string; hint: string }[] = [
  {
    value: "plane",
    label: "Gentle gradient removal",
    hint: "Takes out a light-pollution slope and keeps faint nebulosity. Dark corners stay.",
  },
  {
    value: "full",
    label: "Full gradient removal",
    hint: "The flattest sky, corners included. Takes faint nebulosity with it.",
  },
  {
    value: "off",
    label: "No gradient removal",
    hint: "Keeps everything in the stack, sky gradients too.",
  },
];

const isGradient = (name: unknown): name is Gradient =>
  GRADIENTS.some((g) => g.value === name);

/** Which picture the image shows. */
export type Look = "fast" | "refined" | "own";

export interface RefineView {
  /** The pass is on for this image at all: nothing is offered when not. */
  available: boolean;
  state: "none" | "queued" | "running" | "done" | "failed" | "skipped";
  /** Waiting for its turn or running: ask again in a moment. */
  pending: boolean;
  /** There is a refined picture to show. */
  ready: boolean;
  look: Look;
  /** Why the last try ended without a picture, in the daemon's words. */
  problem: string | null;
  /** The last try ended because the service did not answer or was busy. */
  unavailable: boolean;
  /** The gradient removal the refined picture was made with; null when
   *  there is none. Pictures made before there was a choice used "full". */
  gradient: Gradient | null;
  /** The refined picture's stretch protected its highlights (kept
   *  structure in a bright core). */
  highlightsProtected: boolean;
  /** While the pass runs: its steps and the one in hand. Null when it is
   *  not running, waits for its turn, or the daemon does not say. */
  progress: RefineProgress | null;
}

/** What the viewer needs to know about an image's refined picture. */
export function refineView(
  image: Pick<Image, "metadata" | "refinable" | "refine_progress">,
): RefineView {
  let parsed: z.infer<typeof metadataSchema> = {};
  try {
    const result = metadataSchema.safeParse(JSON.parse(image.metadata ?? "{}"));
    if (result.success) parsed = result.data;
  } catch {
    // metadata that is not JSON: an image with no pass and no processing
  }
  const state = parsed.refined?.state ?? "none";
  const engine = parsed.processing?.engine;
  return {
    available: !!image.refinable,
    state,
    pending: state === "queued" || state === "running",
    ready: state === "done",
    look: engine === "refined" ? "refined" : engine ? "own" : "fast",
    problem:
      state === "failed" || state === "skipped"
        ? (parsed.refined?.error ?? parsed.refined?.reason ?? null)
        : null,
    unavailable: state === "failed" && parsed.refined?.reason === "unavailable",
    gradient:
      state !== "done"
        ? null
        : isGradient(parsed.refined?.gradient)
          ? parsed.refined.gradient
          : "full",
    highlightsProtected:
      state === "done" && typeof parsed.refined?.shoulder === "number",
    progress: state === "running" ? progressOf(image.refine_progress) : null,
  };
}

/** The daemon's reason for a failed pass, as a sentence for the owner. */
export function problemText(view: RefineView): string {
  if (view.unavailable) return "The refining service could not be reached.";
  return view.problem ? `The last try did not finish: ${view.problem}` : "";
}

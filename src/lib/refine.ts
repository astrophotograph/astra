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
    })
    .nullish(),
  processing: z.looseObject({ engine: z.string().nullish() }).nullish(),
});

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
}

/** What the viewer needs to know about an image's refined picture. */
export function refineView(
  image: Pick<Image, "metadata" | "refinable">,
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
  };
}

/** The daemon's reason for a failed pass, as a sentence for the owner. */
export function problemText(view: RefineView): string {
  if (view.unavailable) return "The refining service could not be reached.";
  return view.problem ? `The last try did not finish: ${view.problem}` : "";
}

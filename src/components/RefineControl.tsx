/**
 * The viewer's controls for an image's refined picture (`@/lib/refine`):
 * ask for it, see that it is being made, and switch between it and the
 * picture an upload gets.
 */

import { useEffect, useRef, useState } from "react";
import { Loader2, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { imageApi, type Image } from "@/lib/tauri/commands";
import { problemText, refineView } from "@/lib/refine";

/** How often the image is asked for again while its pass is under way. */
const POLL_MS = 5000;

interface Props {
  image: Image;
  /** Fetch the image again; nothing on screen is dropped. */
  onPoll: () => unknown;
  /** The picture the image shows changed on the server. */
  onPictureChanged: () => unknown;
}

export function RefineControl({ image, onPoll, onPictureChanged }: Props) {
  const view = refineView(image);
  const [busy, setBusy] = useState(false);

  // While the pass is queued or running the daemon is asked again every
  // few seconds; the callbacks are read through a ref so a new function
  // identity on every render does not restart the timer
  const callbacks = useRef({ onPoll, onPictureChanged });
  callbacks.current = { onPoll, onPictureChanged };
  useEffect(() => {
    if (!view.pending) return;
    const timer = setInterval(() => void callbacks.current.onPoll(), POLL_MS);
    return () => clearInterval(timer);
  }, [view.pending, image.id]);

  // The pass ended while this page was open: show what it made, or say
  // why there is nothing
  const before = useRef({ id: image.id, pending: view.pending });
  const problem = problemText(view);
  useEffect(() => {
    const was = before.current;
    before.current = { id: image.id, pending: view.pending };
    if (was.id !== image.id || !was.pending || view.pending) return;
    if (view.ready) {
      void callbacks.current.onPictureChanged();
      toast.success(
        view.look === "refined"
          ? "The refined picture is ready"
          : "The refined picture is ready: choose Refined to show it",
      );
    } else if (view.state === "failed") {
      toast.error(problem || "The refined picture could not be made");
    }
  }, [image.id, view.pending, view.ready, view.look, view.state, problem]);

  if (!view.available) return null;

  const run = async (
    work: () => Promise<unknown>,
    failed: string,
    changed: boolean,
  ) => {
    setBusy(true);
    try {
      await work();
      await (changed ? onPictureChanged() : onPoll());
    } catch (e) {
      toast.error(`${failed}: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };
  const refine = () =>
    run(() => imageApi.refine(image.id), "Could not start refining", false);
  const show = (look: "fast" | "refined") =>
    run(
      () => imageApi.setLook(image.id, look),
      "Could not change the picture",
      true,
    );

  if (view.pending) {
    return (
      <Button
        variant="outline"
        size="sm"
        disabled
        title={
          view.state === "queued"
            ? "Waiting for its turn: one picture is refined at a time"
            : "The refined picture is being made: about a minute"
        }
      >
        <Loader2 className="w-4 h-4 mr-2 animate-spin" />
        Refining…
      </Button>
    );
  }

  if (!view.ready) {
    return (
      <Button
        variant="outline"
        size="sm"
        onClick={refine}
        disabled={busy}
        title={
          (problem ? `${problem} ` : "") +
          "Make the refined picture: colours calibrated against a star catalogue, sharpened and denoised. About a minute."
        }
      >
        <Sparkles className="w-4 h-4 mr-2" />
        {view.state === "failed" ? "Refine again" : "Refine"}
      </Button>
    );
  }

  // A picture the owner made in Process is changed there, not here: only
  // the refined one is offered in its place
  return (
    <div
      className="inline-flex rounded-md"
      role="group"
      aria-label="Which picture is shown"
    >
      {view.look !== "own" && (
        <Button
          variant={view.look === "fast" ? "default" : "outline"}
          size="sm"
          className="rounded-r-none"
          onClick={() => show("fast")}
          disabled={busy || view.look === "fast"}
          aria-pressed={view.look === "fast"}
          title="Show the picture made when the image was uploaded"
        >
          Fast
        </Button>
      )}
      <Button
        variant={view.look === "refined" ? "default" : "outline"}
        size="sm"
        className={
          view.look !== "own" ? "rounded-l-none border-l-0" : undefined
        }
        onClick={() => show("refined")}
        disabled={busy || view.look === "refined"}
        aria-pressed={view.look === "refined"}
        title={
          view.look === "own"
            ? "Show the refined picture in place of the one you processed"
            : "Show the refined picture: calibrated colours, sharpened and denoised"
        }
      >
        <Sparkles className="w-4 h-4 mr-2" />
        Refined
      </Button>
    </div>
  );
}

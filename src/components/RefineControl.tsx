/**
 * The viewer's controls for an image's refined picture (`@/lib/refine`):
 * ask for it, see that it is being made, switch between it and the
 * picture an upload gets, and have it made again with another gradient
 * removal.
 */

import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Loader2, RefreshCw, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { imageApi, type Image } from "@/lib/tauri/commands";
import {
  GRADIENTS,
  problemText,
  refineView,
  type Gradient,
} from "@/lib/refine";

/** How often the image is asked for again while its pass is under way:
 *  often enough that the step in hand and its percent are seen to move. */
const POLL_MS = 2000;

interface Props {
  image: Image;
  /** Fetch the image again; nothing on screen is dropped. */
  onPoll: () => unknown;
  /** The picture the image shows changed on the server. */
  onPictureChanged: () => unknown;
  /** Versions of the picture are kept (`@/lib/versions`): which one is
   *  shown is chosen in their list, so no Fast / Refined switch here. */
  versioned?: boolean;
}

/** The gradient removals to refine with. `made` marks the one the picture
 *  on record was made with. Below them, a switch for highlight protection
 *  in the pass's stretch: it starts as the picture on record was made
 *  (`madeProtected`), and the pass picked here runs with it. */
function GradientMenu({
  title,
  again,
  made,
  madeProtected,
  disabled,
  className,
  onPick,
}: {
  title: string;
  again: boolean;
  made: Gradient | null;
  madeProtected: boolean;
  disabled: boolean;
  className?: string;
  onPick: (gradient: Gradient, protectHighlights: boolean) => void;
}) {
  const [protect, setProtect] = useState(madeProtected);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant="outline"
          size="sm"
          className={className}
          disabled={disabled}
          aria-label={title}
          title={title}
        >
          {again ? (
            <RefreshCw className="w-4 h-4" />
          ) : (
            <ChevronDown className="w-4 h-4" />
          )}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-80">
        <DropdownMenuLabel>{title}</DropdownMenuLabel>
        {GRADIENTS.map((choice) => (
          <DropdownMenuItem
            key={choice.value}
            className="flex-col items-start gap-0.5"
            onClick={() => onPick(choice.value, protect)}
          >
            <span className="flex items-center gap-2 font-medium">
              {choice.label}
              {made === choice.value && (
                <span className="flex items-center gap-1 text-xs font-normal text-muted-foreground">
                  <Check className="w-3 h-3" />
                  current
                </span>
              )}
            </span>
            <span className="text-xs text-muted-foreground">{choice.hint}</span>
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuCheckboxItem
          checked={protect}
          onCheckedChange={(on) => setProtect(on === true)}
          // Ticking it is not a choice of pass: the menu stays open
          onSelect={(event) => event.preventDefault()}
          className="items-start"
        >
          <span className="flex flex-col gap-0.5">
            <span className="font-medium">Protect highlights</span>
            <span className="text-xs text-muted-foreground">
              Keeps structure and stars in a bright core instead of letting it
              run to white. Applies to the pass you pick above.
            </span>
          </span>
        </DropdownMenuCheckboxItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function RefineControl({
  image,
  onPoll,
  onPictureChanged,
  versioned = false,
}: Props) {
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
          : versioned
            ? "The refined picture is ready: it is in the list of versions"
            : "The refined picture is ready: choose Refined to show it",
      );
    } else if (view.state === "failed") {
      toast.error(problem || "The refined picture could not be made");
    }
  }, [
    image.id,
    view.pending,
    view.ready,
    view.look,
    view.state,
    problem,
    versioned,
  ]);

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
  const refine = (gradient?: Gradient, protectHighlights = false) =>
    run(
      () =>
        protectHighlights
          ? imageApi.refine(image.id, gradient, true)
          : imageApi.refine(image.id, gradient),
      "Could not start refining",
      false,
    );
  const show = (look: "fast" | "refined") =>
    run(
      () => imageApi.setLook(image.id, look),
      "Could not change the picture",
      true,
    );

  if (view.pending) {
    const progress = view.progress;
    const queued = view.state === "queued";
    return (
      <Popover>
        <PopoverTrigger asChild>
          <Button
            variant="outline"
            size="sm"
            title="The refined picture is being made: press to see its steps"
          >
            <Loader2 className="w-4 h-4 mr-2 animate-spin" />
            {progress ? (
              <span>
                Refining {progress.number}/{progress.steps.length}:{" "}
                {progress.waiting ? "waiting" : progress.label.toLowerCase()}
                {progress.percent !== null && !progress.waiting && (
                  <span className="tabular-nums"> {progress.percent}%</span>
                )}
              </span>
            ) : queued ? (
              "Waiting to refine…"
            ) : (
              "Refining…"
            )}
          </Button>
        </PopoverTrigger>
        <PopoverContent align="end" className="w-80 space-y-3 text-sm">
          <p className="text-muted-foreground">
            {queued
              ? "Waiting for its turn: one picture is refined at a time."
              : "The refined picture is being made on a machine with a GPU. A large image takes several minutes; you can leave this page."}
          </p>
          {progress && (
            <ol className="space-y-1.5" aria-label="Steps of the refined pass">
              {progress.steps.map((step) => (
                <li
                  key={step.key}
                  className={`flex items-center gap-2 ${
                    step.state === "todo" ? "text-muted-foreground" : ""
                  }`}
                  aria-current={step.state === "current" ? "step" : undefined}
                >
                  <span className="flex w-4 h-4 items-center justify-center shrink-0">
                    {step.state === "done" && (
                      <Check className="w-4 h-4 text-emerald-400" />
                    )}
                    {step.state === "current" && (
                      <Loader2 className="w-4 h-4 animate-spin" />
                    )}
                    {step.state === "todo" && (
                      <span className="w-1.5 h-1.5 rounded-full bg-muted-foreground/50" />
                    )}
                  </span>
                  <span className="flex-1">{step.label}</span>
                  {step.state === "current" && progress.percent !== null && (
                    <span className="tabular-nums text-muted-foreground">
                      {progress.percent}%
                    </span>
                  )}
                </li>
              ))}
            </ol>
          )}
          {progress?.waiting && (
            <p className="text-muted-foreground">
              The GPU is busy with another picture; this step starts when it is
              free.
            </p>
          )}
        </PopoverContent>
      </Popover>
    );
  }

  if (!view.ready) {
    return (
      <div className="inline-flex rounded-md" role="group" aria-label="Refine">
        <Button
          variant="outline"
          size="sm"
          className="rounded-r-none"
          onClick={() => refine()}
          disabled={busy}
          title={
            (problem ? `${problem} ` : "") +
            "Make the refined picture: colours calibrated against a star catalogue, sharpened and denoised. About a minute."
          }
        >
          <Sparkles className="w-4 h-4 mr-2" />
          {view.state === "failed" ? "Refine again" : "Refine"}
        </Button>
        <GradientMenu
          title="Refine with…"
          again={false}
          made={null}
          madeProtected={false}
          disabled={busy}
          className="rounded-l-none border-l-0 px-2"
          onPick={refine}
        />
      </div>
    );
  }

  // Where versions are kept, every pass is in their list: all there is
  // to do here is make another
  if (versioned) {
    return (
      <div className="inline-flex rounded-md" role="group" aria-label="Refine">
        <Button
          variant="outline"
          size="sm"
          className="rounded-r-none"
          onClick={() => refine()}
          disabled={busy}
          title="Make the refined picture again; it is kept as a new version"
        >
          <Sparkles className="w-4 h-4 mr-2" />
          Refine again
        </Button>
        <GradientMenu
          title="Refine again with…"
          again
          made={view.gradient}
          madeProtected={view.highlightsProtected}
          disabled={busy}
          className="rounded-l-none border-l-0 px-2"
          onPick={refine}
        />
      </div>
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
          view.look !== "own" ? "rounded-none border-l-0" : "rounded-r-none"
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
      <GradientMenu
        title="Refine again with…"
        again
        made={view.gradient}
        madeProtected={view.highlightsProtected}
        disabled={busy}
        className="rounded-l-none border-l-0 px-2"
        onPick={refine}
      />
    </div>
  );
}

/**
 * The stacks a composite is made of, under its picture: one tile per
 * channel, in display order, each a link to that stack's own page.
 *
 * The stacks are tucked out of the library and of their session (the
 * composite stands for them there), so this is where they are reached.
 * `CompositeLinks` is the way back: on a stack's page, the composites it
 * is a channel of.
 */

import { ImageIcon, Layers } from "lucide-react";
import { Link } from "react-router-dom";

import { useImage } from "@/hooks/use-images";
import { channelColours, stackSummary } from "@/lib/composites";
import { cssColour } from "@/lib/stretch/palettes";
import type { ImageComponentRef } from "@/lib/tauri/commands";

const GREY = "rgb(148, 163, 184)";

interface ChannelStripProps {
  /** The composite's `components`. */
  components: ImageComponentRef[];
  /** Its stored look (`metadata.composite.view`): each channel's dot
   *  takes the colour that channel is drawn in. The letter does not: a
   *  pure blue or a dark custom colour cannot be read on the panel. */
  view?: unknown;
}

export function ChannelStrip({ components, view }: ChannelStripProps) {
  if (components.length === 0) return null;
  const colours = channelColours(view);
  const ordered = [...components].sort((a, b) => a.position - b.position);
  return (
    <section
      aria-label="Channels"
      className="rounded-lg border border-border bg-card px-3 py-2"
    >
      <div className="flex items-center gap-1.5 text-xs text-muted-foreground mb-2">
        <Layers className="w-3.5 h-3.5" />
        Made of {ordered.length} stack{ordered.length === 1 ? "" : "s"}
      </div>
      <ul className="flex flex-wrap gap-2">
        {ordered.map((component) => (
          <li key={`${component.image_id}-${component.source_plane}`}>
            <ChannelTile
              component={component}
              colour={colours[component.channel]}
            />
          </li>
        ))}
      </ul>
    </section>
  );
}

function ChannelTile({
  component,
  colour,
}: {
  component: ImageComponentRef;
  /** Undefined when the channel is switched off in the stored look. */
  colour?: [number, number, number];
}) {
  const { data: image } = useImage(component.image_id);
  const summary = stackSummary(image?.metadata);
  const title = image?.summary || image?.filename || "Stack";
  return (
    <Link
      to={`/i/${component.image_id}`}
      className="group flex items-center gap-2 rounded-md border border-border bg-slate-800/60 pr-3 hover:ring-2 hover:ring-indigo-500/50 transition-all"
      title={`${component.channel} channel: ${image?.filename ?? "open the stack"}`}
      aria-label={`${component.channel} channel`}
    >
      <div className="w-14 h-14 rounded-l-md overflow-hidden bg-slate-900 flex items-center justify-center shrink-0">
        {image?.thumbnail ? (
          <img
            src={image.thumbnail}
            alt={`${title}, ${component.channel}`}
            className="w-full h-full object-cover"
            loading="lazy"
          />
        ) : (
          <ImageIcon className="w-5 h-5 text-slate-600" />
        )}
      </div>
      <div className="min-w-0">
        <div className="flex items-center gap-1.5 text-sm font-medium">
          <span
            className="inline-block w-2.5 h-2.5 rounded-full border border-white/30"
            style={{ backgroundColor: colour ? cssColour(colour) : GREY }}
            data-testid={`channel-colour-${component.channel}`}
          />
          <span
            className={colour ? "text-foreground" : "text-muted-foreground"}
            data-testid={`channel-label-${component.channel}`}
          >
            {component.channel}
          </span>
          {!colour && (
            <span className="text-xs font-normal text-muted-foreground">
              off
            </span>
          )}
        </div>
        <div className="text-xs text-muted-foreground truncate max-w-[10rem]">
          {summary ?? image?.filename ?? " "}
        </div>
      </div>
    </Link>
  );
}

/** On a stack's page: the composites it is a channel of. */
export function CompositeLinks({ compositeIds }: { compositeIds: string[] }) {
  if (compositeIds.length === 0) return null;
  return (
    <div
      aria-label="Composites"
      className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground px-1"
    >
      <Layers className="w-3.5 h-3.5 shrink-0" />
      <span>Channel of</span>
      {compositeIds.map((id) => (
        <CompositeLink key={id} id={id} />
      ))}
    </div>
  );
}

function CompositeLink({ id }: { id: string }) {
  const { data: image } = useImage(id);
  return (
    <Link
      to={`/i/${id}`}
      className="text-indigo-400 hover:text-indigo-300 underline"
    >
      {image?.filename?.replace(/\.composite\.json$/, "") ||
        image?.summary ||
        "a composite"}
    </Link>
  );
}

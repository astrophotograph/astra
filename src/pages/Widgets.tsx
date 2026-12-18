/**
 * Widgets: small views over the observation log that a user (or a model
 * they asked) writes as HTML. Each runs in a sandboxed frame and sees the
 * library only through Astra's read-only widget tools (`src/widgets`).
 */
import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { nanoid } from "nanoid";
import { Plus } from "lucide-react";
import { Button } from "@/components/ui/button";
import { collectionKeys } from "@/hooks/use-collections";
import { imageKeys } from "@/hooks/use-images";
import { collectionApi, imageApi } from "@/lib/tauri/commands";
import { BUILTIN_WIDGETS, STARTER_WIDGET } from "@/widgets/builtin";
import { openWidgetLink } from "@/widgets/links";
import { watchLibrary } from "@/widgets/refresh";
import {
  removeWidget,
  resetWidget,
  resolveWidgets,
  saveWidget,
  useWidgetStore,
} from "@/widgets/store";
import { createWidgetTools } from "@/widgets/tools";
import { WidgetCard } from "@/widgets/WidgetCard";

export default function Widgets() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const document = useWidgetStore((state) => state.document);
  const change = useWidgetStore((state) => state.change);
  const widgets = useMemo(() => resolveWidgets(document), [document]);
  const removedBuiltins = BUILTIN_WIDGETS.filter((widget) => document.removed.includes(widget.id));

  // The tools read the library through the query cache the rest of the app
  // fills, so a widget and the pages agree on what is there.
  const tools = useMemo(
    () =>
      createWidgetTools({
        images: () =>
          queryClient.fetchQuery({ queryKey: imageKeys.lists(), queryFn: () => imageApi.getAll() }),
        collections: () =>
          queryClient.fetchQuery({
            queryKey: collectionKeys.lists(),
            queryFn: () => collectionApi.getAll(),
          }),
      }),
    [queryClient]
  );

  const openLink = useMemo(
    () => (url: string) =>
      openWidgetLink(url, {
        imageExists: async (id) => Boolean(await imageApi.getById(id)),
        collectionExists: async (id) => Boolean(await collectionApi.getById(id)),
        navigate,
      }),
    [navigate]
  );

  const [refreshKey, setRefreshKey] = useState(0);
  useEffect(
    () => watchLibrary(queryClient, () => setRefreshKey((key) => key + 1)),
    [queryClient]
  );

  // The widget made a moment ago opens with its form showing.
  const [justMade, setJustMade] = useState<string | null>(null);
  const add = () => {
    const id = `w.${nanoid(10)}`;
    change((current) => saveWidget(current, { id, ...STARTER_WIDGET }));
    setJustMade(id);
  };

  return (
    <div className="mx-auto max-w-6xl px-4 py-8">
      <div className="mb-6 flex items-end justify-between gap-4">
        <div>
          <h1 className="font-serif text-3xl font-light tracking-wide text-slate-100">Widgets</h1>
          <p className="mt-1 max-w-2xl text-sm text-slate-400">
            Views of your log that you can change. Each is a little HTML over one of Astra&rsquo;s
            read-only data tools, run in a sandbox with no network.
          </p>
        </div>
        <Button onClick={add}>
          <Plus className="size-4" />
          New widget
        </Button>
      </div>

      <div className="grid items-start gap-6 lg:grid-cols-2">
        {widgets.map((widget) => (
          <WidgetCard
            key={widget.id}
            widget={widget}
            tools={tools}
            openLink={openLink}
            refreshKey={refreshKey}
            startEditing={widget.id === justMade}
            onSave={(next) => change((current) => saveWidget(current, next))}
            onRemove={(id) => change((current) => removeWidget(current, id))}
            onReset={(id) => change((current) => resetWidget(current, id))}
          />
        ))}
      </div>

      {widgets.length === 0 && (
        <p className="py-12 text-center text-sm text-slate-400">No widgets. Make one, or put a built-in back.</p>
      )}

      {removedBuiltins.length > 0 && (
        <div className="mt-8 text-sm text-slate-400">
          Removed built-ins:{" "}
          {removedBuiltins.map((widget) => (
            <Button
              key={widget.id}
              variant="link"
              size="sm"
              className="px-1"
              onClick={() => change((current) => resetWidget(current, widget.id))}
            >
              Put back &ldquo;{widget.title}&rdquo;
            </Button>
          ))}
        </div>
      )}
    </div>
  );
}

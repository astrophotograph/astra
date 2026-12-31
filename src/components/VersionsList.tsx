/**
 * The versions of an image's picture, in the Adjust panel
 * (`@/lib/versions`): every finished picture the daemon kept, newest
 * first. Pressing one shows it in the viewer without changing what
 * anyone else sees; its line then offers to make it the default, name
 * it, compare it with another, or delete it.
 */

import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useVersions, versionKeys } from "@/hooks/use-versions";
import { imageApi, type Image } from "@/lib/tauri/commands";
import {
  canTweak,
  kindLabel,
  madeAgo,
  versionSummary,
  versionTag,
  type Version,
} from "@/lib/versions";

interface Props {
  image: Image;
  /** The version the viewer shows in place of the default, if any. */
  viewingId: string | null;
  /** Show a version in the viewer; null goes back to the default. */
  onView: (version: Version | null) => void;
  /** Open the comparison of two versions. */
  onCompare: (a: Version, b: Version) => void;
  /** Open the editor a version's recipe belongs to, set to that recipe;
   *  Apply there makes a new version. */
  onTweak?: (version: Version) => void;
  /** The picture the image shows changed on the server. */
  onPictureChanged: () => unknown;
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function VersionsList({
  image,
  viewingId,
  onView,
  onCompare,
  onTweak,
  onPictureChanged,
}: Props) {
  const queryClient = useQueryClient();
  const { data, isLoading, error } = useVersions(image);
  const [busy, setBusy] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [draft, setDraft] = useState({ name: "", description: "" });

  if (!image.versioned) return null;
  if (isLoading && !data) {
    return (
      <p className="flex items-center gap-2 text-xs text-muted-foreground">
        <Loader2 className="w-3 h-3 animate-spin" /> Loading versions…
      </p>
    );
  }
  if (!data) {
    return (
      <p className="text-xs text-red-300">
        The versions could not be loaded{error ? `: ${message(error)}` : ""}
      </p>
    );
  }

  const versions = data.versions;
  const fallback = versions.find((v) => v.is_default) ?? null;
  // The line whose actions are open: the one being looked at
  const selectedId = viewingId ?? fallback?.id ?? null;
  const reload = () =>
    queryClient.invalidateQueries({ queryKey: versionKeys.image(image.id) });

  const run = async (work: () => Promise<unknown>, failed: string) => {
    setBusy(true);
    try {
      await work();
    } catch (e) {
      toast.error(`${failed}: ${message(e)}`);
    } finally {
      setBusy(false);
    }
  };
  const makeDefault = (version: Version) =>
    run(async () => {
      await imageApi.setDefaultVersion(image.id, version.id);
      onView(null);
      await onPictureChanged();
      await reload();
      toast.success(`${versionTag(version)} is the default now`);
    }, "Could not make it the default");
  const saveName = (version: Version) =>
    run(async () => {
      await imageApi.renameVersion(image.id, version.id, draft);
      setRenaming(null);
      await reload();
    }, "Could not save the name");
  const remove = (version: Version) => {
    if (
      !window.confirm(`Delete ${versionTag(version)}? This cannot be undone.`)
    )
      return;
    void run(async () => {
      await imageApi.deleteVersion(image.id, version.id);
      if (viewingId === version.id) onView(null);
      await reload();
    }, "Could not delete it");
  };
  /** What a version is compared with when nothing else was said: the
   *  default, or for the default itself the newest other one. */
  const counterpart = (version: Version): Version | null =>
    versions.find(
      (v) =>
        !v.stale && v.id !== version.id && (v.is_default || version.is_default),
    ) ?? null;

  if (versions.length === 0) {
    return (
      <p className="text-xs text-muted-foreground">
        No versions yet: the next picture made here is the first.
      </p>
    );
  }

  return (
    <ul
      className="w-full max-h-96 overflow-y-auto space-y-1 pr-1"
      aria-label="Versions of the picture"
    >
      {versions.map((version) => {
        const selected = version.id === selectedId;
        const other = counterpart(version);
        return (
          <li
            key={version.id}
            className={`rounded-md border ${
              selected
                ? "border-indigo-400/60 bg-slate-700/40"
                : "border-transparent"
            }`}
          >
            <button
              type="button"
              className="flex w-full items-center gap-2 p-1.5 text-left disabled:opacity-60"
              disabled={version.stale}
              aria-current={selected ? "true" : undefined}
              aria-label={`${versionTag(version)}, ${kindLabel(version.kind)}${
                version.is_default ? ", the default" : ""
              }`}
              title={
                version.stale
                  ? "Made from an original this image no longer has: it cannot be shown"
                  : version.is_default
                    ? "The picture everyone sees"
                    : "Look at this version; nothing changes for anyone else"
              }
              onClick={() => onView(version.is_default ? null : version)}
            >
              {version.thumbnail_url ? (
                <img
                  src={version.thumbnail_url}
                  alt=""
                  className="h-10 w-10 shrink-0 rounded object-cover bg-black"
                  loading="lazy"
                />
              ) : (
                <span className="h-10 w-10 shrink-0 rounded bg-slate-900" />
              )}
              <span className="min-w-0 flex-1">
                <span className="flex items-center gap-1.5 text-sm text-slate-100">
                  <span className="font-medium tabular-nums">
                    {versionTag(version)}
                  </span>
                  <span className="text-muted-foreground">
                    {kindLabel(version.kind)}
                  </span>
                  {version.is_default && (
                    <span className="rounded bg-indigo-500/30 px-1.5 text-[10px] uppercase tracking-wide text-indigo-100">
                      Default
                    </span>
                  )}
                  {version.stale && (
                    <span className="rounded bg-slate-600/50 px-1.5 text-[10px] uppercase tracking-wide">
                      Older original
                    </span>
                  )}
                </span>
                <span className="block truncate text-xs text-slate-300">
                  {version.name || versionSummary(version)}
                </span>
                <span className="block text-[11px] text-muted-foreground">
                  {madeAgo(version.created_at)}
                </span>
              </span>
            </button>

            {selected && renaming !== version.id && (
              <div className="flex flex-wrap gap-1 px-1.5 pb-1.5">
                {version.description && (
                  <p className="w-full text-xs text-slate-300">
                    {version.description}
                  </p>
                )}
                {version.name && (
                  <p className="w-full text-[11px] text-muted-foreground">
                    {versionSummary(version)}
                  </p>
                )}
                {!version.is_default && !version.stale && (
                  <Button
                    size="sm"
                    className="h-7 px-2 text-xs"
                    disabled={busy}
                    onClick={() => makeDefault(version)}
                    title="Make this the picture everyone sees"
                  >
                    Make default
                  </Button>
                )}
                {other && !version.stale && (
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() => onCompare(version, other)}
                    title={`Flip between this and ${versionTag(other)} in place`}
                  >
                    Compare
                  </Button>
                )}
                {onTweak && canTweak(version) && (
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() => onTweak(version)}
                    title="Open the editor on this version's settings; Apply makes a new version"
                  >
                    Tweak
                  </Button>
                )}
                <Button
                  variant="outline"
                  size="sm"
                  className="h-7 px-2 text-xs"
                  onClick={() => {
                    setDraft({
                      name: version.name ?? "",
                      description: version.description ?? "",
                    });
                    setRenaming(version.id);
                  }}
                >
                  Rename
                </Button>
                {!version.is_default && (
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs text-red-300 hover:text-red-200"
                    disabled={busy}
                    onClick={() => remove(version)}
                  >
                    Delete
                  </Button>
                )}
              </div>
            )}

            {renaming === version.id && (
              <form
                className="space-y-1.5 px-1.5 pb-1.5"
                onSubmit={(e) => {
                  e.preventDefault();
                  void saveName(version);
                }}
              >
                <Input
                  autoFocus
                  aria-label="Name"
                  placeholder="Name"
                  maxLength={80}
                  className="h-7 text-xs"
                  value={draft.name}
                  onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                />
                <Input
                  aria-label="Description"
                  placeholder="What is different about it (optional)"
                  maxLength={2000}
                  className="h-7 text-xs"
                  value={draft.description}
                  onChange={(e) =>
                    setDraft({ ...draft, description: e.target.value })
                  }
                />
                <div className="flex gap-1">
                  <Button
                    type="submit"
                    size="sm"
                    className="h-7 px-2 text-xs"
                    disabled={busy}
                  >
                    Save
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() => setRenaming(null)}
                  >
                    Cancel
                  </Button>
                </div>
              </form>
            )}
          </li>
        );
      })}
    </ul>
  );
}

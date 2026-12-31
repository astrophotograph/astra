/**
 * The versions of an image's picture (`@/lib/versions`), fetched for the
 * viewer. The list is asked for again whenever the image row says
 * something that makes versions changed: any run that redraws the picture
 * moves `updated_at`, a new default moves `default_version_id`, and a
 * refined pass that ends without being shown moves only its own record.
 */

import { useQuery } from "@tanstack/react-query";
import { imageApi, type Image } from "@/lib/tauri/commands";
import { parseVersionList, type VersionList } from "@/lib/versions";

export const versionKeys = {
  all: ["image-versions"] as const,
  image: (id: string) => [...versionKeys.all, id] as const,
};

/** What on the image row changes when its versions do. */
function stamp(image: Image): string {
  let refined = "";
  try {
    const metadata = JSON.parse(image.metadata ?? "{}") as {
      refined?: { state?: string; finished_at?: string };
    };
    refined = `${metadata.refined?.state ?? ""}@${metadata.refined?.finished_at ?? ""}`;
  } catch {
    // Metadata that is not JSON says nothing about a pass
  }
  return [image.updated_at, image.default_version_id ?? "", refined].join("|");
}

export function useVersions(image: Image | null | undefined) {
  const enabled = !!image?.versioned;
  return useQuery<VersionList>({
    queryKey: [
      ...versionKeys.image(image?.id ?? ""),
      image ? stamp(image) : "",
    ],
    enabled,
    queryFn: async () => {
      const list = parseVersionList(await imageApi.versions(image!.id));
      if (!list)
        throw new Error("The server's list of versions could not be read");
      return list;
    },
    // The list of the image as it was stays up while the next one loads
    placeholderData: (previous) => previous,
  });
}

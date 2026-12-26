/**
 * Observations Page - View and manage observation collections
 */

import { useState } from "react";
import { Link } from "react-router-dom";
import { open } from "@tauri-apps/plugin-dialog";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Plus, FolderOpen, FolderSearch, Loader2, MoreHorizontal, Compass, Clock, Map } from "lucide-react";
import { Skeleton } from "@/components/ui/skeleton";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useUpdateCollection, useDeleteCollection, useCollections, useCreateCollection, useCollectionsMetadata } from "@/hooks/use-collections";
import { toast } from "sonner";
import { useImages } from "@/hooks/use-images";
import SkyMapSheet from "@/components/SkyMapSheet";
import { useSkyMapImages } from "@/hooks/use-sky-map-images";
import type { Collection, BulkScanPreview, Image } from "@/lib/tauri/commands";
import { isTauri, parseTags, scanApi } from "@/lib/tauri/commands";
import { cardImageSrc } from "@/lib/card-image";

/**
 * Format seconds as human-readable duration
 */
function formatDuration(seconds: number): string {
  if (seconds === 0) return "0s";
  if (seconds < 60) return `${Math.round(seconds)}s`;
  if (seconds < 3600) return `${Math.round(seconds / 60)}m`;

  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.round((seconds % 3600) / 60);

  if (days > 0) {
    if (hours > 0) return `${days}d ${hours}h`;
    if (minutes > 0) return `${days}d ${minutes}m`;
    return `${days}d`;
  }
  return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
}

export default function ObservationsPage() {
  const { data: collections = [], isLoading, refetch } = useCollections();
  const { refetch: refetchImages } = useImages();
  const createCollection = useCreateCollection();
  const [isDialogOpen, setIsDialogOpen] = useState(false);
  const [newCollectionName, setNewCollectionName] = useState("");
  const [newCollectionDescription, setNewCollectionDescription] = useState("");
  const [newCollectionTags, setNewCollectionTags] = useState("");
  const [newCollectionSessionDate, setNewCollectionSessionDate] = useState(
    new Date().toISOString().split("T")[0]
  );
  const [newCollectionTemplate, setNewCollectionTemplate] = useState("astrolog");
  const [newCollectionVisibility, setNewCollectionVisibility] = useState("private");

  // Bulk scan state
  const [isScanDialogOpen, setIsScanDialogOpen] = useState(false);
  const [scanDirectory, setScanDirectory] = useState("");
  const [scanTags, setScanTags] = useState("");
  const [scanStackedOnly, setScanStackedOnly] = useState(true);
  const [scanMaxFiles, setScanMaxFiles] = useState<number | undefined>(undefined);
  const [scanPreview, setScanPreview] = useState<BulkScanPreview | null>(null);
  const [isScanning, setIsScanning] = useState(false);
  const [isPreviewing, setIsPreviewing] = useState(false);
  const [scanResult, setScanResult] = useState<{
    images_imported: number;
    collections_created: number;
    images_skipped: number;
    errors: string[];
  } | null>(null);

  // Scan progress state
  const [scanProgress, setScanProgress] = useState<{
    current: number;
    total: number;
    currentFile: string;
    percent: number;
    skipped?: number;
    cancelled?: boolean;
  } | null>(null);
  const [isCancelling, setIsCancelling] = useState(false);

  // Fetch metadata for collections using cached React Query hook
  const { data: collectionsMetadata = {}, isLoading: isLoadingMetadata } = useCollectionsMetadata(collections);

  const [showArchived, setShowArchived] = useState(false);
  const [showNeedsPlateSolving, setShowNeedsPlateSolving] = useState(false);
  const [selectedTags, setSelectedTags] = useState<string[]>([]);
  const [skyMapOpen, setSkyMapOpen] = useState(false);

  // Get image count for each collection
  const getImageCount = (collectionId: string) => {
    return collectionsMetadata[collectionId]?.imageCount ?? 0;
  };

  // Get preview image for each collection
  const getPreviewImage = (collectionId: string) => {
    return collectionsMetadata[collectionId]?.previewImage || null;
  };

  // Get plate-solved count for each collection
  const getPlateSolvedCount = (collectionId: string) => {
    return collectionsMetadata[collectionId]?.plateSolvedCount ?? 0;
  };

  // Get total exposure time for each collection
  const getTotalExposure = (collectionId: string) => {
    return collectionsMetadata[collectionId]?.totalExposureSeconds ?? 0;
  };

  // Loading state: collections loading OR metadata loading (but metadata can use cache)
  const isLoadingCollectionData = isLoading || (collections.length > 0 && isLoadingMetadata && Object.keys(collectionsMetadata).length === 0);

  // Only consider observation collections for tags and counts
  const observationCollections = collections.filter((c) => c.template === "astrolog");

  // Extract all unique tags from observation collections
  const allTags = Array.from(
    new Set(
      observationCollections.flatMap((c) => parseTags(c.tags))
    )
  ).sort();

  // Filter collections: only observations (astrolog template), archived status, and selected tags
  const filteredCollections = collections.filter((c) => {
    // Only show observation collections (template === "astrolog")
    if (c.template !== "astrolog") return false;

    // Filter by archived status
    if (showArchived && !c.archived) return false;
    if (!showArchived && c.archived) return false;

    // Filter by needs plate solving (collections with unsolved images)
    if (showNeedsPlateSolving) {
      const meta = collectionsMetadata[c.id];
      if (meta) {
        // Show only collections where not all images are plate solved
        if (meta.imageCount === 0 || meta.plateSolvedCount >= meta.imageCount) {
          return false;
        }
      } else {
        // No metadata yet, exclude from filter
        return false;
      }
    }

    // Filter by selected tags (if any)
    if (selectedTags.length > 0) {
      const collectionTags = parseTags(c.tags);
      // Collection must have at least one of the selected tags
      if (!selectedTags.some((tag) => collectionTags.includes(tag))) {
        return false;
      }
    }

    return true;
  });

  const archivedCount = observationCollections.filter((c) => c.archived).length;

  // Calculate total stats across all observation collections (excluding archived)
  const totalStats = observationCollections
    .filter((c) => !c.archived)
    .reduce(
      (acc, c) => {
        const meta = collectionsMetadata[c.id];
        if (meta) {
          acc.imageCount += meta.imageCount;
          acc.plateSolvedCount += meta.plateSolvedCount;
          acc.totalExposureSeconds += meta.totalExposureSeconds;
        }
        return acc;
      },
      { imageCount: 0, plateSolvedCount: 0, totalExposureSeconds: 0 }
    );

  // Fetch plate-solved images for sky map
  const { data: skyMapData, refetch: refetchSkyMap } = useSkyMapImages(observationCollections, collectionsMetadata);
  const skyMapFootprints = skyMapData?.footprints ?? [];
  const skyMapCollectionColors = skyMapData?.collectionColors ?? {};
  const skyMapUnsolvedImages = skyMapData?.unsolvedImages ?? [];

  // Separate favorites from regular collections
  const favoriteCollections = filteredCollections.filter((c) => c.favorite);
  const nonFavoriteCollections = filteredCollections.filter((c) => !c.favorite);
  const groupedCollections = groupCollectionsByMonth(nonFavoriteCollections);

  const toggleTag = (tag: string) => {
    setSelectedTags((prev) =>
      prev.includes(tag) ? prev.filter((t) => t !== tag) : [...prev, tag]
    );
  };

  const clearTagFilters = () => {
    setSelectedTags([]);
  };

  const handleCreateCollection = async () => {
    if (!newCollectionName.trim()) return;

    await createCollection.mutateAsync({
      name: newCollectionName,
      description: newCollectionDescription || undefined,
      tags: newCollectionTags || undefined,
      template: newCollectionTemplate || undefined,
      visibility: newCollectionVisibility || "private",
    });

    // Reset form
    setNewCollectionName("");
    setNewCollectionDescription("");
    setNewCollectionTags("");
    setNewCollectionSessionDate(new Date().toISOString().split("T")[0]);
    setNewCollectionTemplate("astrolog");
    setNewCollectionVisibility("private");
    setIsDialogOpen(false);
  };

  // Bulk scan handlers
  const handleSelectDirectory = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: "Select Directory to Scan",
      });
      if (selected && typeof selected === "string") {
        setScanDirectory(selected);
        setScanPreview(null);
        setScanResult(null);
      }
    } catch (error) {
      console.error("Failed to open directory picker:", error);
    }
  };

  const handlePreviewScan = async () => {
    if (!scanDirectory) return;
    setIsPreviewing(true);
    setScanPreview(null);
    try {
      const preview = await scanApi.preview({
        directory: scanDirectory,
        tags: scanTags || undefined,
        stacked_only: scanStackedOnly,
        max_files: scanMaxFiles,
      });
      setScanPreview(preview);
    } catch (error) {
      console.error("Preview failed:", error);
    } finally {
      setIsPreviewing(false);
    }
  };

  const handleBulkScan = async () => {
    if (!scanDirectory) return;

    // Close the dialog first so the overlay is visible
    setIsScanDialogOpen(false);
    setIsScanning(true);
    setScanProgress(null);

    // Set up progress event listener
    let unlisten: UnlistenFn | null = null;
    try {
      unlisten = await listen<{
        current: number;
        total: number;
        current_file: string;
        percent: number;
        skipped?: number;
        cancelled?: boolean;
      }>("scan-progress", (event) => {
        setScanProgress({
          current: event.payload.current,
          total: event.payload.total,
          currentFile: event.payload.current_file,
          percent: event.payload.percent,
          skipped: event.payload.skipped,
          cancelled: event.payload.cancelled,
        });
      });
    } catch (err) {
      console.error("Failed to set up progress listener:", err);
    }

    // Wait for next frame to ensure the overlay renders before starting scan
    await new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve, 50)));

    try {
      const result = await scanApi.scan({
        directory: scanDirectory,
        tags: scanTags || undefined,
        stacked_only: scanStackedOnly,
        max_files: scanMaxFiles,
      });

      // Refresh collections and images
      refetch();
      refetchImages();

      // Re-open dialog to show results
      setScanResult(result);
      setIsScanDialogOpen(true);
    } catch (error) {
      console.error("Scan failed:", error);
      setScanResult({
        images_imported: 0,
        collections_created: 0,
        images_skipped: 0,
        errors: [String(error)],
      });
      // Re-open dialog to show error
      setIsScanDialogOpen(true);
    } finally {
      // Clean up listener
      if (unlisten) {
        unlisten();
      }
      setIsScanning(false);
      setIsCancelling(false);
      setScanProgress(null);
    }
  };

  const handleCancelScan = async () => {
    setIsCancelling(true);
    try {
      await scanApi.cancel();
    } catch (error) {
      console.error("Failed to cancel scan:", error);
    }
  };

  const resetScanDialog = () => {
    setScanDirectory("");
    setScanTags("");
    setScanStackedOnly(true);
    setScanMaxFiles(undefined);
    setScanPreview(null);
    setScanResult(null);
  };

  return (
    <div className="space-y-0">
      {/* Full-screen Scanning Overlay - z-[100] to appear above Dialog (z-50) */}
      {isScanning && (
        <div className="fixed inset-0 bg-black/90 z-[100] flex items-center justify-center">
          <div className="bg-slate-800 rounded-lg p-8 max-w-md w-full mx-4 shadow-2xl border border-slate-700">
            <h2 className="text-xl font-semibold text-slate-100 mb-4 text-center">
              {isCancelling ? "Cancelling..." : "Importing Images..."}
            </h2>

            {/* Progress bar */}
            <div className="mb-4">
              <div className="flex justify-between text-sm text-slate-400 mb-2">
                <span>
                  {scanProgress
                    ? scanProgress.total > 0
                      ? `${scanProgress.current} of ${scanProgress.total}`
                      : "Preparing..."
                    : "Starting..."}
                </span>
                <span>
                  {scanProgress
                    ? scanProgress.total > 0
                      ? `${scanProgress.percent}%`
                      : ""
                    : ""}
                </span>
              </div>
              <div className="w-full bg-slate-700 rounded-full h-3 overflow-hidden">
                {scanProgress && scanProgress.total === 0 ? (
                  // Indeterminate progress bar animation during preparation
                  <div className="h-full w-1/3 bg-teal-500 rounded-full animate-pulse" />
                ) : (
                  <div
                    className={`h-full rounded-full transition-all duration-300 ease-out ${
                      isCancelling ? "bg-amber-500" : "bg-teal-500"
                    }`}
                    style={{ width: `${scanProgress?.percent ?? 0}%` }}
                  />
                )}
              </div>
            </div>

            {/* Current file / status message */}
            {scanProgress && (
              <p className="text-slate-400 text-sm text-center truncate">
                {scanProgress.currentFile}
              </p>
            )}

            {/* Skipped count */}
            {scanProgress?.skipped !== undefined && scanProgress.skipped > 0 && (
              <p className="text-amber-400 text-sm text-center mt-2">
                {scanProgress.skipped} duplicate{scanProgress.skipped !== 1 ? "s" : ""} skipped
              </p>
            )}

            {!scanProgress && (
              <p className="text-slate-400 text-sm text-center">
                Initializing...
              </p>
            )}

            {/* Cancel button */}
            <div className="mt-6 text-center">
              <Button
                variant="outline"
                onClick={handleCancelScan}
                disabled={isCancelling}
                className="bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40"
              >
                {isCancelling ? "Cancelling..." : "Cancel Import"}
              </Button>
            </div>
          </div>
        </div>
      )}

      {/* Header */}
      <div className="flex flex-wrap justify-between items-end gap-4 mb-4">
        <div>
          <p className="text-[11px] uppercase tracking-[0.2em] text-slate-400">
            Session history
          </p>
          <h1 className="font-serif text-3xl font-light tracking-wide text-slate-100">
            {showArchived ? "Archived Observations" : "Observation Log"}
          </h1>
        </div>
        <div className="flex gap-2">
          {/* Needs Plate Solving Filter */}
          <Button
            variant={showNeedsPlateSolving ? "default" : "outline"}
            onClick={() => setShowNeedsPlateSolving(!showNeedsPlateSolving)}
            className={showNeedsPlateSolving ? "" : "bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40"}
          >
            <Compass className="w-4 h-4 mr-2" />
            {showNeedsPlateSolving ? "Show All" : "Needs Solving"}
          </Button>
          {/* Sky Coverage Map */}
          {skyMapFootprints.length > 0 && (
            <Button
              variant="outline"
              onClick={() => setSkyMapOpen(true)}
              className="bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40"
            >
              <Map className="w-4 h-4 mr-2" />
              Sky Coverage
            </Button>
          )}
          {/* Archive Toggle */}
          {archivedCount > 0 && (
            <Button
              variant={showArchived ? "default" : "outline"}
              onClick={() => setShowArchived(!showArchived)}
              className={showArchived ? "" : "bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40"}
            >
              {showArchived ? "Show Active" : `Archived (${archivedCount})`}
            </Button>
          )}
          {/* Bulk Scan Dialog: reads the local filesystem, desktop only */}
          {isTauri() && (
          <Dialog
            open={isScanDialogOpen}
            onOpenChange={(open) => {
              setIsScanDialogOpen(open);
              if (!open) resetScanDialog();
            }}
          >
            <DialogTrigger asChild>
              <Button variant="outline" className="bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40">
                <FolderSearch className="w-4 h-4 mr-2" />
                Scan Directory
              </Button>
            </DialogTrigger>
            <DialogContent className="bg-slate-800 border-slate-700 text-slate-100 sm:max-w-[525px]">
              <DialogHeader>
                <DialogTitle>Bulk Scan Directory</DialogTitle>
                <DialogDescription className="text-slate-400">
                  Scan a directory for stacked astronomy images and import them into collections.
                </DialogDescription>
              </DialogHeader>
              <div className="space-y-4 py-4">
                {/* Directory Selection */}
                <div className="space-y-2">
                  <Label htmlFor="scan-directory">Directory</Label>
                  <div className="flex gap-2">
                    <Input
                      id="scan-directory"
                      value={scanDirectory}
                      readOnly
                      placeholder="Select a directory to scan..."
                      className="bg-slate-700 border-slate-600 flex-1"
                    />
                    <Button
                      type="button"
                      variant="outline"
                      onClick={handleSelectDirectory}
                      className="bg-slate-700 border-slate-600 hover:bg-slate-600"
                    >
                      <FolderOpen className="w-4 h-4" />
                    </Button>
                  </div>
                </div>

                {/* Tags */}
                <div className="space-y-2">
                  <Label htmlFor="scan-tags">Tags</Label>
                  <Input
                    id="scan-tags"
                    value={scanTags}
                    onChange={(e) => setScanTags(e.target.value)}
                    placeholder="galaxy, deep-sky, widefield"
                    className="bg-slate-700 border-slate-600"
                  />
                  <p className="text-xs text-slate-500">
                    Optional. Tags will be applied to all imported images.
                  </p>
                </div>

                {/* Stacked Only Checkbox */}
                <div className="flex items-center space-x-2">
                  <Checkbox
                    id="stacked-only"
                    checked={scanStackedOnly}
                    onCheckedChange={(checked) => setScanStackedOnly(checked === true)}
                  />
                  <Label htmlFor="stacked-only" className="text-sm font-normal cursor-pointer">
                    Only import stacked images (skip raw subframes)
                  </Label>
                </div>

                {/* Max Files Limit */}
                <div className="space-y-2">
                  <Label htmlFor="max-files" className="text-sm text-slate-300">
                    Maximum Files (optional)
                  </Label>
                  <Input
                    id="max-files"
                    type="number"
                    min="1"
                    value={scanMaxFiles || ""}
                    onChange={(e) => {
                      const val = e.target.value;
                      setScanMaxFiles(val ? parseInt(val, 10) : undefined);
                    }}
                    placeholder="No limit"
                    className="bg-slate-700 border-slate-600 w-32"
                  />
                  <p className="text-xs text-slate-500">
                    Limit imports for large directories (e.g., 100 images at a time)
                  </p>
                </div>

                {/* Scanning Progress */}
                {isScanning && (
                  <div className="bg-slate-900 rounded-lg p-6 text-center">
                    <Loader2 className="w-10 h-10 mx-auto mb-3 animate-spin text-teal-400" />
                    <h4 className="font-medium text-slate-100 mb-2">Importing Images...</h4>
                    <p className="text-slate-400 text-sm">
                      This may take a while depending on the number of images.
                      <br />
                      Generating thumbnails and extracting FITS metadata.
                    </p>
                  </div>
                )}

                {/* Preview Results */}
                {scanPreview && !scanResult && !isScanning && (
                  <div className="bg-slate-900 rounded-lg p-4 space-y-2">
                    <h4 className="font-medium text-slate-100">Preview Results</h4>
                    <div className="grid grid-cols-2 gap-2 text-sm">
                      <span className="text-slate-400">Total images found:</span>
                      <span className="text-slate-100">{scanPreview.total_images}</span>
                      <span className="text-slate-400">Stacked images:</span>
                      <span className="text-slate-100">{scanPreview.stacked_images}</span>
                      <span className="text-slate-400">Raw subframes:</span>
                      <span className="text-slate-100">{scanPreview.raw_subframes}</span>
                      <span className="text-slate-400">With FITS data:</span>
                      <span className="text-slate-100">{scanPreview.with_fits}</span>
                      <span className="text-slate-400">With JPEG:</span>
                      <span className="text-slate-100">{scanPreview.with_jpeg}</span>
                    </div>
                    {scanPreview.sample_files.length > 0 && (
                      <div className="mt-3">
                        <p className="text-slate-400 text-xs mb-1">Sample files:</p>
                        <div className="max-h-24 overflow-y-auto">
                          {scanPreview.sample_files.slice(0, 5).map((file, idx) => (
                            <p key={idx} className="text-xs text-slate-300 truncate">
                              {file.name}
                              {file.is_stacked && (
                                <span className="text-teal-400 ml-1">(stacked)</span>
                              )}
                            </p>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                )}

                {/* Scan Results */}
                {scanResult && (
                  <div className="bg-slate-900 rounded-lg p-4 space-y-2">
                    <h4 className="font-medium text-slate-100">Import Complete</h4>
                    <div className="grid grid-cols-2 gap-2 text-sm">
                      <span className="text-slate-400">Images imported:</span>
                      <span className="text-teal-400">{scanResult.images_imported}</span>
                      <span className="text-slate-400">Collections created:</span>
                      <span className="text-teal-400">{scanResult.collections_created}</span>
                      <span className="text-slate-400">Images skipped:</span>
                      <span className="text-amber-400">{scanResult.images_skipped}</span>
                    </div>
                    {scanResult.errors.length > 0 && (
                      <div className="mt-3">
                        <p className="text-red-400 text-xs mb-1">
                          Errors ({scanResult.errors.length}):
                        </p>
                        <div className="max-h-24 overflow-y-auto">
                          {scanResult.errors.slice(0, 5).map((error, idx) => (
                            <p key={idx} className="text-xs text-red-300">
                              {error}
                            </p>
                          ))}
                        </div>
                      </div>
                    )}
                  </div>
                )}
              </div>
              <DialogFooter className="flex gap-2">
                <Button
                  variant="outline"
                  onClick={() => setIsScanDialogOpen(false)}
                  className="bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40"
                >
                  {scanResult ? "Close" : "Cancel"}
                </Button>
                {!scanResult && (
                  <>
                    <Button
                      variant="outline"
                      onClick={handlePreviewScan}
                      disabled={!scanDirectory || isPreviewing}
                      className="bg-slate-700 border-slate-600 hover:bg-slate-600"
                    >
                      {isPreviewing ? (
                        <>
                          <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                          Previewing...
                        </>
                      ) : (
                        "Preview"
                      )}
                    </Button>
                    <Button
                      onClick={handleBulkScan}
                      disabled={!scanDirectory || isScanning}
                    >
                      {isScanning ? (
                        <>
                          <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                          Importing...
                        </>
                      ) : (
                        "Import"
                      )}
                    </Button>
                  </>
                )}
              </DialogFooter>
            </DialogContent>
          </Dialog>
          )}

          {/* New Collection Dialog */}
          <Dialog open={isDialogOpen} onOpenChange={setIsDialogOpen}>
          <DialogTrigger asChild>
            <Button variant="outline" className="bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40">
              <Plus className="w-4 h-4 mr-2" />
              New Collection
            </Button>
          </DialogTrigger>
          <DialogContent className="bg-slate-800 border-slate-700 text-slate-100 sm:max-w-[425px]">
            <DialogHeader>
              <DialogTitle>Create New Collection</DialogTitle>
              <DialogDescription className="text-slate-400">
                Create a new collection to organize your astronomy observations and photos.
              </DialogDescription>
            </DialogHeader>
            <div className="space-y-4 py-4">
              <div className="space-y-2">
                <Label htmlFor="name">Collection Name</Label>
                <Input
                  id="name"
                  value={newCollectionName}
                  onChange={(e) => setNewCollectionName(e.target.value)}
                  placeholder="e.g., M31 Andromeda Galaxy"
                  className="bg-slate-700 border-slate-600"
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor="description">Description</Label>
                <Textarea
                  id="description"
                  value={newCollectionDescription}
                  onChange={(e) => setNewCollectionDescription(e.target.value)}
                  placeholder="Add a description of your observation session..."
                  className="bg-slate-700 border-slate-600 resize-none"
                />
                <p className="text-xs text-slate-500">Optional. Supports markdown formatting.</p>
              </div>
              <div className="space-y-2">
                <Label htmlFor="session_date">Session Date</Label>
                <Input
                  id="session_date"
                  type="date"
                  value={newCollectionSessionDate}
                  onChange={(e) => setNewCollectionSessionDate(e.target.value)}
                  className="bg-slate-700 border-slate-600"
                />
                <p className="text-xs text-slate-500">Date of your observation session</p>
              </div>
              <div className="space-y-2">
                <Label htmlFor="template">Collection Type</Label>
                <Select value={newCollectionTemplate} onValueChange={setNewCollectionTemplate}>
                  <SelectTrigger className="w-full bg-slate-700 border-slate-600">
                    <SelectValue placeholder="Select type" />
                  </SelectTrigger>
                  <SelectContent className="bg-slate-700 border-slate-600">
                    <SelectItem value="general">General Collection</SelectItem>
                    <SelectItem value="astrolog">Observation Log</SelectItem>
                    <SelectItem value="messier">Messier Catalog</SelectItem>
                    <SelectItem value="caldwell">Caldwell Catalog</SelectItem>
                    <SelectItem value="ngc">NGC Catalog</SelectItem>
                  </SelectContent>
                </Select>
                <p className="text-xs text-slate-500">Choose the type of collection to organize your content</p>
              </div>
              <div className="space-y-2">
                <Label htmlFor="visibility">Visibility</Label>
                <Select value={newCollectionVisibility} onValueChange={setNewCollectionVisibility}>
                  <SelectTrigger className="w-full bg-slate-700 border-slate-600">
                    <SelectValue placeholder="Select visibility" />
                  </SelectTrigger>
                  <SelectContent className="bg-slate-700 border-slate-600">
                    <SelectItem value="private">Private</SelectItem>
                    <SelectItem value="public">Public</SelectItem>
                  </SelectContent>
                </Select>
                <p className="text-xs text-slate-500">Private collections are only visible to you</p>
              </div>
              <div className="space-y-2">
                <Label htmlFor="tags">Tags</Label>
                <Input
                  id="tags"
                  value={newCollectionTags}
                  onChange={(e) => setNewCollectionTags(e.target.value)}
                  placeholder="galaxy, deep-sky, widefield"
                  className="bg-slate-700 border-slate-600"
                />
                <p className="text-xs text-slate-500">Optional. Enter comma-separated tags to categorize your collection.</p>
              </div>
            </div>
            <DialogFooter>
              <Button
                variant="outline"
                onClick={() => setIsDialogOpen(false)}
                className="bg-transparent border-slate-600 text-slate-100 hover:bg-slate-700/40"
              >
                Cancel
              </Button>
              <Button
                onClick={handleCreateCollection}
                disabled={!newCollectionName.trim() || createCollection.isPending}
              >
                {createCollection.isPending ? "Creating..." : "Create Collection"}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
        </div>
      </div>

      {/* Description */}
      <p className="text-slate-300 mb-4 max-w-4xl">
        Daily observation logs. Photos and some commentary. Most of these include just the raw,
        out-of-scope photos without any formal processing. At times, it may include a combination
        of out-of-scope and post-processed photos. But they will always be clearly marked.
      </p>

      {/* Total Stats Summary */}
      {!isLoadingCollectionData && totalStats.imageCount > 0 && (
        <div className="flex flex-wrap gap-4 mb-6 text-sm">
          <div className="flex items-center gap-2 bg-slate-800 px-3 py-2 rounded-lg">
            <span className="text-slate-400">Total Images:</span>
            <span className="text-slate-100 font-medium">{totalStats.imageCount}</span>
          </div>
          <div className="flex items-center gap-2 bg-slate-800 px-3 py-2 rounded-lg">
            <Clock className="w-4 h-4 text-teal-400" />
            <span className="text-slate-400">Total Imaging Time:</span>
            <span className="text-slate-100 font-medium">{formatDuration(totalStats.totalExposureSeconds)}</span>
          </div>
          {totalStats.plateSolvedCount > 0 && (
            <div className="flex items-center gap-2 bg-slate-800 px-3 py-2 rounded-lg">
              <Compass className="w-4 h-4 text-teal-400" />
              <span className="text-slate-400">Plate Solved:</span>
              <span className="text-slate-100 font-medium">{totalStats.plateSolvedCount}</span>
            </div>
          )}
        </div>
      )}

      {/* Tag Filters */}
      {allTags.length > 0 && (
        <div className="mb-8">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-slate-400 text-sm mr-2">Filter by tag:</span>
            {allTags.map((tag) => (
              <button
                key={tag}
                onClick={() => toggleTag(tag)}
                className={`px-3 py-1 rounded-full text-sm transition-colors ${
                  selectedTags.includes(tag)
                    ? "bg-teal-600 text-slate-100"
                    : "bg-slate-700 text-slate-300 hover:bg-slate-600"
                }`}
              >
                {tag}
              </button>
            ))}
            {selectedTags.length > 0 && (
              <button
                onClick={clearTagFilters}
                className="px-3 py-1 rounded-full text-sm bg-slate-800 text-slate-400 hover:bg-slate-700 hover:text-slate-100 transition-colors"
              >
                Clear filters
              </button>
            )}
          </div>
          {selectedTags.length > 0 && (
            <p className="text-slate-500 text-sm mt-2">
              Showing {filteredCollections.length} collection{filteredCollections.length !== 1 ? "s" : ""} with tag{selectedTags.length > 1 ? "s" : ""}: {selectedTags.join(", ")}
            </p>
          )}
        </div>
      )}

      {/* Collections */}
      {isLoading || isLoadingCollectionData ? (
        <div className="space-y-8">
          {/* Skeleton for monthly group */}
          <div>
            <div className="sticky top-14 z-10 bg-slate-900/95 backdrop-blur border-b border-border py-2.5 mb-4">
              <Skeleton className="h-6 w-40" />
            </div>
            <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-6">
              {[1, 2, 3, 4, 5, 6].map((i) => (
                <CollectionCardSkeleton key={i} />
              ))}
            </div>
          </div>
        </div>
      ) : observationCollections.length === 0 ? (
        <div className="text-center py-12 rounded-lg bg-slate-800/50">
          <FolderOpen className="w-12 h-12 mx-auto mb-4 text-slate-500" />
          <p className="text-slate-400 mb-2">No observation logs yet</p>
          <p className="text-sm text-slate-500">
            {isTauri()
              ? "Create a new observation or scan a directory to import images."
              : "Create a new observation, or push images from the Astra desktop app."}
          </p>
        </div>
      ) : (
        <div className="space-y-8">
          {/* Favorites section - shown at the top */}
          {favoriteCollections.length > 0 && (
            <div>
              <div className="sticky top-14 z-10 bg-slate-900/95 backdrop-blur border-b border-border py-2.5 mb-4">
                <h2 className="font-serif text-xl font-light tracking-wide text-amber-300 flex items-center gap-2">
                  <svg className="w-5 h-5 fill-current" viewBox="0 0 20 20">
                    <path d="M10 15l-5.878 3.09 1.123-6.545L.489 6.91l6.572-.955L10 0l2.939 5.955 6.572.955-4.756 4.635 1.123 6.545z" />
                  </svg>
                  Favorites
                </h2>
              </div>
              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-6">
                {favoriteCollections.map((collection) => (
                  <CollectionCard
                    key={collection.id}
                    collection={collection}
                    imageCount={getImageCount(collection.id)}
                    plateSolvedCount={getPlateSolvedCount(collection.id)}
                    totalExposure={getTotalExposure(collection.id)}
                    previewImage={getPreviewImage(collection.id)}
                    onRefresh={refetch}
                  />
                ))}
              </div>
            </div>
          )}

          {/* Monthly grouped collections */}
          {Object.entries(groupedCollections).map(([monthYear, monthCollections]) => (
            <div key={monthYear}>
              {/* Month header - sticky below the main header (h-14 = 3.5rem) */}
              <div className="sticky top-14 z-10 bg-slate-900/95 backdrop-blur border-b border-border py-2.5 mb-4">
                <h2 className="font-serif text-xl font-light tracking-wide text-slate-100">{monthYear}</h2>
              </div>

              {/* Collection cards grid */}
              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-6">
                {monthCollections.map((collection) => (
                  <CollectionCard
                    key={collection.id}
                    collection={collection}
                    imageCount={getImageCount(collection.id)}
                    plateSolvedCount={getPlateSolvedCount(collection.id)}
                    totalExposure={getTotalExposure(collection.id)}
                    previewImage={getPreviewImage(collection.id)}
                    onRefresh={refetch}
                  />
                ))}
              </div>
            </div>
          ))}
        </div>
      )}

      {/* Sky Coverage Map Sheet */}
      <SkyMapSheet
        open={skyMapOpen}
        onOpenChange={setSkyMapOpen}
        images={skyMapFootprints}
        title="Sky Coverage"
        collectionColors={skyMapCollectionColors}
        unsolvedImages={skyMapUnsolvedImages}
        onSolveComplete={() => {
          refetchSkyMap();
          refetch();
        }}
      />
    </div>
  );
}

function CollectionCardSkeleton() {
  return (
    <div>
      <div className="overflow-hidden rounded-lg">
        {/* Image area skeleton */}
        <div className="relative aspect-[4/3] bg-slate-700">
          {/* Title skeleton */}
          <div className="absolute top-0 left-0 right-0 p-3">
            <Skeleton className="h-5 w-3/4" />
          </div>
          {/* Bottom info bar skeleton */}
          <div className="absolute bottom-0 left-0 right-0 p-3 flex items-end justify-between">
            <Skeleton className="h-6 w-20" />
            <Skeleton className="h-5 w-16" />
          </div>
        </div>
      </div>
      {/* Date skeleton */}
      <div className="flex justify-center mt-2">
        <Skeleton className="h-4 w-32" />
      </div>
    </div>
  );
}

function CollectionCard({
  collection,
  imageCount,
  plateSolvedCount,
  totalExposure,
  previewImage,
  onRefresh,
}: {
  collection: Collection;
  imageCount: number;
  plateSolvedCount: number;
  totalExposure: number;
  previewImage: Image | null;
  onRefresh: () => void;
}) {
  const tags = parseTags(collection.tags);
  const updateCollection = useUpdateCollection();
  const deleteCollection = useDeleteCollection();

  const handleToggleFavorite = async (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    try {
      await updateCollection.mutateAsync({
        id: collection.id,
        favorite: !collection.favorite,
      });
      toast.success(
        collection.favorite
          ? `Removed ${collection.name} from favorites`
          : `Added ${collection.name} to favorites`
      );
    } catch (err) {
      toast.error("Failed to update collection");
    }
  };

  const handleToggleArchived = async (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    try {
      await updateCollection.mutateAsync({
        id: collection.id,
        archived: !collection.archived,
      });
      toast.success(
        collection.archived
          ? `Unarchived ${collection.name}`
          : `Archived ${collection.name}`
      );
      onRefresh();
    } catch (err) {
      toast.error("Failed to update collection");
    }
  };

  const handleDelete = async (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (!confirm(`Delete "${collection.name}"? This cannot be undone.`)) return;
    try {
      await deleteCollection.mutateAsync(collection.id);
      toast.success(`Deleted ${collection.name}`);
    } catch (err) {
      toast.error("Failed to delete collection");
    }
  };

  // Try to get session date from metadata, fall back to created_at
  const getSessionDate = (): Date => {
    if (collection.metadata) {
      try {
        const meta = JSON.parse(collection.metadata);
        if (meta.session_date) {
          return new Date(meta.session_date);
        }
      } catch {
        // Ignore parse errors
      }
    }
    return new Date(collection.created_at);
  };

  const date = getSessionDate();
  const formattedDate = date.toLocaleDateString("en-US", {
    weekday: "short",
    month: "short",
    day: "numeric",
    year: "numeric",
  });

  return (
    <div>
      <div className="overflow-hidden rounded-xl border border-border transition-all hover:scale-[1.01] hover:border-indigo-500/40 cursor-pointer relative">
        {/* Clickable area - the entire card except the menu */}
        <Link to={`/collections/${collection.id}`} className="block">
          {/* Image area */}
          <div className="relative aspect-[4/3] bg-slate-700">
            {/* Preview thumbnail */}
            {/* A card this size shows the pixels of the 256 px
                thumbnail: the daemon's card-sized picture instead */}
            {previewImage?.thumbnail && (
              <img
                src={cardImageSrc(previewImage)}
                alt={collection.name}
                loading="lazy"
                decoding="async"
                className="absolute inset-0 w-full h-full object-cover"
              />
            )}

            {/* Favorite indicator */}
            {collection.favorite && (
              <div className="absolute top-2 right-12 text-amber-400">
                <svg className="w-5 h-5 fill-current" viewBox="0 0 20 20">
                  <path d="M10 15l-5.878 3.09 1.123-6.545L.489 6.91l6.572-.955L10 0l2.939 5.955 6.572.955-4.756 4.635 1.123 6.545z" />
                </svg>
              </div>
            )}

            {/* Collection title overlay */}
            <div className="absolute top-0 left-0 right-0 p-3 bg-gradient-to-b from-black/60 to-transparent">
              <h3 className="font-semibold text-slate-100 pr-8">{collection.name}</h3>
            </div>

            {/* Empty collection placeholder */}
            {imageCount === 0 && (
              <div className="absolute inset-0 flex items-center justify-center">
                <span className="text-slate-400 text-lg">Empty collection</span>
              </div>
            )}

            {/* Bottom info bar */}
            <div className="absolute bottom-0 left-0 right-0 p-3 bg-gradient-to-t from-black/60 to-transparent flex items-end justify-between">
              {/* Photo count, exposure time, and plate-solved count */}
              <div className="flex gap-2 flex-wrap">
                <span className="bg-slate-800/90 text-slate-100 text-sm px-2 py-1 rounded">
                  {imageCount} photo{imageCount !== 1 ? "s" : ""}
                </span>
                {totalExposure > 0 && (
                  <span
                    className="bg-slate-800/90 text-slate-100 text-sm px-2 py-1 rounded flex items-center gap-1"
                    title="Total imaging time"
                  >
                    <Clock className="w-3.5 h-3.5 text-teal-400" />
                    {formatDuration(totalExposure)}
                  </span>
                )}
                {plateSolvedCount > 0 && (
                  <span
                    className="bg-teal-600/90 text-slate-100 text-sm px-2 py-1 rounded flex items-center gap-1"
                    title={`${plateSolvedCount} plate solved`}
                  >
                    <Compass className="w-3.5 h-3.5" />
                    {plateSolvedCount}
                  </span>
                )}
              </div>

              {/* Tags */}
              {tags.length > 0 && (
                <div className="flex gap-1">
                  {tags.slice(0, 2).map((tag) => (
                    <span
                      key={tag}
                      className="bg-teal-600/80 text-slate-100 text-xs px-2 py-1 rounded"
                    >
                      {tag}
                    </span>
                  ))}
                </div>
              )}
            </div>
          </div>
        </Link>

        {/* Menu - positioned outside the Link to prevent navigation */}
        <div className="absolute top-2 right-2 z-10">
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button className="p-1 rounded hover:bg-white/20 transition-colors bg-black/30">
                <MoreHorizontal className="h-5 w-5 text-slate-100" />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="bg-slate-800 border-slate-700">
              <DropdownMenuItem onClick={handleToggleFavorite} className="text-slate-100 hover:bg-slate-700">
                {collection.favorite ? "Remove from Favorites" : "Add to Favorites"}
              </DropdownMenuItem>
              <DropdownMenuItem onClick={handleToggleArchived} className="text-slate-100 hover:bg-slate-700">
                {collection.archived ? "Unarchive" : "Archive"}
              </DropdownMenuItem>
              <DropdownMenuItem onClick={handleDelete} className="text-red-400 hover:bg-slate-700">
                Delete
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>
      {/* Date below the card */}
      <p className="text-center text-slate-400 text-sm mt-2">{formattedDate}</p>
    </div>
  );
}

/**
 * Get session date from collection metadata or fall back to created_at
 */
function getCollectionSessionDate(collection: Collection): Date {
  if (collection.metadata) {
    try {
      const meta = JSON.parse(collection.metadata);
      if (meta.session_date) {
        return new Date(meta.session_date);
      }
    } catch {
      // Ignore parse errors
    }
  }
  return new Date(collection.created_at);
}

/**
 * Group collections by month/year based on session date
 */
function groupCollectionsByMonth(
  collections: Collection[]
): Record<string, Collection[]> {
  const grouped: Record<string, Collection[]> = {};

  // Sort collections by session date (newest first)
  const sorted = [...collections].sort(
    (a, b) => getCollectionSessionDate(b).getTime() - getCollectionSessionDate(a).getTime()
  );

  for (const collection of sorted) {
    const date = getCollectionSessionDate(collection);
    const monthYear = date.toLocaleDateString("en-US", {
      month: "long",
      year: "numeric",
    });

    if (!grouped[monthYear]) {
      grouped[monthYear] = [];
    }
    grouped[monthYear].push(collection);
  }

  return grouped;
}

/**
 * Image Viewer Page - View and manage individual images
 */

import { useState, useEffect, useMemo, useRef, useCallback } from "react";
import { useParams, useNavigate, useSearchParams, Link } from "react-router-dom";
import { toast } from "sonner";
import { marked } from "marked";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  HttpError,
  imageApi,
  isServerBusy,
  isTauri,
  listen,
  plateSolveApi,
  skymapApi,
  type CatalogObject,
  type ProcessImageResponse,
} from "@/lib/tauri/commands";
import { dialogStart, stretchStart } from "@/lib/recipe/recipe";
import { defaultList, listStart } from "@/lib/recipe/step-list";
import { isSolveWcs, objectsOfStoredSolve, queryObjectsInFovClient } from "@/lib/solve-annotations";
import { buildChainEntries } from "@/lib/solver-config";
import { ProcessForm } from "@/components/ProcessForm";
import { StretchPreview } from "@/components/StretchPreview";
import type { StepFault } from "@/components/StepListPanel";
import { CompositeEditor } from "@/components/CompositeEditor";
import { ChannelStrip, CompositeLinks } from "@/components/ChannelStrip";
import { compositePrep, compositeView, isComposite } from "@/lib/composites";
import { CropBar, CropOverlay } from "@/components/CropTool";
import { RefineControl } from "@/components/RefineControl";
import { AdjustPanel, AdjustRow } from "@/components/AdjustPanel";
import { VersionsList } from "@/components/VersionsList";
import { VersionCompare } from "@/components/VersionCompare";
import { useVersions, versionKeys } from "@/hooks/use-versions";
import { linearBase, metadataForTweak, versionTitle, type Version } from "@/lib/versions";
import { refineView } from "@/lib/refine";
import { croppedPixel, shownSolve } from "@/lib/cropped-solve";
import {
  WHOLE,
  frameSize,
  isWholeFrame,
  minFractions,
  parseCropRect,
  sameRect,
  shownRegion,
  toFrameRect,
  type CropRect,
  type Selection,
} from "@/lib/crop";
import { useSettings } from "@/hooks/useSettings";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { Badge } from "@/components/ui/badge";
import { Card, CardAction, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogDescription,
} from "@/components/ui/dialog";
import {
  ArrowLeft,
  Calendar,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Compass,
  Crop,
  Edit,
  Eye,
  EyeOff,
  ImageIcon,
  Loader2,
  Map,
  MapPin,
  MoreHorizontal,
  RefreshCw,
  Save,
  SlidersHorizontal,
  Sparkles,
  Star,
  Tag,
  Trash2,
  Upload,
  Wand2,
} from "lucide-react";
import { Switch } from "@/components/ui/switch";
import { useQueryClient } from "@tanstack/react-query";
import { useImage, useUpdateImage, useDeleteImage, useCollectionImages, imageKeys } from "@/hooks/use-images";
import { useEquipment } from "@/contexts/EquipmentContext";

// Calculate focal length from pixel size and pixel scale
// Formula: focal_length_mm = 206.265 * pixel_size_microns / pixel_scale_arcsec
function calculateFocalLength(pixelSizeMicrons: number, pixelScaleArcsec: number): number {
  return (206.265 * pixelSizeMicrons) / pixelScaleArcsec;
}

// Convert decimal degrees RA to HMS (hours, minutes, seconds) string
function raToHMS(raDeg: number): string {
  // RA: 360 degrees = 24 hours
  const totalHours = raDeg / 15;
  const hours = Math.floor(totalHours);
  const minutesDecimal = (totalHours - hours) * 60;
  const minutes = Math.floor(minutesDecimal);
  const seconds = (minutesDecimal - minutes) * 60;
  return `${hours}h ${minutes}m ${seconds.toFixed(1)}s`;
}

// Convert decimal degrees Dec to DMS (degrees, arcminutes, arcseconds) string
function decToDMS(decDeg: number): string {
  const sign = decDeg >= 0 ? "+" : "-";
  const absDec = Math.abs(decDeg);
  const degrees = Math.floor(absDec);
  const arcminutesDecimal = (absDec - degrees) * 60;
  const arcminutes = Math.floor(arcminutesDecimal);
  const arcseconds = (arcminutesDecimal - arcminutes) * 60;
  return `${sign}${degrees}° ${arcminutes}′ ${arcseconds.toFixed(1)}″`;
}

export default function ImageViewerPage() {
  const { id } = useParams<{ id: string }>();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const { developerMode } = useSettings();

  // Collection context for prev/next navigation
  const collectionId = searchParams.get("cid");
  const { data: collectionImagesNav = [] } = useCollectionImages(collectionId || "");
  const navIndex = collectionImagesNav.findIndex((img) => img.id === id);
  const prevImage = navIndex > 0 ? collectionImagesNav[navIndex - 1] : null;
  const nextImage =
    navIndex >= 0 && navIndex < collectionImagesNav.length - 1 ? collectionImagesNav[navIndex + 1] : null;
  const [isEditing, setIsEditing] = useState(false);
  const [editSummary, setEditSummary] = useState("");
  const [editDescription, setEditDescription] = useState("");
  const [editTags, setEditTags] = useState("");
  const [editLocation, setEditLocation] = useState("");
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false);
  const [isRegenerating, setIsRegenerating] = useState(false);
  const [imageVersion, setImageVersion] = useState(0);
  // Web: attaching a rendition processed outside Astra, and the confirm
  // step when an Astra action would replace one (daemon answers 409)
  const [isAttaching, setIsAttaching] = useState(false);
  const renditionInputRef = useRef<HTMLInputElement>(null);
  const [replaceExternalPrompt, setReplaceExternalPrompt] = useState<(() => Promise<unknown>) | null>(null);
  const [imageDataUrl, setImageDataUrl] = useState<string | null>(null);
  const [isLoadingImage, setIsLoadingImage] = useState(false);
  const [plateSolveDialogOpen, setPlateSolveDialogOpen] = useState(false);
  const [isPlateSolving, setIsPlateSolving] = useState(false);
  const [plateSolveApiKey, setPlateSolveApiKey] = useState(() => {
    return localStorage.getItem("astrometry_api_key") || "";
  });
  const [plateSolveSolver] = useState(() => {
    return localStorage.getItem("plate_solve_solver") || "nova";
  });
  const [localAstrometryUrl] = useState(() => {
    return localStorage.getItem("local_astrometry_url") || "";
  });
  const [catalogObjects, setCatalogObjects] = useState<CatalogObject[]>([]);
  const [objectsExpanded, setObjectsExpanded] = useState(false);
  const [showObjectOverlay, setShowObjectOverlay] = useState(false);
  const [magLimit, setMagLimit] = useState(15);
  const [imageDisplaySize, setImageDisplaySize] = useState({ width: 0, height: 0 });
  const imageContainerRef = useRef<HTMLDivElement>(null);
  const [skymapImage, setSkymapImage] = useState<string | null>(null);
  const [isLoadingSkymap, setIsLoadingSkymap] = useState(false);
  const [skymapExpanded, setSkymapExpanded] = useState(false);
  // The one-run processing form, a section of the Adjust panel
  const [processOpen, setProcessOpen] = useState(false);
  const [detailsPanelOpen, setDetailsPanelOpen] = useState(true);
  // The Adjust panel: every tool that changes the picture, in one place
  const [adjustOpen, setAdjustOpen] = useState(false);
  const [liveStretch, setLiveStretch] = useState(false);
  // What the route said when it refused the live stretch's recipe
  const [stretchFault, setStretchFault] = useState<StepFault | null>(null);
  // The crop tool (web): the selection over the picture while it is open,
  // in fractions of the picture
  const [cropSelection, setCropSelection] = useState<Selection | null>(null);
  const [cropBusy, setCropBusy] = useState(false);
  const [cropError, setCropError] = useState<string | null>(null);

  // Zoom and pan state
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [isPanning, setIsPanning] = useState(false);
  const panStart = useRef({ x: 0, y: 0 });
  const panOrigin = useRef({ x: 0, y: 0 });

  const queryClient = useQueryClient();
  const { data: image, isLoading, error, refetch } = useImage(id || "");
  // The image's frame and the part of it the picture shows: its crop when
  // it has one (the daemon's pictures are already cut to it), else all
  const cropFrame = useMemo(() => frameSize(image?.metadata), [image?.metadata]);
  // Versions of the picture (`@/lib/versions`): one the owner is looking
  // at in place of the default, and two being compared
  const versions = useVersions(image);
  const [viewedId, setViewedId] = useState<string | null>(null);
  const [comparing, setComparing] = useState<{ a: string; b: string } | null>(null);
  const versionById = (versionId: string | null | undefined): Version | null =>
    versions.data?.versions.find((v) => v.id === versionId && !v.stale) ?? null;
  // Gone from the list, or the default now: there is nothing else to view
  const viewedCandidate = versionById(viewedId);
  const viewed = viewedCandidate && !viewedCandidate.is_default ? viewedCandidate : null;
  const compared = comparing
    ? { a: versionById(comparing.a), b: versionById(comparing.b) }
    : null;
  // A version whose recipe an editor was opened on ("Tweak"): the editors
  // then start from it in place of the last run, for as long as one is open
  const [tweakFromId, setTweakFromId] = useState<string | null>(null);
  const tweakFrom = versionById(tweakFromId);
  // ... and, for a refined version whose pass kept its linear data, the
  // data the live stretch starts from in place of the original
  const tweakLinear = useMemo(() => (tweakFrom ? linearBase(tweakFrom) : null), [tweakFrom]);
  const editorMetadata = useMemo(
    () => (tweakFrom ? metadataForTweak(image?.metadata, tweakFrom) : image?.metadata),
    [image?.metadata, tweakFrom],
  );
  useEffect(() => {
    if (!liveStretch && !processOpen) setTweakFromId(null);
  }, [liveStretch, processOpen]);
  useEffect(() => {
    setViewedId(null);
    setComparing(null);
    setTweakFromId(null);
  }, [id]);
  const cropRegion = useMemo(
    () => cropFrame && shownRegion(cropFrame, parseCropRect(image?.crop_rect)),
    [cropFrame, image?.crop_rect],
  );
  const isCropped = !!cropFrame && !!cropRegion && !isWholeFrame(cropRegion, cropFrame);
  // The editors and the crop tool are not open together, and the tool
  // does not follow to another image
  useEffect(() => {
    if (liveStretch) setCropSelection(null);
  }, [liveStretch]);
  useEffect(() => {
    setCropSelection(null);
    setCropError(null);
  }, [id]);
  const updateImage = useUpdateImage();
  const deleteImage = useDeleteImage();
  const { equipmentSets } = useEquipment();

  // Check for action query param (e.g., ?action=platesolve)
  useEffect(() => {
    const action = searchParams.get("action");
    if (action === "platesolve" && image?.id) {
      setPlateSolveDialogOpen(true);
      // Clear the query param so it doesn't re-trigger
      setSearchParams({}, { replace: true });
    }
  }, [searchParams, image?.id, setSearchParams]);

  // Fetch full image data from backend
  useEffect(() => {
    if (image?.id) {
      setIsLoadingImage(true);
      imageApi.getData(image.id)
        .then((dataUrl) => {
          setImageDataUrl(dataUrl);
        })
        .catch((err) => {
          console.error("Failed to load image:", err);
          // Fallback to thumbnail if available
          if (image.thumbnail) {
            setImageDataUrl(image.thumbnail);
          }
        })
        .finally(() => {
          setIsLoadingImage(false);
        });
    }
  }, [image?.id, image?.thumbnail, imageVersion]);

  // Parse markdown description - must be before any early returns
  const descriptionHtml = useMemo(() => {
    if (!image?.description) return "";
    return marked.parse(image.description, { async: false }) as string;
  }, [image?.description]);

  // Parse existing annotations when image loads
  useEffect(() => {
    if (image?.annotations) {
      try {
        const parsed = JSON.parse(image.annotations) as CatalogObject[];
        setCatalogObjects(parsed);
      } catch {
        setCatalogObjects([]);
      }
    } else {
      // Web: a plate solution with no objects placed by it yet — a
      // composite that took its solution from a stack (or whose frame
      // moved since), a stack solved from its composite's page. Place
      // them now, from the bundled catalogs, and keep them.
      const placed = !isTauri() && image ? objectsOfStoredSolve(image.metadata) : null;
      setCatalogObjects(placed ?? []);
      if (image && placed && placed.length > 0) {
        imageApi
          .update({ id: image.id, annotations: JSON.stringify(placed) })
          .catch((e) => console.error("Failed to persist annotations:", e));
      }
    }
  }, [image?.id, image?.annotations, image?.metadata]);

  // Parse plate solve metadata. The stored solution is of the whole
  // frame; the picture of a cropped image shows only the crop, so what is
  // used here (centre, field, WCS) is the solution fitted to it
  const plateSolveInfo = useMemo(() => {
    if (!image?.metadata) return null;
    try {
      const metadata = JSON.parse(image.metadata);
      return shownSolve(metadata.plate_solve, image);
    } catch {
      return null;
    }
  }, [image?.metadata, image?.crop_rect]);
  // The sky map drawn for this image shows its footprint
  useEffect(() => {
    setSkymapImage(null);
  }, [image?.crop_rect]);

  // Calculate focal length from plate solve pixel scale and camera pixel size
  const calculatedFocalLength = useMemo(() => {
    if (!plateSolveInfo?.pixel_scale) return null;

    // Try to find a camera with pixel size from equipment sets
    for (const eqSet of equipmentSets) {
      if (eqSet.camera?.pixelSize) {
        return calculateFocalLength(eqSet.camera.pixelSize, plateSolveInfo.pixel_scale);
      }
    }
    return null;
  }, [plateSolveInfo, equipmentSets]);

  // Keyboard navigation for collection context (left/right arrows)
  useEffect(() => {
    if (!collectionId) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      // Don't navigate when typing in inputs
      if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
      if (e.key === "ArrowLeft" && prevImage) {
        navigate(`/i/${prevImage.id}?cid=${collectionId}`);
      } else if (e.key === "ArrowRight" && nextImage) {
        navigate(`/i/${nextImage.id}?cid=${collectionId}`);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [collectionId, prevImage, nextImage, navigate]);

  // Track displayed image size for overlay (updates on resize)
  const imgRef = useRef<HTMLImageElement | null>(null);
  useEffect(() => {
    const img = imageContainerRef.current?.querySelector("img");
    if (!img) return;
    imgRef.current = img;

    const observer = new ResizeObserver(() => {
      setImageDisplaySize({ width: img.clientWidth, height: img.clientHeight });
    });
    observer.observe(img);
    return () => observer.disconnect();
  }, [imageDataUrl]);

  // Calculate pixel position for a celestial object
  // Uses precomputed WCS pixel positions when available, falls back to projection math
  const calculateObjectPosition = useCallback(
    (objRa: number, objDec: number, pixelX?: number, pixelY?: number) => {
      if (!plateSolveInfo || !imageDisplaySize.width || !imageDisplaySize.height) {
        return null;
      }

      // Use precomputed WCS pixel positions if available
      if (pixelX != null && pixelY != null) {
        // pixelX/pixelY are in FITS pixel coords (origin at bottom-left per FITS convention)
        // We need the FITS image dimensions from the plate solve metadata
        // NAXIS1 and NAXIS2 may be in the image metadata
        let fitsW = 0, fitsH = 0;
        if (image?.metadata) {
          try {
            const meta = JSON.parse(image.metadata);
            const parseIntVal = (v: unknown): number => {
              if (v == null) return 0;
              const s = String(v);
              const m = s.match(/IntegerNumber\((\d+)\)/);
              return m ? parseInt(m[1]) : (parseInt(s) || 0);
            };
            fitsW = parseIntVal(meta.NAXIS1);
            fitsH = parseIntVal(meta.NAXIS2);
          } catch { /* ignore */ }
        }
        if (fitsW <= 0 || fitsH <= 0) {
          // Fallback: estimate from pixel_scale and FOV
          const pixScale = plateSolveInfo.pixel_scale / 3600;
          fitsW = Math.round(plateSolveInfo.width_deg / pixScale);
          fitsH = Math.round(plateSolveInfo.height_deg / pixScale);
        }

        // Stored positions are in pixels of the whole frame. The picture
        // of a cropped image is the crop: measure from its corner, on its
        // size (one outside it falls outside the view box, and is dropped)
        if (isCropped && cropRegion) {
          const at = croppedPixel(pixelX, pixelY, cropRegion);
          pixelX = at.x;
          pixelY = at.y;
          fitsW = cropRegion.w;
          fitsH = cropRegion.h;
        }

        // The preview JPEG is generated by processinator which reads the FITS
        // and saves it — the preview's pixel layout matches the FITS layout
        // FITS Y increases upward, but the preview flips it (standard image convention)
        const vbH = 1000 * imageDisplaySize.height / imageDisplaySize.width;
        // astropy's world_to_pixel returns numpy array coords (0,0 = top-left)
        // which matches the preview image orientation — no flip needed
        const vbX = (pixelX / fitsW) * 1000;
        const vbY = (pixelY / fitsH) * vbH;

        if (vbX < -50 || vbX > 1050 || vbY < -50 || vbY > vbH + 50) return null;
        return { x: vbX, y: vbY };
      }

      const { center_ra, center_dec, width_deg, height_deg, rotation } = plateSolveInfo;
      const deg2rad = Math.PI / 180;

      // Gnomonic (TAN) projection — proper tangent plane projection
      const ra0 = center_ra * deg2rad;
      const dec0 = center_dec * deg2rad;
      const ra = objRa * deg2rad;
      const dec = objDec * deg2rad;

      const cosDec = Math.cos(dec);
      const sinDec = Math.sin(dec);
      const cosDec0 = Math.cos(dec0);
      const sinDec0 = Math.sin(dec0);
      const cosDeltaRa = Math.cos(ra - ra0);
      const sinDeltaRa = Math.sin(ra - ra0);

      // Distance from tangent point
      const sinD = sinDec0 * sinDec + cosDec0 * cosDec * cosDeltaRa;
      if (sinD <= 0) return null;

      // Standard coordinates (xi, eta) in radians
      const xi = (cosDec * sinDeltaRa) / sinD;
      const eta = (cosDec0 * sinDec - sinDec0 * cosDec * cosDeltaRa) / sinD;

      // Convert to degrees
      const xiDeg = xi / deg2rad;
      const etaDeg = eta / deg2rad;

      // The displayed image may have different orientation from the FITS
      // (e.g., portrait FITS displayed as landscape JPEG preview).
      // Use the displayed image aspect ratio to determine the mapping.
      const displayW = imageDisplaySize.width;
      const displayH = imageDisplaySize.height;
      const displayAspect = displayW / displayH;
      const fitsAspect = width_deg / height_deg;

      // Determine if the preview was transposed relative to FITS
      // If FITS is portrait (height > width) but display is landscape (width > height),
      // the axes are swapped
      const isTransposed = (fitsAspect < 1) !== (displayAspect < 1);

      // Apply rotation (PA = position angle of +Y from N through E)
      const rotRad = ((rotation || 0) * Math.PI) / 180;
      const cosR = Math.cos(rotRad);
      const sinR = Math.sin(rotRad);

      // Standard tangent plane to FITS pixel mapping:
      // dx_fits = -xi*sin(PA) + eta*cos(PA)
      // dy_fits = xi*cos(PA) + eta*sin(PA)
      const dxFits = -xiDeg * sinR + etaDeg * cosR;
      const dyFits = xiDeg * cosR + etaDeg * sinR;

      let fracX: number, fracY: number;
      if (isTransposed) {
        // FITS is portrait but displayed landscape — axes swapped and flipped
        fracX = 0.5 - dyFits / height_deg;
        fracY = 0.5 - dxFits / width_deg;
      } else {
        fracX = 0.5 + dxFits / width_deg;
        fracY = 0.5 - dyFits / height_deg;
      }

      // Check if within image bounds (with some margin)
      if (fracX < -0.1 || fracX > 1.1 || fracY < -0.1 || fracY > 1.1) {
        return null;
      }

      // Convert to viewBox coordinates (1000-wide, proportional height)
      const vbHeight = 1000 * imageDisplaySize.height / imageDisplaySize.width;
      return {
        x: fracX * 1000,
        y: fracY * vbHeight,
      };
    },
    [plateSolveInfo, imageDisplaySize, image, isCropped, cropRegion]
  );

  // Load skymap when plate solve info is available and expanded
  const loadSkymap = useCallback(async () => {
    if (!plateSolveInfo || isLoadingSkymap) return;

    setIsLoadingSkymap(true);
    try {
      // Generate a skymap centered on the image
      // Let Python auto-calculate FOV based on image dimensions (~2.5x)
      const result = await skymapApi.generate({
        centerRa: plateSolveInfo.center_ra,
        centerDec: plateSolveInfo.center_dec,
        imageWidth: plateSolveInfo.width_deg,
        imageHeight: plateSolveInfo.height_deg,
      });

      if (result.success && result.image) {
        setSkymapImage(result.image);
      } else {
        toast.error(result.error || "Failed to generate skymap");
      }
    } catch (err) {
      toast.error("Failed to generate skymap: " + (err as Error).message);
      console.error(err);
    } finally {
      setIsLoadingSkymap(false);
    }
  }, [plateSolveInfo, isLoadingSkymap]);

  // Handle plate solve
  const handlePlateSolve = async () => {
    if (!image) return;

    // Desktop only: the nova solver needs a key. The web app solves on
    // the server with tetra3 — no solver choice, no key.
    if (isTauri() && plateSolveSolver === "nova" && !plateSolveApiKey) {
      toast.error("Please enter an Astrometry.net API key");
      return;
    }

    // Save API key to localStorage
    if (plateSolveApiKey) {
      localStorage.setItem("astrometry_api_key", plateSolveApiKey);
    }

    setIsPlateSolving(true);
    setPlateSolveDialogOpen(false);

    try {
      // Try to extract hints from FITS headers for better solve performance.
      // Desktop only — the daemon extracts its own hints server-side.
      let solveHints: { scaleLower?: number; scaleUpper?: number; fovDeg?: number; hintRa?: number; hintDec?: number } = {};
      if (isTauri()) {
        try {
          const hints = await plateSolveApi.getSolveHints(image.id);
          if (hints.scaleLower) solveHints.scaleLower = hints.scaleLower;
          if (hints.scaleUpper) solveHints.scaleUpper = hints.scaleUpper;
          if (hints.fovDeg) solveHints.fovDeg = hints.fovDeg;
          if (hints.raHint) solveHints.hintRa = hints.raHint;
          if (hints.decHint) solveHints.hintDec = hints.decHint;
        } catch {
          // No hints available — solve blind
        }
      }

      const result = await plateSolveApi.solve({
        id: image.id,
        solver: plateSolveSolver,
        apiKey: plateSolveApiKey || undefined,
        apiUrl: localAstrometryUrl || undefined,
        tetra3DbPath: localStorage.getItem("tetra3_db_path") || undefined,
        fovEstimate: solveHints.fovDeg,
        scaleLower: solveHints.scaleLower,
        scaleUpper: solveHints.scaleUpper,
        hintRa: solveHints.hintRa,
        hintDec: solveHints.hintDec,
        queryCatalogs: true,
        timeout: 300,
        // Desktop: the configured fallback chain (Settings > Plate Solving)
        // overrides the single solver above when present
        solverChain: isTauri() ? buildChainEntries(300) : undefined,
      });

      if (result.success) {
        // Web: the daemon solves but doesn't annotate (no Python) —
        // compute objects-in-FOV from the bundled catalogs and persist
        // them like the desktop solve does.
        let objects = result.objects;
        if (!isTauri()) {
          objects = queryObjectsInFovClient(
            result.centerRa,
            result.centerDec,
            result.widthDeg,
            result.heightDeg,
            isSolveWcs(result.wcs) ? result.wcs : null,
            // The frame the solution is of: a composite's is cut to its
            // crop, so its reference pixel is not the frame's centre
            { width: result.imageWidth, height: result.imageHeight },
          );
          if (objects.length > 0) {
            try {
              await imageApi.update({
                id: image.id,
                annotations: JSON.stringify(objects),
              });
            } catch (e) {
              console.error("Failed to persist annotations:", e);
            }
          }
        }
        toast.success(`Plate solved in ${result.solveTime.toFixed(1)}s - found ${objects.length} objects`);
        setCatalogObjects(objects);
        // Refresh the image data to get updated metadata
        await refetch();
        // Clear any cached skymap so it regenerates with new data
        setSkymapImage(null);
      } else {
        toast.error(result.errorMessage || "Plate solve failed");
      }
    } catch (err: unknown) {
      // Handle different error formats from Tauri
      let errorMsg = "Unknown error";
      if (err instanceof Error) {
        errorMsg = err.message;
      } else if (typeof err === "string") {
        errorMsg = err;
      } else if (err && typeof err === "object" && "message" in err) {
        errorMsg = String((err as { message: unknown }).message);
      }
      toast.error("Plate solve failed: " + errorMsg);
      console.error("Plate solve error:", err);
    } finally {
      setIsPlateSolving(false);
    }
  };

  // Zoom/pan handlers
  // Wheel zoom only with Ctrl/⌘ held (a trackpad pinch arrives as a
  // ctrl+wheel too); a plain scroll keeps scrolling the page. The step is
  // proportional to the wheel delta, so a notch is ~5% and a trackpad's
  // stream of small deltas no longer races to 10×.
  useEffect(() => {
    const el = imageContainerRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (!(e.ctrlKey || e.metaKey)) return;
      e.preventDefault();
      const factor = Math.min(1.25, Math.max(0.8, Math.exp(-e.deltaY * 0.0005)));
      setZoom((z) => {
        const newZoom = Math.min(10, Math.max(1, z * factor));
        // Reset pan when zooming back to 1x
        if (newZoom <= 1) {
          setPan({ x: 0, y: 0 });
          return 1;
        }
        return newZoom;
      });
    };
    // Non-passive: the browser's own ctrl+wheel page zoom must be suppressed.
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [liveStretch, isLoadingImage, imageDataUrl]);

  const handlePanStart = useCallback((e: React.MouseEvent) => {
    if (zoom <= 1) return;
    e.preventDefault();
    setIsPanning(true);
    panStart.current = { x: e.clientX, y: e.clientY };
    panOrigin.current = { ...pan };
  }, [zoom, pan]);

  const handlePanMove = useCallback((e: React.MouseEvent) => {
    if (!isPanning) return;
    const dx = e.clientX - panStart.current.x;
    const dy = e.clientY - panStart.current.y;
    setPan({ x: panOrigin.current.x + dx, y: panOrigin.current.y + dy });
  }, [isPanning]);

  const handlePanEnd = useCallback(() => {
    setIsPanning(false);
  }, []);

  const resetZoom = useCallback(() => {
    setZoom(1);
    setPan({ x: 0, y: 0 });
  }, []);

  // Start editing mode
  const handleStartEdit = () => {
    if (image) {
      setEditSummary(image.summary || "");
      setEditDescription(image.description || "");
      setEditTags(image.tags || "");
      setEditLocation(image.location || "");
      setIsEditing(true);
    }
  };

  // Save edits
  const handleSave = async () => {
    if (!image) return;

    try {
      await updateImage.mutateAsync({
        id: image.id,
        summary: editSummary || undefined,
        description: editDescription || undefined,
        tags: editTags || undefined,
        location: editLocation || undefined,
      });
      toast.success("Image updated");
      setIsEditing(false);
    } catch (err) {
      toast.error("Failed to update image");
      console.error(err);
    }
  };

  // Toggle favorite
  const handleToggleFavorite = async () => {
    if (!image) return;

    try {
      await updateImage.mutateAsync({
        id: image.id,
        favorite: !image.favorite,
      });
      toast.success(image.favorite ? "Removed from favorites" : "Added to favorites");
    } catch (err) {
      toast.error("Failed to update favorite status");
      console.error(err);
    }
  };

  // Hide from / restore to the Images library listing (the image keeps
  // its collections and sharing)
  const handleToggleHidden = async () => {
    if (!image) return;
    try {
      await updateImage.mutateAsync({ id: image.id, hidden: !image.hidden });
      toast.success(image.hidden ? "Image shown in library again" : "Image hidden from library");
    } catch (err) {
      toast.error("Failed to update image");
      console.error(err);
    }
  };

  // metadata.rendition / metadata.processing, parsed once per row
  const renditionState = useMemo(() => {
    if (!image?.metadata) return { attached: false, external: false };
    try {
      const meta = JSON.parse(image.metadata);
      return {
        attached: !!meta?.rendition,
        external: meta?.processing?.engine === "external",
      };
    } catch {
      return { attached: false, external: false };
    }
  }, [image?.metadata]);

  const handleRevertRendition = async () => {
    if (!image) return;
    setIsRegenerating(true);
    try {
      const result = await imageApi.revertRendition(image.id);
      if (result.status === "skipped") {
        toast.info("The attached rendition is already the preview");
      } else {
        toast.success("Reverted to the attached rendition");
        await reloadServedPreview();
      }
    } catch (e) {
      toast.error("Failed to revert: " + (e instanceof Error ? e.message : String(e)));
    } finally {
      setIsRegenerating(false);
    }
  };

  // Where the editors open: on this image's last in-app processing when it
  // has one (metadata.processing, written by the daemon on every run)
  // On the web the live stretch carries the whole stored recipe (its own
  // steps and the ones it has no control for) and sends a recipe back; the
  // desktop commands take no recipe, so there it is the sliders alone
  const webStretch = useMemo(
    () => (isTauri() ? null : listStart(editorMetadata)),
    [editorMetadata],
  );
  const lastStretch = useMemo(
    () =>
      isTauri()
        ? stretchStart(editorMetadata)
        : webStretch && { ...webStretch, complete: true },
    [editorMetadata, webStretch],
  );
  const stretchSteps = useMemo(
    () => (isTauri() ? undefined : (webStretch?.list ?? defaultList())),
    [webStretch],
  );
  const lastDialog = useMemo(() => dialogStart(editorMetadata), [editorMetadata]);

  // Read default stretch from auto-import config in localStorage
  const defaultStretch = useMemo(() => {
    try {
      const saved = localStorage.getItem("auto_import_config");
      if (saved) {
        const cfg = JSON.parse(saved);
        return { bgPercent: cfg.stretchBgPercent ?? 0.15, sigma: cfg.stretchSigma ?? 3.0 };
      }
    } catch { /* ignore */ }
    return { bgPercent: 0.15, sigma: 3.0 };
  }, []);

  const STRETCH_PRESETS = [
    { label: "10% Bg, 3 sigma", bgPercent: 0.10, sigma: 3.0 },
    { label: "15% Bg, 3 sigma", bgPercent: 0.15, sigma: 3.0 },
    { label: "20% Bg, 3 sigma", bgPercent: 0.20, sigma: 3.0 },
    { label: "30% Bg, 2 sigma", bgPercent: 0.30, sigma: 2.0 },
  ];

  // Delete image
  // Listen for streaming preview-ready events
  useEffect(() => {
    const unlisten = listen<{ imageId: string; previewPath: string }>("preview-ready", (event) => {
      if (event.payload.imageId === id) {
        // Immediately show the new preview without waiting for command to return
        setImageVersion((v) => v + 1);
        setIsRegenerating(false);
      }
    });
    return () => { unlisten.then((fn) => fn()); };
  }, [id]);

  // The served preview changed on the server: drop the cached one and
  // refetch the row (its updated_at versions the preview URL)
  const reloadServedPreview = async () => {
    await refetch();
    setImageDataUrl(null);
    setImageVersion((v) => v + 1);
    queryClient.invalidateQueries({ queryKey: imageKeys.lists() });
  };

  // Open the editor a version's recipe belongs to, set to that recipe:
  // the live stretch when it can show the recipe, the Process form
  // otherwise. Apply makes a new version; nothing changes until then.
  const startTweak = (version: Version) => {
    if (!image) return;
    setViewedId(null);
    setCropSelection(null);
    setTweakFromId(version.id);
    if (canStretch && !isTauri() && (linearBase(version) || listStart(metadataForTweak(image.metadata, version)))) {
      setProcessOpen(false);
      setLiveStretch(true);
    } else {
      setLiveStretch(false);
      setAdjustOpen(true);
      setProcessOpen(true);
    }
  };

  // Make a version the picture everyone sees
  const makeVersionDefault = async (version: Version) => {
    if (!image) return;
    try {
      await imageApi.setDefaultVersion(image.id, version.id);
      setViewedId(null);
      await reloadServedPreview();
      await queryClient.invalidateQueries({ queryKey: versionKeys.image(image.id) });
      toast.success(`${versionTitle(version)} is the default now`);
    } catch (e) {
      toast.error(`Could not make it the default: ${e instanceof Error ? e.message : String(e)}`);
    }
  };

  const handleRegeneratePreview = async (
    bgPercent?: number,
    sigma?: number,
    greenRemoval?: number,
    saturation?: number,
    force = false,
    view?: unknown,
    gradient?: boolean,
    contrast?: number,
    recipe?: unknown,
    denoise?: string,
  ): Promise<boolean> => {
    if (!image) return false;
    setIsRegenerating(true);
    setStretchFault(null);
    toast.info(denoise ? "Sending the new stretch..." : "Regenerating preview...");
    try {
      const answer = await imageApi.regeneratePreview(image.id, bgPercent, sigma, greenRemoval, saturation, force, view, gradient, contrast, recipe, tweakFrom?.id, denoise);
      // Over the refined linear data the run is queued like a pass: the
      // Versions row shows its steps, and the new version when it is done
      toast.success(answer.queued ? "Queued: the new version appears when it is done" : "Preview regenerated");
      await reloadServedPreview();
      return true;
    } catch (e) {
      if (e instanceof HttpError && e.status === 409 && !force) {
        // An externally attached rendition is in the way: ask first. The
        // editor closes, as it always has; the answer runs this again
        setReplaceExternalPrompt(
          () => () => handleRegeneratePreview(bgPercent, sigma, greenRemoval, saturation, true, view, gradient, contrast, recipe),
        );
        return true;
      }
      const refused = e instanceof HttpError ? (e.body as { error?: string; message?: string; step?: number | null } | null) : null;
      if (refused?.error === "invalid_recipe") {
        // Nothing was applied. The editor stays open and marks the step
        setStretchFault({
          step: typeof refused.step === "number" ? refused.step : null,
          message: refused.message ?? "The recipe was refused.",
        });
        toast.error("The recipe was refused: " + (refused.message ?? "invalid recipe"));
        return false;
      }
      toast.error("Failed to regenerate preview: " + e);
      return false;
    } finally {
      setIsRegenerating(false);
    }
  };

  /** Draw the composite again with the editor's view, and with its
   *  channels prepared as `prep` says when the editor changed that. True
   *  when it did. */
  const handleRenderComposite = async (
    view: unknown,
    prep?: unknown,
  ): Promise<boolean> => {
    if (!image) return false;
    setIsRegenerating(true);
    try {
      await imageApi.renderComposite(image.id, { view, prep });
      toast.success("Composite rendered");
      await reloadServedPreview();
      return true;
    } catch (e) {
      toast.error(
        isServerBusy(e)
          ? "The server is busy with other people's images; try again in a moment"
          : e instanceof HttpError && e.status === 429
          ? "The server is busy with another render of yours; try again in a moment"
          : "Failed to render the composite: " + (e instanceof Error ? e.message : String(e)),
      );
      return false;
    } finally {
      setIsRegenerating(false);
    }
  };

  const startCrop = () => {
    setLiveStretch(false);
    resetZoom();
    setCropError(null);
    setCropSelection(WHOLE);
  };

  /** Set the image's crop (frame pixels) or remove it (null). The daemon
   *  draws the picture again before it answers. */
  const sendCrop = async (rect: CropRect | null) => {
    if (!image) return;
    setCropBusy(true);
    setCropError(null);
    try {
      await imageApi.setCrop(image.id, rect);
      toast.success(rect ? "Cropped" : "Crop removed");
      setCropSelection(null);
      await reloadServedPreview();
    } catch (e) {
      setCropError(
        isServerBusy(e)
          ? "The server is busy with other people's images; try again in a moment"
          : e instanceof HttpError && e.status === 429
          ? "The server is busy with another run of yours; try again in a moment"
          : "The crop was not applied: " + (e instanceof Error ? e.message : String(e)),
      );
    } finally {
      setCropBusy(false);
    }
  };

  const handleAttachRendition = async (file: File) => {
    if (!image) return;
    setIsAttaching(true);
    toast.info(`Uploading ${file.name}...`);
    try {
      const result = await imageApi.attachRendition(image.id, file);
      if (result.status === "skipped") {
        toast.info("That processed image is already attached");
      } else {
        toast.success("Processed image attached; it is now this image's preview");
        await reloadServedPreview();
      }
    } catch (e) {
      toast.error("Failed to attach processed image: " + (e instanceof Error ? e.message : String(e)));
    } finally {
      setIsAttaching(false);
    }
  };

  const handleDelete = async () => {
    if (!image) return;

    try {
      await deleteImage.mutateAsync(image.id);
      toast.success("Image deleted");
      navigate("/observations");
    } catch (err) {
      toast.error("Failed to delete image");
      console.error(err);
    }
  };

  if (isLoading) {
    return (
      <div className="flex flex-col items-center justify-center gap-3 min-h-[400px]">
        <Loader2 className="w-6 h-6 animate-spin text-indigo-400" />
        <p className="font-serif text-lg text-slate-300">Loading image…</p>
      </div>
    );
  }

  if (error || !image) {
    return (
      <div className="text-center py-12">
        <ImageIcon className="w-12 h-12 mx-auto mb-4 opacity-50" />
        <h2 className="text-xl font-semibold mb-2">Image not found</h2>
        <p className="text-muted-foreground mb-4">
          The requested image could not be found.
        </p>
        <Link to="/observations">
          <Button>
            <ArrowLeft className="w-4 h-4 mr-2" />
            Back to Observations
          </Button>
        </Link>
      </div>
    );
  }

  const tags = image.tags ? image.tags.split(",").map((t) => t.trim()).filter(Boolean) : [];
  const hasFits = !!(
    image.fits_url ||
    image.url?.toLowerCase().endsWith(".fit") ||
    image.url?.toLowerCase().endsWith(".fits")
  );

  // What can be done to this image's picture: each is a row of the
  // Adjust panel, with the rule its toolbar button had
  const canProcess = isTauri() ? developerMode : !!image.processable;
  const canStretch = isTauri() ? hasFits : !!image.processable;
  const canColours = !isTauri() && isComposite(image);
  const canCrop = !isTauri() && (!!image.processable || isComposite(image)) && !!cropRegion;
  const canRefine = !isTauri() && !!image.refinable;
  const canAttach = !isTauri();
  const canAdjust = canProcess || canStretch || canColours || canCrop || canRefine || canAttach;
  const refinePending = canRefine && refineView(image).pending;
  const toggleAdjust = () => {
    const open = !(adjustOpen && detailsPanelOpen);
    setAdjustOpen(open);
    if (open) setDetailsPanelOpen(true);
  };
  const canPlateSolve = isTauri() ? developerMode : !!image.solvable;
  const startPlateSolve = () => {
    // Web: server-side tetra3 only, no solver choice to make.
    // Desktop: skip the dialog if we already have what we need.
    if (!isTauri() || plateSolveSolver !== "nova" || plateSolveApiKey) {
      void handlePlateSolve();
    } else {
      setPlateSolveDialogOpen(true);
    }
  };

  return (
    <div className="space-y-6">
      {/* Header */}
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-4">
          <Button variant="ghost" size="sm" onClick={() => {
            if (collectionId) {
              navigate(`/collections/${collectionId}`);
            } else {
              navigate(-1);
            }
          }}>
            <ArrowLeft className="w-4 h-4 mr-2" />
            Back
          </Button>
          {collectionId && navIndex >= 0 && (
            <div className="flex items-center gap-1">
              <Button
                variant="ghost"
                size="sm"
                disabled={!prevImage}
                onClick={() => prevImage && navigate(`/i/${prevImage.id}?cid=${collectionId}`)}
              >
                <ChevronLeft className="w-4 h-4" />
              </Button>
              <span className="text-sm text-muted-foreground min-w-[60px] text-center">
                {navIndex >= 0 ? `${navIndex + 1} of ${collectionImagesNav.length}` : "hidden"}
              </span>
              <Button
                variant="ghost"
                size="sm"
                disabled={!nextImage}
                onClick={() => nextImage && navigate(`/i/${nextImage.id}?cid=${collectionId}`)}
              >
                <ChevronRight className="w-4 h-4" />
              </Button>
            </div>
          )}
          <h1 className="font-serif text-2xl font-light tracking-wide text-slate-100 truncate">
            {image.summary || image.filename}
          </h1>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="ghost"
            size="sm"
            onClick={handleToggleFavorite}
            disabled={updateImage.isPending}
          >
            <Star
              className={`w-5 h-5 ${
                image.favorite ? "text-amber-400 fill-amber-400" : ""
              }`}
            />
          </Button>
          {canAdjust && (
            <Button
              variant={adjustOpen || liveStretch || cropSelection ? "default" : "outline"}
              size="sm"
              onClick={toggleAdjust}
              aria-expanded={adjustOpen && detailsPanelOpen}
              title="Change how the picture looks: refine it, crop it, stretch it, process it, or attach your own version"
            >
              {refinePending ? (
                <Loader2 className="w-4 h-4 mr-2 animate-spin" />
              ) : (
                <SlidersHorizontal className="w-4 h-4 mr-2" />
              )}
              Adjust
            </Button>
          )}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="sm">
                <MoreHorizontal className="w-4 h-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {isTauri() && (image?.fits_url || image?.url?.toLowerCase().endsWith('.fit') || image?.url?.toLowerCase().endsWith('.fits')) && (
                <>
                  <DropdownMenuSub>
                    <DropdownMenuSubTrigger disabled={isRegenerating}>
                      {isRegenerating ? (
                        <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                      ) : (
                        <RefreshCw className="w-4 h-4 mr-2" />
                      )}
                      Regenerate Preview
                    </DropdownMenuSubTrigger>
                    <DropdownMenuSubContent>
                      {STRETCH_PRESETS.map((preset) => {
                        const isDefault = preset.bgPercent === defaultStretch.bgPercent && preset.sigma === defaultStretch.sigma;
                        return (
                          <DropdownMenuItem
                            key={preset.label}
                            onClick={() => handleRegeneratePreview(preset.bgPercent, preset.sigma)}
                            disabled={isRegenerating}
                          >
                            {preset.label}{isDefault ? " *" : ""}
                          </DropdownMenuItem>
                        );
                      })}
                    </DropdownMenuSubContent>
                  </DropdownMenuSub>
                  <DropdownMenuSeparator />
                </>
              )}
              <DropdownMenuItem onClick={handleToggleHidden}>
                {image.hidden ? (
                  <Eye className="w-4 h-4 mr-2" />
                ) : (
                  <EyeOff className="w-4 h-4 mr-2" />
                )}
                {image.hidden ? "Show in Library" : "Hide from Library"}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                className="text-destructive"
                onClick={() => setDeleteDialogOpen(true)}
              >
                <Trash2 className="w-4 h-4 mr-2" />
                Delete Image
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>

      <div className="grid lg:grid-cols-3 lg:grid-rows-[auto_1fr] gap-6 relative">
        {/* Image Display */}
        <div className={`${detailsPanelOpen ? "lg:col-span-2" : "lg:col-span-3"} lg:row-span-2 space-y-2 transition-all`}>
          {cropSelection && cropFrame && cropRegion && !liveStretch && (
            <CropBar
              rect={toFrameRect(cropSelection, cropRegion)}
              frame={cropFrame}
              hasCrop={isCropped}
              changed={!sameRect(toFrameRect(cropSelection, cropRegion), cropRegion)}
              busy={cropBusy}
              error={cropError}
              onApply={() => sendCrop(toFrameRect(cropSelection, cropRegion))}
              onRemove={() => sendCrop(null)}
              onCancel={() => setCropSelection(null)}
            />
          )}
          {tweakFrom && (liveStretch || processOpen) && (
            <div
              className="mb-2 rounded-md border border-indigo-400/40 bg-indigo-950/40 py-2 pl-3 pr-10 text-sm text-slate-100"
              role="status"
            >
              {tweakLinear && liveStretch
                ? `Tweaking ${versionTitle(tweakFrom)}: starting from its refined linear data (calibrated and sharpened), so only the stretch and what follows run again. Apply makes a new version.`
                : `Tweaking ${versionTitle(tweakFrom)}: the editor starts from its settings, and Apply makes a new version.`}
            </div>
          )}
          {liveStretch && isComposite(image) ? (
            <CompositeEditor
              imageId={image.id}
              storedView={compositeView(image.metadata)}
              storedPrep={compositePrep(image.metadata)}
              isApplying={isRegenerating}
              onApply={async (view, prep) => {
                if (await handleRenderComposite(view, prep))
                  setLiveStretch(false);
              }}
              onCancel={() => setLiveStretch(false)}
              onUnavailable={(reason) => {
                toast.error(`Composite editor unavailable: ${reason}`);
                setLiveStretch(false);
              }}
            />
          ) : liveStretch ? (
            <StretchPreview
              imageId={image.id}
              initialBgPercent={lastStretch?.values.bgPercent ?? defaultStretch.bgPercent}
              initialSigma={lastStretch?.values.sigma ?? defaultStretch.sigma}
              lastUsed={
                lastStretch
                  ? {
                      greenRemoval: lastStretch.values.greenRemoval,
                      saturation: lastStretch.values.saturation,
                      complete: lastStretch.complete,
                      view: lastStretch.values.view,
                      gradient: lastStretch.values.gradient,
                      calibrate: webStretch?.values.calibrate,
                      contrast: lastStretch.values.contrast,
                      shoulder: lastStretch.values.shoulder,
                    }
                  : undefined
              }
              steps={stretchSteps}
              fault={stretchFault}
              defaults={defaultStretch}
              isApplying={isRegenerating}
              linear={tweakLinear ?? undefined}
              onApply={async ({ bgPercent, sigma, greenRemoval, saturation, view, gradient, contrast, recipe, denoise }) => {
                // A run that failed leaves the editor open on what was
                // asked for, so it can be changed and sent again
                if (await handleRegeneratePreview(bgPercent, sigma, greenRemoval, saturation, false, view, gradient, contrast, recipe, denoise))
                  setLiveStretch(false);
              }}
              onCancel={() => setLiveStretch(false)}
              onUnavailable={(reason) => {
                toast.error(`Live stretch unavailable: ${reason}`);
                setLiveStretch(false);
              }}
            />
          ) : (
          <>
          {viewed && (
            <div
              className="mb-2 flex flex-wrap items-center gap-2 rounded-md border border-indigo-400/40 bg-indigo-950/40 py-2 pl-3 pr-10 text-sm"
              role="status"
            >
              <span className="flex-1 text-slate-100">
                Viewing {versionTitle(viewed)}, not the default. Nobody else sees it.
              </span>
              <Button size="sm" className="h-7" onClick={() => makeVersionDefault(viewed)}>
                Make default
              </Button>
              <Button size="sm" variant="outline" className="h-7" onClick={() => setViewedId(null)}>
                Back to default
              </Button>
            </div>
          )}
          <div
            ref={imageContainerRef}
            className="rounded-lg overflow-hidden bg-muted relative"
            onMouseDown={handlePanStart}
            onMouseMove={handlePanMove}
            onMouseUp={handlePanEnd}
            onMouseLeave={handlePanEnd}
            style={{ cursor: zoom > 1 ? (isPanning ? "grabbing" : "grab") : "default" }}
          >
            <div className="absolute top-2 right-2 z-30 flex items-center gap-1">
              {zoom > 1 && (
                <button
                  onClick={resetZoom}
                  className="bg-slate-900/80 border border-border hover:bg-slate-700/80 text-slate-100 text-xs px-2 h-7 rounded"
                >
                  {Math.round(zoom * 100)}% — Reset
                </button>
              )}
              <button
                onClick={() => setZoom((z) => { const nz = z / 1.25; if (nz <= 1.05) { setPan({ x: 0, y: 0 }); return 1; } return nz; })}
                className="bg-slate-900/80 border border-border hover:bg-slate-700/80 text-slate-100 text-xs w-7 h-7 rounded flex items-center justify-center"
                title="Zoom out"
                disabled={zoom <= 1}
              >−</button>
              <button
                onClick={() => setZoom((z) => Math.min(10, z * 1.25))}
                className="bg-slate-900/80 border border-border hover:bg-slate-700/80 text-slate-100 text-xs w-7 h-7 rounded flex items-center justify-center"
                title="Zoom in (Ctrl/⌘ + scroll, or pinch)"
              >+</button>
            </div>
            {isRegenerating && (
              <div className="absolute inset-0 z-20 bg-black/60 flex flex-col items-center justify-center gap-3">
                <Loader2 className="w-8 h-8 animate-spin text-indigo-400" />
                <p className="text-sm text-white">Regenerating preview...</p>
              </div>
            )}
            {isLoadingImage ? (
              <div className="aspect-video flex items-center justify-center">
                <p className="text-muted-foreground">Loading image...</p>
              </div>
            ) : imageDataUrl ? (
              <>
                {/* Fit the whole frame in the viewport: wide images fill the
                    column, tall ones are capped to the window height and
                    centred, so nothing has to be scrolled to be seen. The
                    wrapper shrinks to the img so the overlay stays aligned. */}
                <div className="flex justify-center">
                <div
                  className="relative inline-block max-w-full"
                  style={{
                    transform: `scale(${zoom}) translate(${pan.x / zoom}px, ${pan.y / zoom}px)`,
                    transformOrigin: "center center",
                    transition: isPanning ? "none" : "transform 0.1s ease-out",
                  }}
                >
                  <img
                    src={viewed?.preview_url ?? imageDataUrl}
                    alt={viewed ? `${image.filename}, ${versionTitle(viewed)}` : image.filename}
                    className="block max-w-full w-auto h-auto max-h-[calc(100vh-12rem)]"
                    draggable={false}
                    onLoad={(e) => {
                      const img = e.currentTarget;
                      setImageDisplaySize({ width: img.clientWidth, height: img.clientHeight });
                    }}
                  />
                  {cropSelection && cropRegion && !viewed && (
                    <CropOverlay
                      selection={cropSelection}
                      onChange={setCropSelection}
                      min={minFractions(cropRegion)}
                      disabled={cropBusy}
                    />
                  )}
                  {/* Object overlay — positioned directly over the img, scales with it */}
                  {showObjectOverlay && !cropSelection && !viewed && plateSolveInfo && imageDisplaySize.width > 0 && (
                    <svg
                      className="absolute inset-0 w-full h-full pointer-events-none"
                      viewBox={`0 0 1000 ${1000 * imageDisplaySize.height / imageDisplaySize.width}`}
                      preserveAspectRatio="none"
                    >
                    {catalogObjects.filter((obj) => (obj.magnitude ?? 99) <= magLimit + 2).map((obj, idx) => {
                      const pos = calculateObjectPosition(obj.ra, obj.dec, obj.pixelX, obj.pixelY);
                      if (!pos) return null;

                      // Calculate circle radius based on object size if available
                      // Known Messier sizes (major axis in arcminutes)
                      const MESSIER_SIZES: Record<string, number> = {M1:6,M2:16,M3:18,M4:36,M5:23,M6:25,M7:80,M8:90,M9:12,M10:20,M11:14,M12:16,M13:20,M14:12,M15:18,M16:7,M17:11,M18:9,M19:17,M20:28,M21:13,M22:32,M23:27,M24:90,M25:32,M26:15,M27:8,M28:11,M29:7,M30:12,M31:178,M32:9,M33:73,M34:35,M35:28,M36:12,M37:24,M38:21,M39:32,M40:1,M41:38,M42:85,M43:20,M44:95,M45:110,M46:27,M47:30,M48:54,M49:10,M50:16,M51:11,M52:13,M53:13,M54:12,M55:19,M56:9,M57:1.4,M58:6,M59:5,M60:7,M61:6,M62:15,M63:13,M64:10,M65:10,M66:9,M67:30,M68:11,M69:10,M70:8,M71:7,M72:6,M73:3,M74:11,M75:7,M76:3,M77:7,M78:8,M79:9,M80:10,M81:27,M82:11,M83:13,M84:7,M85:7,M86:9,M87:8,M88:7,M89:5,M90:10,M91:5,M92:14,M93:22,M94:11,M95:7,M96:8,M97:3,M98:10,M99:5,M100:7,M101:29,M102:6,M103:6,M104:9,M105:5,M106:19,M107:13,M108:8,M109:8,M110:22};

                      // Determine size: use Messier lookup (most reliable), then annotation data
                      let effectiveSize: number | null = null;
                      const mSizeMatch = obj.name.replace(/\s+/g, '').toUpperCase().match(/^M(\d+)$/);
                      if (mSizeMatch) {
                        effectiveSize = MESSIER_SIZES[`M${mSizeMatch[1]}`] ?? null;
                      }
                      if (effectiveSize == null && obj.sizeArcmin && obj.sizeArcmin > 0.5) {
                        // Only use annotation size if > 0.5 arcmin (filter out bad data)
                        effectiveSize = obj.sizeArcmin;
                      }

                      let radius = 20; // Default radius in viewBox units
                      if (obj.radiusPx != null && plateSolveInfo.pixel_scale) {
                        const pixScale = plateSolveInfo.pixel_scale / 3600;
                        const fitsW = plateSolveInfo.width_deg / pixScale;
                        radius = Math.max(10, Math.min(400, (obj.radiusPx / fitsW) * 1000));
                      } else if (effectiveSize && plateSolveInfo.width_deg) {
                        const vbUnitsPerDegree = 1000 / plateSolveInfo.width_deg;
                        const vbUnitsPerArcmin = vbUnitsPerDegree / 60;
                        radius = Math.max(10, Math.min(400, (effectiveSize * vbUnitsPerArcmin) / 2));
                      }

                      // Calculate opacity: full at magLimit, fade to 0 over next 2 magnitudes
                      // Fill in missing magnitudes for known Messier objects
                      let mag = obj.magnitude ?? null;
                      if (mag == null) {
                        const mMatch = obj.name.replace(/\s+/g, '').toUpperCase().match(/^M(\d+)$/);
                        if (mMatch) {
                          const MESSIER_MAGS: Record<string, number> = {M1:8.4,M2:6.5,M3:6.2,M4:5.6,M5:5.6,M6:4.2,M7:3.3,M8:6.0,M9:7.7,M10:6.6,M11:6.3,M12:6.7,M13:5.8,M14:7.6,M15:6.2,M16:6.0,M17:6.0,M18:7.5,M19:6.8,M20:6.3,M21:6.5,M22:5.1,M23:6.9,M24:4.6,M25:6.5,M26:8.0,M27:7.4,M28:6.8,M29:7.1,M30:7.2,M31:3.4,M32:8.1,M33:5.7,M34:5.5,M35:5.3,M36:6.3,M37:6.2,M38:7.4,M39:4.6,M40:8.4,M41:4.5,M42:4.0,M43:9.0,M44:3.7,M45:1.6,M46:6.1,M47:4.4,M48:5.5,M49:8.4,M50:5.9,M51:8.4,M52:7.3,M53:7.6,M54:7.6,M55:6.3,M56:8.3,M57:8.8,M58:9.7,M59:9.6,M60:8.8,M61:9.7,M62:6.5,M63:8.6,M64:8.5,M65:9.3,M66:8.9,M67:6.1,M68:7.8,M69:7.6,M70:7.9,M71:8.2,M72:9.3,M73:9.0,M74:9.4,M75:8.5,M76:10.1,M77:8.9,M78:8.3,M79:7.7,M80:7.3,M81:6.9,M82:8.4,M83:7.6,M84:9.1,M85:9.1,M86:8.9,M87:8.6,M88:9.6,M89:9.8,M90:9.5,M91:10.2,M92:6.4,M93:6.0,M94:8.2,M95:9.7,M96:9.2,M97:9.9,M98:10.1,M99:9.9,M100:9.3,M101:7.9,M102:9.9,M103:7.4,M104:8.0,M105:9.3,M106:8.4,M107:7.9,M108:10.0,M109:9.8,M110:8.5};
                          mag = MESSIER_MAGS[`M${mMatch[1]}`] ?? 99;
                        } else {
                          mag = 99;
                        }
                      }
                      const fadeStart = magLimit;
                      const fadeEnd = magLimit + 2;
                      const opacity = mag <= fadeStart
                        ? 0.85
                        : Math.max(0.05, 0.85 * (1 - (mag - fadeStart) / (fadeEnd - fadeStart)));
                      const showLabel = mag <= fadeStart;

                      return (
                        <g key={`${obj.name}-${idx}`} opacity={opacity}>
                          {/* Circle marker */}
                          <circle
                            cx={pos.x}
                            cy={pos.y}
                            r={radius}
                            fill="none"
                            stroke="#6366f1"
                            strokeWidth="1.5"
                          />
                          {/* Small dots at cardinal points on circle */}
                          {[0, 90, 180, 270].map((angle) => {
                            const rad = (angle * Math.PI) / 180;
                            return (
                              <circle
                                key={angle}
                                cx={pos.x + radius * Math.cos(rad)}
                                cy={pos.y + radius * Math.sin(rad)}
                                r={2}
                                fill="#6366f1"
                              />
                            );
                          })}
                          {/* Object name label - only shown above magnitude limit */}
                          {showLabel && (
                            <text
                              x={pos.x}
                              y={pos.y + radius + 16}
                              textAnchor="middle"
                              fill="#6366f1"
                              fontSize="14"
                              fontWeight="500"
                              style={{
                                textShadow: "0 1px 3px rgba(0,0,0,0.9), 0 0 6px rgba(0,0,0,0.9)",
                              }}
                            >
                              {obj.commonName || obj.name}
                            </text>
                          )}
                        </g>
                      );
                    })}
                    </svg>
                  )}
                </div>
                </div>
              </>
            ) : (
              <div className="aspect-video flex items-center justify-center">
                <ImageIcon className="w-24 h-24 text-muted-foreground/30" />
              </div>
            )}
          </div>
          </>
          )}
          {/* A composite's stacks, and a stack's composites */}
          <ChannelStrip
            components={image.components ?? []}
            view={compositeView(image.metadata)}
          />
          <CompositeLinks compositeIds={image.component_of ?? []} />
        </div>

        {/* Panel Toggle */}
        <button
          onClick={() => setDetailsPanelOpen((v) => !v)}
          className="hidden lg:flex absolute top-0 items-center justify-center w-6 h-12 bg-muted hover:bg-muted/80 rounded-l-md border border-r-0 z-10 transition-all"
          style={{ right: detailsPanelOpen ? "33.333%" : 0 }}
          title={detailsPanelOpen ? "Hide details" : "Show details"}
        >
          {detailsPanelOpen ? (
            <ChevronRight className="w-4 h-4" />
          ) : (
            <ChevronLeft className="w-4 h-4" />
          )}
        </button>

        {/* Adjust: every way of changing the picture, one row each. Kept
            mounted while closed, so the refine row goes on polling a pass
            that is running and says when it ends. */}
        {compared?.a && compared.b && versions.data && (
          <VersionCompare
            versions={versions.data.versions}
            a={compared.a}
            b={compared.b}
            frame={cropFrame}
            onChange={(a, b) => setComparing({ a: a.id, b: b.id })}
            onMakeDefault={makeVersionDefault}
            onClose={() => setComparing(null)}
          />
        )}
        {canAdjust && (
          <AdjustPanel
            className={`${adjustOpen && detailsPanelOpen ? "" : "hidden"} order-first lg:order-none lg:col-start-3 lg:row-start-1`}
            onClose={() => setAdjustOpen(false)}
          >
            {(canRefine || canAttach) && (
              <AdjustRow
                title={image.versioned ? "Versions" : "Picture"}
                hint={
                  image.versioned
                    ? "Every picture made of this image is kept. Press one to look at it; any of them can be the default."
                    : "Which picture this image shows: the quick one from the upload, the refined one, or a version you processed elsewhere."
                }
              >
                <RefineControl
                  image={image}
                  onPoll={refetch}
                  onPictureChanged={reloadServedPreview}
                  versioned={!!image.versioned}
                />
                {canAttach && (
                  <>
                    <input
                      ref={renditionInputRef}
                      type="file"
                      accept="image/jpeg,image/png,image/tiff,image/webp,.jpg,.jpeg,.png,.tif,.tiff,.webp"
                      className="hidden"
                      onChange={(e) => {
                        const file = e.target.files?.[0];
                        e.target.value = "";
                        if (file) void handleAttachRendition(file);
                      }}
                    />
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={isAttaching}
                      onClick={() => renditionInputRef.current?.click()}
                      title="Attach a version you processed outside Astra (JPEG, PNG, TIFF). It becomes this image's preview; the original file is kept."
                    >
                      {isAttaching ? (
                        <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                      ) : (
                        <Upload className="w-4 h-4 mr-2" />
                      )}
                      From a file…
                    </Button>
                    {!image.versioned && renditionState.attached && !renditionState.external && (
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={handleRevertRendition}
                        disabled={isRegenerating}
                        title="Show the version you attached again, in place of the one made here"
                      >
                        <Upload className="w-4 h-4 mr-2" />
                        Back to the attached version
                      </Button>
                    )}
                  </>
                )}
                {image.versioned && (
                  <VersionsList
                    image={image}
                    viewingId={viewed?.id ?? null}
                    onView={(version) => setViewedId(version?.id ?? null)}
                    onCompare={(a, b) => setComparing({ a: a.id, b: b.id })}
                    onTweak={startTweak}
                    onPictureChanged={reloadServedPreview}
                  />
                )}
              </AdjustRow>
            )}
            {canCrop && (
              <AdjustRow title="Crop" hint="Keep only part of the frame: trim a ragged or dark border.">
                <Button
                  variant={cropSelection ? "default" : "outline"}
                  size="sm"
                  onClick={() => (cropSelection ? setCropSelection(null) : startCrop())}
                  disabled={cropBusy}
                >
                  <Crop className="w-4 h-4 mr-2" />
                  Crop
                </Button>
              </AdjustRow>
            )}
            {(canStretch || canColours) && (
              <AdjustRow
                title="Tone and colour"
                hint={
                  canColours && !canStretch
                    ? "The palette, the colour of each channel and its stretch, previewed live."
                    : "Brightness, contrast and colour, previewed live as you move the sliders."
                }
              >
                {canStretch && (
                  <Button
                    variant={liveStretch ? "default" : "outline"}
                    size="sm"
                    onClick={() => setLiveStretch((v) => !v)}
                  >
                    <SlidersHorizontal className="w-4 h-4 mr-2" />
                    Stretch
                  </Button>
                )}
                {canColours && (
                  <Button
                    variant={liveStretch ? "default" : "outline"}
                    size="sm"
                    onClick={() => setLiveStretch((v) => !v)}
                  >
                    <SlidersHorizontal className="w-4 h-4 mr-2" />
                    Colours
                  </Button>
                )}
              </AdjustRow>
            )}
            {canProcess && (
              <AdjustRow
                title="Process"
                hint="One run with no preview: a stretch method, background removal, colour calibration, star reduction and noise reduction."
              >
                {!processOpen && (
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setProcessOpen(true)}
                    disabled={isTauri() && !hasFits}
                    title={isTauri() && !hasFits ? "No FITS file available for processing" : undefined}
                  >
                    <Wand2 className="w-4 h-4 mr-2" />
                    Settings…
                  </Button>
                )}
                <ProcessForm
                  open={processOpen}
                  onClose={() => setProcessOpen(false)}
                  imageId={image.id}
                  objectName={image.summary || undefined}
                  lastUsed={lastDialog}
                  parent={tweakFrom?.id}
                  onProcess={(_result: ProcessImageResponse) => {
                    // Refresh the image data to get updated metadata
                    refetch();
                    // Server-side processing replaces THIS image's preview variants
                    // (desktop writes a sibling into the Processed collection instead)
                    if (!isTauri()) {
                      setImageDataUrl(null);
                      setImageVersion((v) => v + 1);
                      queryClient.invalidateQueries({ queryKey: imageKeys.lists() });
                    }
                  }}
                />
              </AdjustRow>
            )}
          </AdjustPanel>
        )}
        {/* Metadata Panel */}
        {detailsPanelOpen && <div className={`space-y-6 lg:col-start-3 ${canAdjust && adjustOpen ? "lg:row-start-2" : "lg:row-start-1"}`}>
          <Card className="bg-slate-800/50">
            <CardHeader>
              <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100">
                Details
              </CardTitle>
              {!isEditing && (
                <CardAction>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={handleStartEdit}
                    title="Change the summary, description, tags and location"
                  >
                    <Edit className="w-4 h-4 mr-2" />
                    Edit
                  </Button>
                </CardAction>
              )}
            </CardHeader>
            <CardContent className="space-y-4">
              {isEditing ? (
                <>
                  <div>
                    <Label>Summary</Label>
                    <Input
                      value={editSummary}
                      onChange={(e) => setEditSummary(e.target.value)}
                      placeholder="Brief description"
                      className="mt-1"
                    />
                  </div>
                  <div>
                    <Label>Description</Label>
                    <Textarea
                      value={editDescription}
                      onChange={(e) => setEditDescription(e.target.value)}
                      placeholder="Detailed description"
                      className="mt-1"
                      rows={3}
                    />
                  </div>
                  <div>
                    <Label>Tags</Label>
                    <Input
                      value={editTags}
                      onChange={(e) => setEditTags(e.target.value)}
                      placeholder="galaxy, nebula, cluster (comma separated)"
                      className="mt-1"
                    />
                  </div>
                  <div>
                    <Label>Location</Label>
                    <Input
                      value={editLocation}
                      onChange={(e) => setEditLocation(e.target.value)}
                      placeholder="Observation location"
                      className="mt-1"
                    />
                  </div>
                  <div className="flex gap-2">
                    <Button
                      onClick={handleSave}
                      disabled={updateImage.isPending}
                      className="flex-1"
                    >
                      <Save className="w-4 h-4 mr-2" />
                      {updateImage.isPending ? "Saving..." : "Save"}
                    </Button>
                    <Button
                      variant="outline"
                      onClick={() => setIsEditing(false)}
                      className="flex-1"
                    >
                      Cancel
                    </Button>
                  </div>
                </>
              ) : (
                <>
                  {/* === Processing provenance (in Astra or attached from outside) === */}
                  {image.metadata && (() => {
                    try {
                      const processing = JSON.parse(image.metadata)?.processing;
                      if (!processing?.engine) return null;
                      const external = processing.engine === "external";
                      const when = processing.processed_at
                        ? new Date(processing.processed_at).toLocaleString()
                        : null;
                      return (
                        <div className="flex items-start gap-2 text-sm">
                          {external ? (
                            <Upload className="w-4 h-4 mt-0.5 text-muted-foreground" />
                          ) : (
                            <Wand2 className="w-4 h-4 mt-0.5 text-muted-foreground" />
                          )}
                          <span>
                            {external
                              ? `Processed outside Astra${processing.tool ? ` in ${processing.tool}` : ""}`
                              : "Processed in Astra"}
                            {external && processing.filename ? ` (${processing.filename})` : ""}
                            {when ? ` · ${when}` : ""}
                            {!external && renditionState.attached
                              ? " · attached rendition kept (revert from the menu)"
                              : ""}
                          </span>
                        </div>
                      );
                    } catch {
                      return null;
                    }
                  })()}

                  {/* === TOP: Capture Info === */}
                  {image.metadata && (() => {
                    try {
                      const meta = JSON.parse(image.metadata);
                      const parseFitsVal = (v: unknown): string | null => {
                        if (v == null) return null;
                        const s = String(v);
                        let m = s.match(/CharacterString\("([^"]*)"\)/);
                        if (m) return m[1].trim();
                        m = s.match(/RealFloatingNumber\(([\d.eE+-]+)\)/);
                        if (m) return m[1];
                        m = s.match(/IntegerNumber\((\d+)\)/);
                        if (m) return m[1];
                        if (s !== "None" && !s.startsWith("Some(")) return s;
                        return null;
                      };
                      const instrument = parseFitsVal(meta.INSTRUME || meta.instrume);
                      const telescope = parseFitsVal(meta.TELESCOP || meta.telescop);
                      const filter = parseFitsVal(meta.FILTER || meta.filter);
                      const exposure = parseFitsVal(meta.EXPTIME || meta.EXPOSURE || meta.exptime || meta.exposure);
                      const gain = parseFitsVal(meta.GAIN || meta.gain);
                      const stackCount = parseFitsVal(meta.STACKCNT || meta.NCOMBINE || meta.stackcnt || meta.ncombine);
                      const imageW = parseFitsVal(meta.NAXIS1 || meta.IMAGEW || meta.naxis1);
                      const imageH = parseFitsVal(meta.NAXIS2 || meta.IMAGEH || meta.naxis2);
                      const hasInfo = instrument || telescope || filter || exposure || gain || stackCount || imageW;
                      if (!hasInfo) return null;

                      // Calculate total integration time
                      const expNum = exposure ? Number(exposure) : 0;
                      const frames = stackCount ? Number(stackCount) : 0;
                      const totalSecs = expNum * frames;
                      const formatIntegration = (secs: number) => {
                        if (secs <= 0) return null;
                        if (secs < 60) return `${secs.toFixed(0)} sec`;
                        if (secs < 3600) return `${(secs / 60).toFixed(1)} min`;
                        const h = Math.floor(secs / 3600);
                        const m = Math.round((secs % 3600) / 60);
                        return m > 0 ? `${h} hr ${m} min` : `${h} hr`;
                      };

                      return (
                        <div>
                          <div className="flex items-center gap-2 mb-2">
                            <ImageIcon className="w-4 h-4 text-muted-foreground" />
                            <Label className="text-muted-foreground">Capture Info</Label>
                          </div>
                          <div className="grid grid-cols-2 gap-x-4 gap-y-1 text-sm">
                            {instrument && (<><span className="text-muted-foreground">Camera</span><span>{instrument}</span></>)}
                            {telescope && (<><span className="text-muted-foreground">Telescope</span><span>{telescope}</span></>)}
                            {filter && (<><span className="text-muted-foreground">Filter</span><span>{filter}</span></>)}
                            {(exposure || stackCount) && (
                              <>
                                <span className="text-muted-foreground">Exposure</span>
                                <span>
                                  {exposure ? `${Number(exposure).toFixed(1)}s` : ""}
                                  {exposure && stackCount ? " \u00d7 " : ""}
                                  {stackCount ? `${stackCount} frames` : ""}
                                </span>
                              </>
                            )}
                            {gain && (<><span className="text-muted-foreground">Gain</span><span>{gain}</span></>)}
                            {totalSecs > 0 && (
                              <>
                                <span className="text-muted-foreground">Integration</span>
                                <span>{formatIntegration(totalSecs)}</span>
                              </>
                            )}
                            {imageW && imageH && (
                              <>
                                <span className="text-muted-foreground">Resolution</span>
                                {isCropped && cropRegion ? (
                                  <span>
                                    {cropRegion.w} × {cropRegion.h}{" "}
                                    <span className="text-muted-foreground">
                                      (cropped from {imageW} × {imageH})
                                    </span>
                                  </span>
                                ) : (
                                  <span>{imageW} × {imageH}</span>
                                )}
                              </>
                            )}
                          </div>
                        </div>
                      );
                    } catch { return null; }
                  })()}

                  {/* === Object Overlay Controls === */}
                  {plateSolveInfo && catalogObjects.length > 0 && (
                    <div className="pt-4 border-t space-y-3">
                      <div className="flex items-center justify-between">
                        <Label htmlFor="object-overlay" className="flex items-center gap-2 cursor-pointer text-sm">
                          {showObjectOverlay ? <Eye className="w-4 h-4" /> : <EyeOff className="w-4 h-4" />}
                          Object Markers
                        </Label>
                        <Switch id="object-overlay" checked={showObjectOverlay} onCheckedChange={setShowObjectOverlay} />
                      </div>
                      {showObjectOverlay && (
                        <div className="space-y-1">
                          <div className="flex items-center justify-between text-xs text-muted-foreground">
                            <span>Magnitude limit</span>
                            <span>&#8804; {magLimit} ({catalogObjects.filter((o) => (o.magnitude ?? 99) <= magLimit).length} labeled, {catalogObjects.filter((o) => (o.magnitude ?? 99) <= magLimit + 2).length} visible)</span>
                          </div>
                          <input type="range" min={3} max={20} step={0.5} value={magLimit} onChange={(e) => setMagLimit(Number(e.target.value))} className="w-full accent-indigo-500" />
                        </div>
                      )}
                    </div>
                  )}

                  {/* === Sky Map === (Python-generated — desktop only) */}
                  {plateSolveInfo && isTauri() && (
                    <div className="pt-4 border-t">
                      <Button
                        variant="ghost"
                        className="w-full justify-between p-0 h-auto hover:bg-transparent"
                        onClick={() => {
                          setSkymapExpanded(!skymapExpanded);
                          if (!skymapExpanded && !skymapImage && !isLoadingSkymap) {
                            loadSkymap();
                          }
                        }}
                      >
                        <div className="flex items-center gap-2">
                          <Map className="w-4 h-4 text-muted-foreground" />
                          <Label className="text-muted-foreground cursor-pointer">Sky Map</Label>
                        </div>
                        <ChevronDown className={`w-4 h-4 transition-transform ${skymapExpanded ? "rotate-180" : ""}`} />
                      </Button>
                      {skymapExpanded && (
                        <div className="mt-2">
                          {isLoadingSkymap ? (
                            <div className="flex items-center justify-center py-8">
                              <Loader2 className="w-6 h-6 animate-spin text-muted-foreground" />
                              <span className="ml-2 text-sm text-muted-foreground">Generating skymap...</span>
                            </div>
                          ) : skymapImage ? (
                            <div className="rounded-lg overflow-hidden border border-border">
                              <img src={skymapImage} alt="Sky map showing image location" className="w-full h-auto" />
                              <div className="p-2 bg-muted/30 text-xs text-muted-foreground flex items-center justify-between">
                                <span>Teal marker shows image center</span>
                                <Button variant="ghost" size="sm" onClick={() => { setSkymapImage(null); loadSkymap(); }} className="h-6 px-2">
                                  <RefreshCw className="w-3 h-3 mr-1" />
                                  Regenerate
                                </Button>
                              </div>
                            </div>
                          ) : (
                            <div className="flex flex-col items-center gap-2 py-4">
                              <p className="text-sm text-muted-foreground">Click to generate sky map</p>
                              <Button variant="outline" size="sm" onClick={loadSkymap} disabled={isLoadingSkymap}>
                                <Map className="w-4 h-4 mr-2" />
                                Generate
                              </Button>
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  )}

                  {/* === Details === */}
                  <div className="pt-4 border-t">
                    <div>
                      <Label className="text-muted-foreground">Filename</Label>
                      <p className="font-mono text-sm break-all">{image.filename}</p>
                    </div>
                  </div>

                  {image.summary && (
                    <div>
                      <Label className="text-muted-foreground">Summary</Label>
                      <p>{image.summary}</p>
                    </div>
                  )}

                  {image.description && (
                    <div>
                      <Label className="text-muted-foreground">Description</Label>
                      <div
                        className="text-sm prose prose-sm prose-invert max-w-none"
                        dangerouslySetInnerHTML={{ __html: descriptionHtml }}
                      />
                    </div>
                  )}

                  <div className="flex items-center gap-2">
                    <Calendar className="w-4 h-4 text-muted-foreground" />
                    <div className="text-sm">
                      {(() => {
                        // Try to get DATE-OBS from FITS metadata
                        if (image.metadata) {
                          try {
                            const meta = JSON.parse(image.metadata);
                            const raw = meta["DATE-OBS"] || meta["date-obs"];
                            if (raw) {
                              const m = String(raw).match(/CharacterString\("([^"]*)"\)/);
                              const dateStr = m ? m[1] : (String(raw) !== "None" ? String(raw) : null);
                              if (dateStr) {
                                const d = new Date(dateStr);
                                if (!isNaN(d.getTime())) {
                                  return (
                                    <>
                                      <div>{d.toLocaleString()}</div>
                                      <div className="text-xs text-muted-foreground">Observed</div>
                                    </>
                                  );
                                }
                              }
                            }
                          } catch { /* ignore */ }
                        }
                        return (
                          <>
                            <div>{new Date(image.created_at).toLocaleString()}</div>
                            <div className="text-xs text-muted-foreground">Imported</div>
                          </>
                        );
                      })()}
                    </div>
                  </div>

                  {image.location && (
                    <div className="flex items-center gap-2">
                      <MapPin className="w-4 h-4 text-muted-foreground" />
                      <span className="text-sm">{image.location}</span>
                    </div>
                  )}

                  {tags.length > 0 && (
                    <div>
                      <div className="flex items-center gap-2 mb-2">
                        <Tag className="w-4 h-4 text-muted-foreground" />
                        <Label className="text-muted-foreground">Tags</Label>
                      </div>
                      <div className="flex flex-wrap gap-1">
                        {tags.map((tag) => (
                          <Badge key={tag} variant="secondary">
                            {tag}
                          </Badge>
                        ))}
                      </div>
                    </div>
                  )}

                  {image.collection_id && (
                    <div>
                      <Label className="text-muted-foreground">Collection</Label>
                      <Link
                        to={`/collections/${image.collection_id}`}
                        className="block text-sm text-primary hover:underline"
                      >
                        View Collection
                      </Link>
                    </div>
                  )}

                  {/* === Plate Solve Results === */}
                  {!plateSolveInfo && canPlateSolve && (
                    <div className="pt-4 border-t flex items-center justify-between gap-3">
                      <div>
                        <Label>Sky position</Label>
                        <p className="text-sm text-muted-foreground">Not solved yet</p>
                      </div>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={startPlateSolve}
                        disabled={isPlateSolving}
                        title="Find where on the sky this image is, from its stars"
                      >
                        {isPlateSolving ? (
                          <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                        ) : (
                          <Compass className="w-4 h-4 mr-2" />
                        )}
                        {isPlateSolving ? "Solving…" : "Plate solve"}
                      </Button>
                    </div>
                  )}
                  {plateSolveInfo && (
                    <div className="pt-4 border-t">
                      <div className="flex items-center gap-2 mb-3">
                        <Sparkles className="w-4 h-4 text-teal-400" />
                        <Label className="text-teal-400">Plate Solve Results</Label>
                        {canPlateSolve && (
                          <Button
                            variant="ghost"
                            size="sm"
                            className="ml-auto h-7"
                            onClick={startPlateSolve}
                            disabled={isPlateSolving}
                            title="Solve this image's position on the sky again"
                          >
                            {isPlateSolving ? (
                              <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                            ) : (
                              <Compass className="w-4 h-4 mr-2" />
                            )}
                            {isPlateSolving ? "Solving…" : "Solve again"}
                          </Button>
                        )}
                      </div>
                      <div className="space-y-3 text-sm">
                        {/* RA in HMS and decimal */}
                        <div>
                          <span className="text-muted-foreground">RA:</span>
                          <div className="ml-4">
                            <div className="font-mono">{raToHMS(plateSolveInfo.center_ra)}</div>
                            <div className="text-xs text-muted-foreground">
                              ({plateSolveInfo.center_ra?.toFixed(4)}°)
                            </div>
                          </div>
                        </div>
                        {/* Dec in DMS and decimal */}
                        <div>
                          <span className="text-muted-foreground">Dec:</span>
                          <div className="ml-4">
                            <div className="font-mono">{decToDMS(plateSolveInfo.center_dec)}</div>
                            <div className="text-xs text-muted-foreground">
                              ({plateSolveInfo.center_dec?.toFixed(4)}°)
                            </div>
                          </div>
                        </div>
                        <div className="grid grid-cols-2 gap-2">
                          <div>
                            <span className="text-muted-foreground">Scale:</span>
                            <span className="ml-2 font-mono text-xs">{plateSolveInfo.pixel_scale?.toFixed(2)}″/px</span>
                          </div>
                          <div>
                            <span className="text-muted-foreground">Rotation:</span>
                            <span className="ml-2 font-mono text-xs">{plateSolveInfo.rotation?.toFixed(1)}°</span>
                          </div>
                        </div>
                        <div>
                          <span className="text-muted-foreground">FOV:</span>
                          <span className="ml-2 font-mono text-xs">
                            {(plateSolveInfo.width_deg * 60)?.toFixed(1)}′ × {(plateSolveInfo.height_deg * 60)?.toFixed(1)}′
                          </span>
                        </div>
                        {calculatedFocalLength && (
                          <div>
                            <span className="text-muted-foreground">Est. Focal Length:</span>
                            <span className="ml-2 font-mono text-xs">{calculatedFocalLength.toFixed(0)}mm</span>
                            <span className="text-xs text-muted-foreground ml-1">(from pixel scale)</span>
                          </div>
                        )}
                      </div>
                    </div>
                  )}

                  {/* === Catalog Objects === */}
                  {catalogObjects.length > 0 && (
                    <div className="pt-4 border-t">
                      <Button
                        variant="ghost"
                        className="w-full justify-between p-0 h-auto hover:bg-transparent"
                        onClick={() => setObjectsExpanded(!objectsExpanded)}
                      >
                        <div className="flex items-center gap-2">
                          <Tag className="w-4 h-4 text-muted-foreground" />
                          <Label className="text-muted-foreground cursor-pointer">
                            Objects in Field ({catalogObjects.length})
                          </Label>
                        </div>
                        <ChevronDown className={`w-4 h-4 transition-transform ${objectsExpanded ? "rotate-180" : ""}`} />
                      </Button>
                      {objectsExpanded && (
                        <div className="space-y-1 max-h-48 overflow-y-auto mt-2">
                          {catalogObjects.map((obj, idx) => (
                            <div
                              key={`${obj.name}-${idx}`}
                              className="flex items-center justify-between text-sm py-1 px-2 rounded hover:bg-muted/50"
                            >
                              <div className="flex items-center gap-2">
                                <Badge variant="outline" className="text-xs">
                                  {obj.catalog}
                                </Badge>
                                <span>{obj.name}</span>
                              </div>
                              {obj.magnitude && (
                                <span className="text-muted-foreground text-xs">
                                  mag {obj.magnitude.toFixed(1)}
                                </span>
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  )}
                </>
              )}
            </CardContent>
          </Card>

        </div>}
      </div>

      {/* Delete Confirmation Dialog */}
      <Dialog open={deleteDialogOpen} onOpenChange={setDeleteDialogOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete Image</DialogTitle>
          </DialogHeader>
          <p className="text-muted-foreground">
            Are you sure you want to delete &quot;{image.filename}&quot;? This action
            cannot be undone.
          </p>
          <DialogFooter>
            <Button variant="outline" onClick={() => setDeleteDialogOpen(false)}>
              Cancel
            </Button>
            <Button
              variant="destructive"
              onClick={handleDelete}
              disabled={deleteImage.isPending}
            >
              {deleteImage.isPending ? "Deleting..." : "Delete"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Plate Solve Dialog */}
      <Dialog open={plateSolveDialogOpen} onOpenChange={setPlateSolveDialogOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Plate Solve Image</DialogTitle>
            <DialogDescription>
              {isTauri() ? (
                <>
                  Determine the sky coordinates and identify objects in this image using
                  nova.astrometry.net. You'll need an API key from{" "}
                  <a
                    href="https://nova.astrometry.net/api_help"
                    target="_blank"
                    rel="noopener noreferrer"
                    className="text-primary hover:underline"
                  >
                    astrometry.net
                  </a>.
                </>
              ) : (
                <>
                  Determine the sky coordinates and identify objects in this image. The
                  solve runs on the server with the built-in tetra3 solver; nothing to
                  configure.
                </>
              )}
            </DialogDescription>
          </DialogHeader>
          {isTauri() && (
            <div className="space-y-4 py-4">
              <div className="space-y-2">
                <Label htmlFor="api-key">Astrometry.net API Key</Label>
                <Input
                  id="api-key"
                  type="password"
                  value={plateSolveApiKey}
                  onChange={(e) => setPlateSolveApiKey(e.target.value)}
                  placeholder="Enter your API key"
                />
                <p className="text-xs text-muted-foreground">
                  Your API key is stored locally and never sent to our servers.
                </p>
              </div>
            </div>
          )}
          <DialogFooter>
            <Button variant="outline" onClick={() => setPlateSolveDialogOpen(false)}>
              Cancel
            </Button>
            <Button
              onClick={handlePlateSolve}
              disabled={isTauri() && plateSolveSolver === "nova" && !plateSolveApiKey}
            >
              <Compass className="w-4 h-4 mr-2" />
              Start Plate Solve
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Processing Dialog */}
      {/* Confirm replacing an externally attached rendition (Stretch Apply path) */}
      <Dialog open={replaceExternalPrompt !== null} onOpenChange={(o) => !o && setReplaceExternalPrompt(null)}>
        <DialogContent className="sm:max-w-[440px]">
          <DialogHeader>
            <DialogTitle>Replace your external processing?</DialogTitle>
            <DialogDescription>
              This image's preview was attached from outside Astra. Applying a
              stretch here replaces it with Astra's result; the attached file
              stays stored and the original FITS is untouched.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setReplaceExternalPrompt(null)}>
              Keep external
            </Button>
            <Button
              variant="destructive"
              onClick={() => {
                const retry = replaceExternalPrompt;
                setReplaceExternalPrompt(null);
                if (retry) void retry();
              }}
            >
              Replace
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

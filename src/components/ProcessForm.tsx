/**
 * The one-run processing form: choose the settings, run once, see the
 * result. It sits in the viewer's Adjust panel (`AdjustPanel`); the same
 * form used to be a dialog of its own.
 */

import { useState, useEffect, useCallback, useRef } from "react";
import type { DialogStart, Start } from "@/lib/recipe/recipe";
import { toast } from "sonner";
import { type UnlistenFn } from "@tauri-apps/api/event";
import { listen } from "@/lib/tauri/commands";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Slider } from "@/components/ui/slider";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Badge } from "@/components/ui/badge";
import { Progress } from "@/components/ui/progress";
import { AlertTriangle, Loader2, Sparkles, History } from "lucide-react";
import {
  HttpError,
  imageProcessApi,
  TARGET_TYPES,
  STRETCH_METHODS,
  type ProcessImageInput,
  type ProcessImageResponse,
  type TargetInfo,
} from "@/lib/tauri/commands";

/** Progress event payload from backend */
interface ProcessingProgressEvent {
  imageId: string;
  step: string;
  progress: number;
  message: string;
}

/** Human-readable step names */
const STEP_LABELS: Record<string, string> = {
  init: "Initializing",
  loading: "Loading FITS file",
  classifying: "Classifying target",
  background: "Removing background",
  calibration: "Color calibration",
  stretch: "Applying stretch",
  stars: "Star reduction",
  noise: "Noise reduction",
  saving: "Saving files",
  complete: "Complete",
};

export interface ProcessFormProps {
  /** Whether the form is on show. Each time it opens it is set from the
   *  image's last run, or from the defaults. */
  open: boolean;
  /** Close the form: after a run, or on Cancel. */
  onClose: () => void;
  imageId: string;
  objectName?: string;
  currentTargetType?: string;
  /** The image's last run of this form, when it has one (`dialogStart`):
   *  the form opens on it instead of on the defaults. */
  lastUsed?: Start<DialogStart> | null;
  /** The version of the picture the run is tweaked from, when it is not
   *  the one showing (`@/lib/versions`). */
  parent?: string;
  onProcess?: (result: ProcessImageResponse) => void;
}

export function ProcessForm({
  open,
  onClose,
  imageId,
  objectName,
  currentTargetType,
  lastUsed,
  parent,
  onProcess,
}: ProcessFormProps) {
  // Form state
  const [targetType, setTargetType] = useState("auto");
  const [stretchMethod, setStretchMethod] = useState("statistical");
  const [stretchFactor, setStretchFactor] = useState(0.15);
  const [backgroundRemoval, setBackgroundRemoval] = useState(true);
  const [starReduction, setStarReduction] = useState(false);
  const [colorCalibration, setColorCalibration] = useState(true);
  const [noiseReduction, setNoiseReduction] = useState(0);
  const [contrast, setContrast] = useState(1.3);
  const [protectHighlights, setProtectHighlights] = useState(false);
  // Only the statistical stretch ends in the midtone step the protection
  // rolls off; arcsinh and log compress highlights in their own way
  const canProtect = stretchMethod === "statistical";

  // UI state
  const [isProcessing, setIsProcessing] = useState(false);
  const [isClassifying, setIsClassifying] = useState(false);
  const [detectedTarget, setDetectedTarget] = useState<TargetInfo | null>(null);

  // Progress state
  const [progressStep, setProgressStep] = useState("");
  const [progressPercent, setProgressPercent] = useState(0);
  const [progressMessage, setProgressMessage] = useState("");
  const unlistenRef = useRef<UnlistenFn | null>(null);

  // Set up progress event listener
  useEffect(() => {
    let mounted = true;

    const setupListener = async () => {
      // Clean up previous listener if any
      if (unlistenRef.current) {
        unlistenRef.current();
        unlistenRef.current = null;
      }

      if (!isProcessing) return;

      try {
        const unlisten = await listen<ProcessingProgressEvent>(
          "image-processing-progress",
          (event) => {
            if (!mounted) return;
            // Only update if this is for our image
            if (event.payload.imageId === imageId) {
              setProgressStep(event.payload.step);
              setProgressPercent(event.payload.progress * 100);
              setProgressMessage(event.payload.message);
            }
          },
        );
        if (mounted) {
          unlistenRef.current = unlisten;
        } else {
          unlisten();
        }
      } catch (err) {
        console.error("Failed to set up progress listener:", err);
      }
    };

    setupListener();

    return () => {
      mounted = false;
      if (unlistenRef.current) {
        unlistenRef.current();
        unlistenRef.current = null;
      }
    };
  }, [isProcessing, imageId]);

  // Classify the target when the form opens
  useEffect(() => {
    if (open && objectName && targetType === "auto") {
      classifyTarget();
    }
  }, [open, objectName]);

  // Whether the form shows the image's last run (until "Use defaults")
  const [fromLast, setFromLast] = useState(false);

  const resetToDefaults = useCallback(() => {
    setTargetType(currentTargetType || "auto");
    setStretchMethod("statistical");
    setStretchFactor(0.15);
    setBackgroundRemoval(true);
    setStarReduction(false);
    setColorCalibration(true);
    setNoiseReduction(0);
    setContrast(1.3);
    setProtectHighlights(false);
    setFromLast(false);
  }, [currentTargetType]);

  // Set the form when it opens: on the image's last run when there
  // is one, on the defaults otherwise
  useEffect(() => {
    if (!open) return;
    setDetectedTarget(null);
    if (!lastUsed) {
      resetToDefaults();
      return;
    }
    const v = lastUsed.values;
    // "auto", not the type that run resolved to: choosing a type loads that
    // type's defaults over the form, which would undo this. Every number
    // below is explicit, so the type no longer decides any of them.
    setTargetType("auto");
    setStretchMethod(v.stretchMethod);
    setStretchFactor(v.stretchFactor);
    setBackgroundRemoval(v.backgroundRemoval);
    setStarReduction(v.starReduction);
    setColorCalibration(v.colorCalibration);
    setNoiseReduction(v.noiseReduction);
    setContrast(v.contrast);
    setProtectHighlights(v.protectHighlights);
    setFromLast(true);
    // lastUsed is read when the form opens; a new object for the same
    // image must not reset a form the user is editing
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, resetToDefaults]);

  // Update defaults when target type changes
  useEffect(() => {
    if (targetType && targetType !== "auto") {
      loadDefaults(targetType);
    }
  }, [targetType]);

  const classifyTarget = useCallback(async () => {
    if (!objectName) return;

    setIsClassifying(true);
    try {
      const info = await imageProcessApi.classifyTarget(objectName);
      setDetectedTarget(info);
      if (info.confidence >= 0.7 && targetType === "auto") {
        // Don't auto-switch target type, just show the detection
      }
    } catch (err) {
      console.error("Failed to classify target:", err);
    } finally {
      setIsClassifying(false);
    }
  }, [objectName, targetType]);

  const loadDefaults = useCallback(async (type: string) => {
    try {
      const defaults = await imageProcessApi.getDefaults(type);
      setStretchFactor(defaults.stretchFactor);
      setBackgroundRemoval(defaults.backgroundRemoval);
      setStarReduction(defaults.starReduction);
      setColorCalibration(defaults.colorCalibration);
    } catch (err) {
      console.error("Failed to load defaults:", err);
    }
  }, []);

  // The daemon refuses (409) to overwrite a rendition attached from outside
  // Astra; the user confirms, then we retry with force
  const [externalConflict, setExternalConflict] = useState(false);
  useEffect(() => {
    if (!open) setExternalConflict(false);
  }, [open]);

  const handleProcess = async (force = false) => {
    if (!imageId) return;

    // Reset progress state
    setProgressStep("");
    setProgressPercent(0);
    setProgressMessage("");
    setIsProcessing(true);
    try {
      const input: ProcessImageInput = {
        id: imageId,
        targetType: targetType === "auto" ? undefined : targetType,
        stretchMethod,
        stretchFactor,
        backgroundRemoval,
        starReduction,
        colorCalibration,
        noiseReduction,
        contrast,
        ...(protectHighlights && canProtect ? { protectHighlights: true } : {}),
        ...(parent ? { parent } : {}),
      };

      const result = await imageProcessApi.process(input, force);

      if (result.success) {
        toast.success(
          `Image processed in ${result.processingTime.toFixed(1)}s`,
        );
        onProcess?.(result);
        onClose();
      } else {
        toast.error(result.errorMessage || "Processing failed");
      }
    } catch (err: unknown) {
      if (err instanceof HttpError && err.status === 409) {
        setExternalConflict(true);
        return;
      }
      const errorMsg = err instanceof Error ? err.message : String(err);
      toast.error("Processing failed: " + errorMsg);
      console.error("Processing error:", err);
    } finally {
      setIsProcessing(false);
    }
  };

  const getTargetTypeLabel = (type: string) => {
    return TARGET_TYPES.find((t) => t.value === type)?.label || type;
  };

  if (!open) return null;

  return (
    <div className="w-full space-y-4" data-testid="process-form">
      <div className="space-y-5">
        {fromLast && lastUsed && (
          <div className="flex items-start gap-2 text-xs text-muted-foreground">
            <History className="w-3.5 h-3.5 mt-0.5 shrink-0" />
            <span>
              Opened on this image's last processing
              {lastUsed.processedAt
                ? ` (${new Date(lastUsed.processedAt).toLocaleString()})`
                : ""}
              .
              {!lastUsed.complete &&
                " That run also had steps this form doesn't show; processing from here replaces them."}{" "}
              <Button
                variant="link"
                size="sm"
                className="h-auto p-0 text-xs align-baseline"
                onClick={resetToDefaults}
                disabled={isProcessing}
              >
                Use defaults
              </Button>
            </span>
          </div>
        )}

        <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Object
        </h4>
        {/* Target Detection */}
        {objectName && (
          <div className="flex items-center justify-between p-3 bg-muted rounded-lg">
            <div className="space-y-1">
              <Label className="text-xs text-muted-foreground">Object</Label>
              <p className="font-medium">{objectName}</p>
            </div>
            {isClassifying ? (
              <Loader2 className="w-4 h-4 animate-spin text-muted-foreground" />
            ) : detectedTarget ? (
              <div className="text-right space-y-1">
                <Badge variant="secondary">
                  {getTargetTypeLabel(detectedTarget.targetType)}
                </Badge>
                <p className="text-xs text-muted-foreground">
                  {(detectedTarget.confidence * 100).toFixed(0)}% confidence
                </p>
              </div>
            ) : null}
          </div>
        )}

        {/* Target Type */}
        <div className="space-y-2">
          <Label htmlFor="target-type">Target Type</Label>
          <Select value={targetType} onValueChange={setTargetType}>
            <SelectTrigger id="target-type">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {TARGET_TYPES.map((type) => (
                <SelectItem key={type.value} value={type.value}>
                  {type.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <p className="text-xs text-muted-foreground">
            Different target types use optimized processing settings
          </p>
        </div>

        <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Tone
        </h4>
        {/* Stretch Method */}
        <div className="space-y-2">
          <Label htmlFor="stretch-method">Stretch Method</Label>
          <Select value={stretchMethod} onValueChange={setStretchMethod}>
            <SelectTrigger id="stretch-method">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {STRETCH_METHODS.map((method) => (
                <SelectItem key={method.value} value={method.value}>
                  {method.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        {/* Stretch Factor */}
        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <Label htmlFor="stretch-factor">Stretch Factor</Label>
            <span className="text-sm text-muted-foreground">
              {(stretchFactor * 100).toFixed(0)}%
            </span>
          </div>
          <Slider
            id="stretch-factor"
            min={5}
            max={30}
            step={1}
            value={[stretchFactor * 100]}
            onValueChange={(v) => setStretchFactor(v[0] / 100)}
          />
          <p className="text-xs text-muted-foreground">
            Higher values create a more aggressive stretch (brighter midtones)
          </p>
        </div>

        {/* Contrast */}
        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <Label htmlFor="contrast">Contrast</Label>
            <span className="text-sm text-muted-foreground">
              {contrast === 1.0 ? "Off" : contrast.toFixed(1) + "x"}
            </span>
          </div>
          <Slider
            id="contrast"
            min={10}
            max={20}
            step={1}
            value={[contrast * 10]}
            onValueChange={(v) => setContrast(v[0] / 10)}
          />
          <p className="text-xs text-muted-foreground">
            Adjust image contrast (1.3x matches Seestar output)
          </p>
        </div>

        <div className="flex items-center justify-between">
          <div className="space-y-0.5">
            <Label htmlFor="protect-highlights">Protect Highlights</Label>
            <p className="text-xs text-muted-foreground">
              {canProtect
                ? "Keep structure and stars in a bright core instead of letting it run to white"
                : "For the statistical stretch; this one compresses highlights its own way"}
            </p>
          </div>
          <Switch
            id="protect-highlights"
            checked={protectHighlights && canProtect}
            onCheckedChange={setProtectHighlights}
            disabled={!canProtect}
          />
        </div>

        <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Background, colour and stars
        </h4>
        {/* Toggles */}
        <div className="space-y-4">
          <div className="flex items-center justify-between">
            <div className="space-y-0.5">
              <Label htmlFor="bg-removal">Background Removal</Label>
              <p className="text-xs text-muted-foreground">
                Remove light pollution gradient
              </p>
            </div>
            <Switch
              id="bg-removal"
              checked={backgroundRemoval}
              onCheckedChange={setBackgroundRemoval}
            />
          </div>

          <div className="flex items-center justify-between">
            <div className="space-y-0.5">
              <Label htmlFor="star-reduction">Star Reduction</Label>
              <p className="text-xs text-muted-foreground">
                Reduce star brightness to emphasize nebulosity
              </p>
            </div>
            <Switch
              id="star-reduction"
              checked={starReduction}
              onCheckedChange={setStarReduction}
            />
          </div>

          <div className="flex items-center justify-between">
            <div className="space-y-0.5">
              <Label htmlFor="color-cal">Color Calibration</Label>
              <p className="text-xs text-muted-foreground">
                Neutralize background color cast
              </p>
            </div>
            <Switch
              id="color-cal"
              checked={colorCalibration}
              onCheckedChange={setColorCalibration}
            />
          </div>
        </div>

        <h4 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Noise
        </h4>
        {/* Noise Reduction */}
        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <Label htmlFor="noise-reduction">Noise Reduction</Label>
            <span className="text-sm text-muted-foreground">
              {noiseReduction === 0
                ? "Off"
                : `${(noiseReduction * 100).toFixed(0)}%`}
            </span>
          </div>
          <Slider
            id="noise-reduction"
            min={0}
            max={100}
            step={5}
            value={[noiseReduction * 100]}
            onValueChange={(v) => setNoiseReduction(v[0] / 100)}
          />
          <p className="text-xs text-muted-foreground">
            Reduce noise — wavelet denoise on the server, Gaussian blur on
            desktop (may soften details)
          </p>
        </div>
      </div>

      {/* Progress Section - shown during processing */}
      {isProcessing && (
        <div className="space-y-3 p-4 bg-muted/50 rounded-lg border">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Loader2 className="w-4 h-4 animate-spin text-teal-500" />
              <span className="font-medium">
                {STEP_LABELS[progressStep] || progressStep || "Processing..."}
              </span>
            </div>
            <span className="text-sm text-muted-foreground">
              {progressPercent.toFixed(0)}%
            </span>
          </div>
          <Progress value={progressPercent} className="h-2" />
          {progressMessage && (
            <p className="text-xs text-muted-foreground">{progressMessage}</p>
          )}
        </div>
      )}

      {externalConflict && (
        <div className="flex gap-3 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-sm">
          <AlertTriangle className="w-5 h-5 shrink-0 text-amber-400" />
          <div className="space-y-1">
            <p className="font-medium">Replace your external processing?</p>
            <p className="text-muted-foreground">
              This image's preview was attached from outside Astra. Processing
              here replaces it with Astra's result; the attached file stays
              stored and the original FITS is untouched.
            </p>
          </div>
        </div>
      )}

      <div className="flex justify-end gap-2">
        <Button
          variant="outline"
          size="sm"
          onClick={onClose}
          disabled={isProcessing}
        >
          Cancel
        </Button>
        {externalConflict ? (
          <Button
            variant="destructive"
            size="sm"
            onClick={() => handleProcess(true)}
            disabled={isProcessing}
          >
            {isProcessing ? (
              <>
                <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                Processing...
              </>
            ) : (
              <>
                <Sparkles className="w-4 h-4 mr-2" />
                Replace and Process
              </>
            )}
          </Button>
        ) : (
          <Button
            size="sm"
            onClick={() => handleProcess()}
            disabled={isProcessing}
          >
            {isProcessing ? (
              <>
                <Loader2 className="w-4 h-4 mr-2 animate-spin" />
                Processing...
              </>
            ) : (
              <>
                <Sparkles className="w-4 h-4 mr-2" />
                Process Image
              </>
            )}
          </Button>
        )}
      </div>
    </div>
  );
}

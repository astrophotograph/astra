/**
 * Settings Page - Location management, backups, and app configuration
 */

import { useState, useEffect, useMemo } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import equipmentCatalog from "@/data/equipment-catalog.json";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  Settings,
  Database,
  Info,
  MapPin,
  Download,
  Upload,
  Trash2,
  RefreshCw,
  HardDrive,
  Compass,
  Mountain,
  FileUp,
  Plus,
  Check,
  Edit2,
  Telescope,
  Camera as CameraIcon,
  Crosshair,
  Circle,
  Search,
  Eye,
  EyeOff,
  Wrench,
  FolderSearch,
  X,
  FolderPlus,
  Code,
  ToggleLeft,
  ToggleRight,
  ChevronUp,
  ChevronDown,
  Play,
  Loader2,
} from "lucide-react";
import {
  appApi,
  autoImportApi,
  backupApi,
  imageApi,
  isTauri,
  listen,
  shareApi,
  type AutoImportConfig,
  type AutoImportStatus,
  type BackupInfo,
  type PathPrefix,
  type PopulateFitsUrlsResult,
  type GalleryDaemonStatus,
  type VerificationReport,
} from "@/lib/tauri/commands";
import { fetchMe, signOut, type SessionUser } from "@/lib/auth-web";
import AccessTokensCard from "@/components/AccessTokensCard";
import SubdomainCard from "@/components/SubdomainCard";
import { plateSolveApi } from "@/lib/tauri/commands";
import {
  SOLVER_IDS,
  SOLVER_LABELS,
  buildChainEntry,
  loadAstapPath,
  loadSolveFieldPath,
  loadSolverChain,
  saveAstapPath,
  saveSolveFieldPath,
  saveSolverChain,
  type SolverId,
} from "@/lib/solver-config";
import { open } from "@tauri-apps/plugin-dialog";
import {
  parseHorizonFile,
  type HorizonProfile,
  type ObserverLocation,
  type EquipmentSet,
  type Telescope as TelescopeType,
  type Mount as MountType,
  type Camera as CameraType,
  type Filter as FilterType,
  type GuideScope as GuideScopeType,
  type GuideCamera as GuideCameraType,
} from "@/lib/astronomy-utils";
import { useLocations } from "@/contexts/LocationContext";
import { useSettings } from "@/hooks/useSettings";
import { useEquipment } from "@/contexts/EquipmentContext";
import { MoonPhase } from "@/components/MoonPhase";
import {
  checkPermissions,
  requestPermissions,
  getCurrentPosition,
} from "@tauri-apps/plugin-geolocation";

interface AppInfo {
  name: string;
  version: string;
  description: string;
}

// Equipment presets for common smart telescopes
interface EquipmentPreset {
  id: string;
  name: string;
  telescope: {
    name: string;
    aperture: string;
    focalLength: string;
    type: string;
  };
  mount: { name: string; type: string };
  camera: {
    name: string;
    sensorWidth: string;
    sensorHeight: string;
    pixelSize: string;
    resolution: string;
  };
  filters: string;
}

const EQUIPMENT_PRESETS: EquipmentPreset[] = [
  {
    id: "seestar-s50",
    name: "ZWO Seestar S50",
    telescope: {
      name: "Seestar S50 APO",
      aperture: "50",
      focalLength: "250",
      type: "Triplet APO (ED)",
    },
    mount: { name: "Seestar S50 Alt-Az", type: "Alt-Az" },
    camera: {
      name: "Sony IMX462",
      sensorWidth: "5.6",
      sensorHeight: "3.2",
      pixelSize: "2.9",
      resolution: "1920 x 1080",
    },
    filters: "IR-Cut, LP",
  },
  {
    id: "seestar-s30",
    name: "ZWO Seestar S30",
    telescope: {
      name: "Seestar S30 APO",
      aperture: "30",
      focalLength: "150",
      type: "Triplet APO (ED)",
    },
    mount: { name: "Seestar S30 Alt-Az", type: "Alt-Az" },
    camera: {
      name: "Sony IMX662",
      sensorWidth: "5.6",
      sensorHeight: "3.2",
      pixelSize: "2.9",
      resolution: "1920 x 1080",
    },
    filters: "IR-Cut, LP",
  },
  {
    id: "seestar-s30-pro",
    name: "ZWO Seestar S30 Pro",
    telescope: {
      name: "Seestar S30 Pro APO",
      aperture: "30",
      focalLength: "160",
      type: "Quadruplet APO (ED)",
    },
    mount: { name: "Seestar S30 Pro Alt-Az", type: "Alt-Az" },
    camera: {
      name: "Sony IMX585",
      sensorWidth: "11.1",
      sensorHeight: "6.3",
      pixelSize: "2.9",
      resolution: "3856 x 2180",
    },
    filters: "IR-Cut, LP, Dual-Band",
  },
];

type SettingsSection =
  | "account"
  | "locations"
  | "equipment"
  | "plate-solving"
  | "auto-import"
  | "sharing"
  | "database"
  | "about"
  | "developer";

/** Sections that manage local resources — hidden in the browser build. */
const DESKTOP_ONLY_SECTIONS: SettingsSection[] = [
  "plate-solving",
  "auto-import",
  "sharing",
  "database",
];

const ALL_SETTINGS_SECTIONS: {
  id: SettingsSection;
  label: string;
  icon: React.ReactNode;
}[] = [
  // Web only: identity + sign-out for the cookie session. Desktop has no
  // session to show.
  { id: "account", label: "Account", icon: <Info className="w-4 h-4" /> },
  { id: "locations", label: "Locations", icon: <MapPin className="w-4 h-4" /> },
  {
    id: "equipment",
    label: "Equipment",
    icon: <Telescope className="w-4 h-4" />,
  },
  {
    id: "plate-solving",
    label: "Plate Solving",
    icon: <Crosshair className="w-4 h-4" />,
  },
  {
    id: "auto-import",
    label: "Auto-Import",
    icon: <FolderSearch className="w-4 h-4" />,
  },
  { id: "sharing", label: "Sharing", icon: <Upload className="w-4 h-4" /> },
  { id: "database", label: "Database", icon: <Database className="w-4 h-4" /> },
  { id: "about", label: "About", icon: <Info className="w-4 h-4" /> },
  { id: "developer", label: "Developer", icon: <Code className="w-4 h-4" /> },
];

const SETTINGS_SECTIONS = ALL_SETTINGS_SECTIONS.filter((section) =>
  isTauri()
    ? section.id !== "account"
    : !DESKTOP_ONLY_SECTIONS.includes(section.id),
);

export default function AdminPage() {
  const { developerMode, setDeveloperMode } = useSettings();
  const [activeSection, setActiveSection] = useState<SettingsSection>(
    isTauri() ? "locations" : "account",
  );
  const [sessionUser, setSessionUser] = useState<SessionUser | null>(null);
  const [appInfo, setAppInfo] = useState<AppInfo | null>(null);
  const [backups, setBackups] = useState<BackupInfo[]>([]);
  const [isLoadingBackups, setIsLoadingBackups] = useState(false);
  const [isCreatingBackup, setIsCreatingBackup] = useState(false);
  const [restoreDialogOpen, setRestoreDialogOpen] = useState(false);
  const [selectedBackup, setSelectedBackup] = useState<BackupInfo | null>(null);
  const [isRestoring, setIsRestoring] = useState(false);

  // Sharing config
  const [daemonConfig, setDaemonConfig] = useState<GalleryDaemonStatus | null>(null);
  const [daemonUrl, setDaemonUrl] = useState("");
  const [daemonToken, setDaemonToken] = useState("");
  const [isSavingShare, setIsSavingShare] = useState(false);
  const [isTestingShare, setIsTestingShare] = useState(false);

  // FITS URL population
  const [isPopulatingFits, setIsPopulatingFits] = useState(false);
  const [fitsPopulateResult, setFitsPopulateResult] =
    useState<PopulateFitsUrlsResult | null>(null);

  // Path remapping
  const [pathPrefixes, setPathPrefixes] = useState<PathPrefix[]>([]);
  const [isLoadingPrefixes, setIsLoadingPrefixes] = useState(false);
  const [remapOldPrefix, setRemapOldPrefix] = useState("");
  const [remapNewPrefix, setRemapNewPrefix] = useState("");
  const [isRemapping, setIsRemapping] = useState(false);
  const [isImporting, setIsImporting] = useState(false);

  // Library scan
  const [isScanningLibrary, setIsScanningLibrary] = useState(false);
  const [libraryScanResult, setLibraryScanResult] = useState<Awaited<ReturnType<typeof imageApi.scanUnimportedFiles>> | null>(null);
  const [imageStats, setImageStats] = useState<{ totalImages: number; stackedImages: number } | null>(null);
  const [scanRoots, setScanRoots] = useState<string[]>([]);
  const [verifyReport, setVerifyReport] = useState<VerificationReport | null>(null);
  const [isVerifying, setIsVerifying] = useState(false);
  const [verifyProgress, setVerifyProgress] = useState<{
    checked: number;
    total: number;
    currentFile: string;
    unreachable: number;
    drifted: number;
    variantsMissing: number;
  } | null>(null);
  const [sourceHealth, setSourceHealth] = useState<[string, boolean, number][] | null>(null);
  const [regeneratingIds, setRegeneratingIds] = useState<Set<string>>(new Set());
  const [derivedRoots, setDerivedRoots] = useState<Array<{
    path: string;
    contributingImages: number;
  }> | null>(null);
  const [isDerivingRoots, setIsDerivingRoots] = useState(false);
  const [scanScope, setScanScope] = useState<
    Array<{ path: string; contributingImages: number }>
  >([]);
  const [showScanScope, setShowScanScope] = useState(false);

  // Location management
  const {
    locations,
    activeLocation,
    setActiveLocationId,
    addLocation,
    updateLocation,
    deleteLocation,
  } = useLocations();

  // Equipment management
  const {
    equipmentSets,
    addEquipmentSet,
    updateEquipmentSet,
    deleteEquipmentSet,
  } = useEquipment();

  // New/Edit location dialog
  const [locationDialogOpen, setLocationDialogOpen] = useState(false);
  const [editingLocationId, setEditingLocationId] = useState<string | null>(
    null,
  );
  const [locationForm, setLocationForm] = useState({
    name: "",
    latitude: "",
    longitude: "",
    horizonText: "",
    equipmentIds: [] as string[],
  });

  // New/Edit equipment dialog
  const [equipmentDialogOpen, setEquipmentDialogOpen] = useState(false);
  const [editingEquipmentId, setEditingEquipmentId] = useState<string | null>(
    null,
  );
  const [equipmentForm, setEquipmentForm] = useState({
    name: "",
    telescope: { name: "", aperture: "", focalLength: "", type: "" },
    mount: { name: "", type: "" },
    camera: {
      name: "",
      sensorWidth: "",
      sensorHeight: "",
      pixelSize: "",
      resolution: "",
    },
    filters: "", // Comma-separated filter names
    guideScope: { name: "", aperture: "", focalLength: "" },
    guideCamera: { name: "", pixelSize: "" },
  });

  // Equipment catalog search
  const [telescopeSearch, setTelescopeSearch] = useState("");
  const [cameraSearch, setCameraSearch] = useState("");
  const [mountSearch, setMountSearch] = useState("");

  // Filtered catalog results
  const filteredTelescopes = useMemo(() => {
    if (!telescopeSearch.trim()) return [];
    const search = telescopeSearch.toLowerCase();
    return equipmentCatalog.telescopes
      .filter(
        (t) =>
          t.name.toLowerCase().includes(search) ||
          t.brand.toLowerCase().includes(search) ||
          t.model.toLowerCase().includes(search),
      )
      .slice(0, 8);
  }, [telescopeSearch]);

  const filteredCameras = useMemo(() => {
    if (!cameraSearch.trim()) return [];
    const search = cameraSearch.toLowerCase();
    return equipmentCatalog.cameras
      .filter(
        (c) =>
          c.name.toLowerCase().includes(search) ||
          c.brand.toLowerCase().includes(search) ||
          c.model.toLowerCase().includes(search),
      )
      .slice(0, 8);
  }, [cameraSearch]);

  const filteredMounts = useMemo(() => {
    if (!mountSearch.trim()) return [];
    const search = mountSearch.toLowerCase();
    return equipmentCatalog.mounts
      .filter(
        (m) =>
          m.name.toLowerCase().includes(search) ||
          m.brand.toLowerCase().includes(search) ||
          m.model.toLowerCase().includes(search),
      )
      .slice(0, 8);
  }, [mountSearch]);

  // Auto-import settings
  const [autoImportConfig, setAutoImportConfig] = useState<AutoImportConfig>(
    () => {
      const saved = localStorage.getItem("auto_import_config");
      if (saved) {
        try {
          return JSON.parse(saved);
        } catch {
          // ignore
        }
      }
      return { sources: [], pollIntervalSecs: 300, enabled: false, plateSolve: false };
    },
  );
  const [autoImportStatus, setAutoImportStatus] =
    useState<AutoImportStatus | null>(null);

  // Plate solving settings
  const [plateSolveSolver, setPlateSolveSolver] = useState(
    () => localStorage.getItem("plate_solve_solver") || "nova",
  );
  const [astrometryApiKey, setAstrometryApiKey] = useState(
    () => localStorage.getItem("astrometry_api_key") || "",
  );
  const [localAstrometryUrl, setLocalAstrometryUrl] = useState(
    () => localStorage.getItem("local_astrometry_url") || "",
  );
  const [showApiKey, setShowApiKey] = useState(false);
  const [tetra3DbPath, setTetra3DbPath] = useState(
    () => localStorage.getItem("tetra3_db_path") || "",
  );
  const [solverChain, setSolverChain] = useState<SolverId[]>(loadSolverChain);
  const [astapPath, setAstapPath] = useState(loadAstapPath);
  const [solveFieldPath, setSolveFieldPath] = useState(loadSolveFieldPath);
  const [testingSolver, setTestingSolver] = useState<SolverId | null>(null);
  const [solverTestResults, setSolverTestResults] = useState<
    Record<string, string>
  >({});
  const [isDownloadingDb, setIsDownloadingDb] = useState(false);
  const [downloadProgress, setDownloadProgress] = useState<{
    label: string;
    downloaded: number;
    total: number;
  } | null>(null);
  const [downloadedDbs, setDownloadedDbs] = useState<Record<string, boolean>>({});
  const [scanProgress, setScanProgress] = useState<{
    filesScanned: number;
    unimportedFound: number;
    currentDir: string;
    dirIndex: number;
    dirTotal: number;
  } | null>(null);

  // Check which tetra3 databases are already downloaded
  const checkDownloadedDbs = async () => {
    try {
      const { exists, BaseDirectory } = await import("@tauri-apps/plugin-fs");
      const results: Record<string, boolean> = {};
      for (const f of ["tetra3_unified_05_5deg.bin"]) {
        results[f] = await exists(`tetra3/${f}`, { baseDir: BaseDirectory.AppData });
      }
      setDownloadedDbs(results);
    } catch {
      // ignore — fs may not be available during SSR or initial load
    }
  };

  // Load app info and backups
  useEffect(() => {
    appApi.getInfo().then(setAppInfo).catch(console.error);
    if (!isTauri()) {
      // Web: only the session identity — every load below manages local
      // resources behind hidden sections.
      fetchMe().then(setSessionUser).catch(console.error);
      return;
    }
    loadBackups();
    loadShareConfig();
    autoImportApi.getStatus().then(setAutoImportStatus).catch(console.error);
    checkDownloadedDbs();
    imageApi.getImageStats().then(setImageStats).catch(console.error);
    imageApi.getScanRoots().then(setScanRoots).catch(console.error);
  }, []);

  // Poll auto-import status and listen for events
  useEffect(() => {
    if (!isTauri()) return;
    // Listen for backend events
    const unlisten = listen<AutoImportStatus>(
      "auto-import-status",
      (event) => {
        setAutoImportStatus(event.payload);
      },
    );

    // Poll every 5 seconds when enabled
    const interval = setInterval(() => {
      if (autoImportConfig.enabled) {
        autoImportApi.getStatus().then(setAutoImportStatus).catch(console.error);
      }
    }, 5000);

    return () => {
      unlisten.then((fn) => fn());
      clearInterval(interval);
    };
  }, [autoImportConfig.enabled]);

  // Listen for tetra3 download progress events from the Rust backend
  useEffect(() => {
    const unlisten = listen<{ filename: string; downloaded: number; total: number }>(
      "tetra3-download-progress",
      (event) => {
        setDownloadProgress((prev) =>
          prev
            ? { ...prev, downloaded: event.payload.downloaded, total: event.payload.total }
            : prev,
        );
      },
    );
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // Listen for unimported-scan progress events from the Rust backend
  useEffect(() => {
    const unlisten = listen<{
      filesScanned: number;
      unimportedFound: number;
      currentDir: string;
      dirIndex: number;
      dirTotal: number;
    }>("unimported-scan-progress", (event) => {
      setScanProgress(event.payload);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // Listen for library-verification progress events from the Rust backend
  useEffect(() => {
    const unlisten = listen<{
      checked: number;
      total: number;
      currentFile: string;
      unreachable: number;
      drifted: number;
      variantsMissing: number;
    }>("library-verification-progress", (event) => {
      setVerifyProgress(event.payload);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // Capture the list of directories the unimported scan is about to walk
  useEffect(() => {
    const unlisten = listen<Array<{ path: string; contributingImages: number }>>(
      "unimported-scan-started",
      (event) => {
        setScanScope(event.payload);
      },
    );
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  // Auto-import handlers
  const saveAutoImportConfig = (config: AutoImportConfig) => {
    setAutoImportConfig(config);
    localStorage.setItem("auto_import_config", JSON.stringify(config));
  };

  // Build config with plate solve settings from localStorage
  const buildFullConfig = (base: AutoImportConfig): AutoImportConfig => ({
    ...base,
    plateSolveSolver: plateSolveSolver || undefined,
    plateSolveApiKey: astrometryApiKey || undefined,
    plateSolveApiUrl: localAstrometryUrl || undefined,
  });

  const handleToggleAutoImport = async () => {
    const newEnabled = !autoImportConfig.enabled;
    const newConfig = { ...autoImportConfig, enabled: newEnabled };
    saveAutoImportConfig(newConfig);

    try {
      if (newEnabled) {
        await autoImportApi.start(buildFullConfig(newConfig));
        toast.success("Auto-import started");
      } else {
        await autoImportApi.stop();
        toast.success("Auto-import stopped");
      }
      const status = await autoImportApi.getStatus();
      setAutoImportStatus(status);
    } catch (e) {
      toast.error("Failed to toggle auto-import: " + e);
    }
  };

  const handleAddSource = async () => {
    const selected = await open({ directory: true, multiple: false });
    if (selected && typeof selected === "string") {
      if ((autoImportConfig.sources || []).some((s) => s.watchFolder === selected)) {
        toast.error("Source already configured");
        return;
      }
      // Derive a name from the last path segment
      const name = selected.split("/").filter(Boolean).pop() || "source";
      const newConfig = {
        ...autoImportConfig,
        sources: [...(autoImportConfig.sources || []), { name, watchFolder: selected }],
      };
      saveAutoImportConfig(newConfig);
      if (autoImportConfig.enabled) {
        await autoImportApi.start(buildFullConfig(newConfig)).catch(console.error);
      }
    }
  };

  const handleRemoveSource = async (index: number) => {
    const newConfig = {
      ...autoImportConfig,
      sources: (autoImportConfig.sources || []).filter((_, i) => i !== index),
    };
    saveAutoImportConfig(newConfig);
    if (autoImportConfig.enabled) {
      await autoImportApi.start(buildFullConfig(newConfig)).catch(console.error);
    }
  };

  const handleUpdateSource = (index: number, updates: Partial<import("@/lib/tauri/commands").ImportSource>) => {
    const sources = [...(autoImportConfig.sources || [])];
    sources[index] = { ...sources[index], ...updates };
    const newConfig = { ...autoImportConfig, sources };
    saveAutoImportConfig(newConfig);
  };

  const handleScanNow = async () => {
    if ((autoImportConfig.sources || []).length === 0) {
      toast.error("No sources configured");
      return;
    }
    try {
      const status = await autoImportApi.scanNow(buildFullConfig(autoImportConfig));
      setAutoImportStatus(status);
      if (status.lastImportCount > 0) {
        toast.success(`Imported ${status.lastImportCount} new images`);
      } else {
        toast.info("No new images found");
      }
    } catch (e) {
      toast.error("Scan failed: " + e);
    }
  };

  const loadShareConfig = async () => {
    try {
      const cfg = await shareApi.getDaemonConfig();
      setDaemonConfig(cfg);
      if (cfg) {
        setDaemonUrl(cfg.baseUrl);
      }
    } catch (e) {
      console.error("Failed to load gallery daemon config:", e);
    }
  };

  const handleSaveShareConfig = async () => {
    setIsSavingShare(true);
    try {
      await shareApi.configureDaemon({ baseUrl: daemonUrl, token: daemonToken });
      toast.success("Gallery daemon configured");
      setDaemonToken("");
      await loadShareConfig();
    } catch (e) {
      toast.error("Failed to save daemon config: " + e);
    } finally {
      setIsSavingShare(false);
    }
  };

  const handleTestShareUpload = async () => {
    setIsTestingShare(true);
    try {
      const handle = await shareApi.testDaemon();
      toast.success(`Connected as @${handle}`);
    } catch (e) {
      toast.error("Connection test failed: " + e);
    } finally {
      setIsTestingShare(false);
    }
  };

  const handleClearShareConfig = async () => {
    try {
      await shareApi.clearDaemonConfig();
      setDaemonConfig(null);
      setDaemonUrl("");
      setDaemonToken("");
      toast.success("Gallery daemon config cleared");
    } catch (e) {
      toast.error("Failed to clear daemon config: " + e);
    }
  };

  // Load backups list
  const loadBackups = async () => {
    setIsLoadingBackups(true);
    try {
      const backupList = await backupApi.list();
      setBackups(backupList);
    } catch (err) {
      console.error("Failed to load backups:", err);
    } finally {
      setIsLoadingBackups(false);
    }
  };

  // Create backup
  const handleCreateBackup = async () => {
    setIsCreatingBackup(true);
    try {
      const result = await backupApi.create();
      if (result.success) {
        toast.success("Backup created successfully");
        loadBackups();
      } else {
        toast.error(result.message);
      }
    } catch (err) {
      toast.error("Failed to create backup");
      console.error(err);
    } finally {
      setIsCreatingBackup(false);
    }
  };

  // Restore backup
  const handleRestoreBackup = async () => {
    if (!selectedBackup) return;

    setIsRestoring(true);
    try {
      const result = await backupApi.restore(selectedBackup.path);
      if (result.success) {
        toast.success(
          "Database restored successfully. Please restart the app.",
        );
        setRestoreDialogOpen(false);
      } else {
        toast.error(result.message);
      }
    } catch (err) {
      toast.error("Failed to restore backup");
      console.error(err);
    } finally {
      setIsRestoring(false);
    }
  };

  // Delete backup
  const handleDeleteBackup = async (backup: BackupInfo) => {
    try {
      const result = await backupApi.delete(backup.path);
      if (result.success) {
        toast.success("Backup deleted");
        loadBackups();
      } else {
        toast.error(result.message);
      }
    } catch (err) {
      toast.error("Failed to delete backup");
      console.error(err);
    }
  };

  // Populate FITS URLs for all images
  const handlePopulateFitsUrls = async () => {
    setIsPopulatingFits(true);
    setFitsPopulateResult(null);
    try {
      const result = await imageApi.populateFitsUrls();
      setFitsPopulateResult(result);
      if (result.updated > 0) {
        toast.success(`Updated ${result.updated} images with FITS URLs`);
      } else {
        toast.info("No images needed FITS URL updates");
      }
    } catch (err) {
      toast.error("Failed to populate FITS URLs");
      console.error(err);
    } finally {
      setIsPopulatingFits(false);
    }
  };

  // Import backup from file
  const handleImportBackup = async () => {
    const selected = await open({
      title: "Import Astra Backup",
      filters: [{ name: "Database", extensions: ["db"] }],
      multiple: false,
      directory: false,
    });

    if (!selected) return;

    setIsImporting(true);
    try {
      const result = await backupApi.import(selected);
      if (result.success) {
        toast.success(
          "Database imported successfully. Please restart the app for changes to take effect.",
        );
        // Load path prefixes to offer remapping
        loadPathPrefixes();
      } else {
        toast.error(result.message);
      }
    } catch (err) {
      toast.error("Failed to import backup");
      console.error(err);
    } finally {
      setIsImporting(false);
    }
  };

  // Load path prefixes for remapping
  const loadPathPrefixes = async () => {
    setIsLoadingPrefixes(true);
    try {
      const prefixes = await backupApi.getPathPrefixes();
      setPathPrefixes(prefixes);
      if (prefixes.length > 0) {
        setRemapOldPrefix(prefixes[0].prefix);
      }
    } catch (err) {
      console.error("Failed to load path prefixes:", err);
    } finally {
      setIsLoadingPrefixes(false);
    }
  };

  // Remap image paths
  const handleRemapPaths = async () => {
    if (!remapOldPrefix.trim() || !remapNewPrefix.trim()) {
      toast.error("Both old and new path prefixes are required");
      return;
    }
    setIsRemapping(true);
    try {
      const result = await backupApi.remapPaths(remapOldPrefix, remapNewPrefix);
      if (result.success) {
        toast.success(result.message);
        loadPathPrefixes(); // Refresh prefixes
      } else {
        toast.error("Remap failed");
      }
    } catch (err) {
      toast.error(`Failed to remap paths: ${String(err)}`);
      console.error(err);
    } finally {
      setIsRemapping(false);
    }
  };

  // Open dialog to add new location
  const openAddLocationDialog = () => {
    setEditingLocationId(null);
    setLocationForm({
      name: "",
      latitude: "",
      longitude: "",
      horizonText: "",
      equipmentIds: [],
    });
    setLocationDialogOpen(true);
  };

  // Open dialog to edit existing location
  const openEditLocationDialog = (location: ObserverLocation) => {
    setEditingLocationId(location.id);
    setLocationForm({
      name: location.name,
      latitude: location.latitude.toString(),
      longitude: location.longitude.toString(),
      horizonText:
        location.horizon?.points
          .map((p) => `${p.azimuth} ${p.altitude}`)
          .join("\n") || "",
      equipmentIds: location.equipmentIds || [],
    });
    setLocationDialogOpen(true);
  };

  // Open dialog to add new equipment
  const openAddEquipmentDialog = () => {
    setEditingEquipmentId(null);
    setEquipmentForm({
      name: "",
      telescope: { name: "", aperture: "", focalLength: "", type: "" },
      mount: { name: "", type: "" },
      camera: {
        name: "",
        sensorWidth: "",
        sensorHeight: "",
        pixelSize: "",
        resolution: "",
      },
      filters: "",
      guideScope: { name: "", aperture: "", focalLength: "" },
      guideCamera: { name: "", pixelSize: "" },
    });
    setEquipmentDialogOpen(true);
  };

  // Open dialog to edit existing equipment
  const openEditEquipmentDialog = (equipment: EquipmentSet) => {
    setEditingEquipmentId(equipment.id);
    setEquipmentForm({
      name: equipment.name,
      telescope: {
        name: equipment.telescope?.name || "",
        aperture: equipment.telescope?.aperture?.toString() || "",
        focalLength: equipment.telescope?.focalLength?.toString() || "",
        type: equipment.telescope?.type || "",
      },
      mount: {
        name: equipment.mount?.name || "",
        type: equipment.mount?.type || "",
      },
      camera: {
        name: equipment.camera?.name || "",
        sensorWidth: equipment.camera?.sensorWidth?.toString() || "",
        sensorHeight: equipment.camera?.sensorHeight?.toString() || "",
        pixelSize: equipment.camera?.pixelSize?.toString() || "",
        resolution: equipment.camera?.resolution || "",
      },
      filters: equipment.filters?.map((f) => f.name).join(", ") || "",
      guideScope: {
        name: equipment.guideScope?.name || "",
        aperture: equipment.guideScope?.aperture?.toString() || "",
        focalLength: equipment.guideScope?.focalLength?.toString() || "",
      },
      guideCamera: {
        name: equipment.guideCamera?.name || "",
        pixelSize: equipment.guideCamera?.pixelSize?.toString() || "",
      },
    });
    setEquipmentDialogOpen(true);
  };

  // Get current location using Tauri geolocation plugin
  const autoDetectLocation = async () => {
    try {
      // Check and request permissions (required on macOS)
      let perms = await checkPermissions();
      if (perms.location !== "granted") {
        perms = await requestPermissions(["location"]);
        if (perms.location === "denied") {
          toast.error(
            "Location permission denied. Please enable location access in System Settings.",
          );
          return;
        }
      }

      const position = await getCurrentPosition();
      setLocationForm((prev) => ({
        ...prev,
        latitude: position.coords.latitude.toString(),
        longitude: position.coords.longitude.toString(),
      }));
      toast.success("Location detected");
    } catch (error) {
      console.error("Geolocation error:", error);
      const msg = String(error);
      if (msg.includes("denied") || msg.includes("permission")) {
        toast.error(
          "Location permission denied. Enable location access in System Settings > Privacy & Security > Location Services.",
        );
      } else {
        toast.error(`Location error: ${msg}`);
      }
    }
  };

  // Handle horizon file upload in dialog
  const handleHorizonFileUpload = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;

    const reader = new FileReader();
    reader.onload = (event) => {
      const text = event.target?.result as string;
      setLocationForm((prev) => ({ ...prev, horizonText: text }));
      const profile = parseHorizonFile(text);
      toast.success(`Loaded ${profile.points.length} horizon points`);
    };
    reader.readAsText(file);
    e.target.value = "";
  };

  // Save location (add or update)
  const handleSaveLocation = () => {
    const lat = parseFloat(locationForm.latitude);
    const lng = parseFloat(locationForm.longitude);

    if (!locationForm.name.trim()) {
      toast.error("Please enter a location name");
      return;
    }
    if (isNaN(lat) || lat < -90 || lat > 90) {
      toast.error("Please enter a valid latitude (-90 to 90)");
      return;
    }
    if (isNaN(lng) || lng < -180 || lng > 180) {
      toast.error("Please enter a valid longitude (-180 to 180)");
      return;
    }

    const horizon: HorizonProfile | undefined = locationForm.horizonText.trim()
      ? parseHorizonFile(locationForm.horizonText)
      : undefined;

    if (editingLocationId) {
      updateLocation(editingLocationId, {
        name: locationForm.name,
        latitude: lat,
        longitude: lng,
        horizon,
        equipmentIds:
          locationForm.equipmentIds.length > 0
            ? locationForm.equipmentIds
            : undefined,
      });
      toast.success("Location updated");
    } else {
      addLocation({
        name: locationForm.name,
        latitude: lat,
        longitude: lng,
        horizon,
        equipmentIds:
          locationForm.equipmentIds.length > 0
            ? locationForm.equipmentIds
            : undefined,
      });
      toast.success("Location added");
    }

    setLocationDialogOpen(false);
  };

  // Save equipment (add or update)
  const handleSaveEquipment = () => {
    if (!equipmentForm.name.trim()) {
      toast.error("Please enter an equipment set name");
      return;
    }

    // Build telescope object if any fields are filled
    const telescope: TelescopeType | undefined =
      equipmentForm.telescope.name.trim()
        ? {
            name: equipmentForm.telescope.name,
            aperture: equipmentForm.telescope.aperture
              ? parseFloat(equipmentForm.telescope.aperture)
              : undefined,
            focalLength: equipmentForm.telescope.focalLength
              ? parseFloat(equipmentForm.telescope.focalLength)
              : undefined,
            type: equipmentForm.telescope.type || undefined,
          }
        : undefined;

    // Build mount object if any fields are filled
    const mount: MountType | undefined = equipmentForm.mount.name.trim()
      ? {
          name: equipmentForm.mount.name,
          type: equipmentForm.mount.type || undefined,
        }
      : undefined;

    // Build camera object if any fields are filled
    const camera: CameraType | undefined = equipmentForm.camera.name.trim()
      ? {
          name: equipmentForm.camera.name,
          sensorWidth: equipmentForm.camera.sensorWidth
            ? parseFloat(equipmentForm.camera.sensorWidth)
            : undefined,
          sensorHeight: equipmentForm.camera.sensorHeight
            ? parseFloat(equipmentForm.camera.sensorHeight)
            : undefined,
          pixelSize: equipmentForm.camera.pixelSize
            ? parseFloat(equipmentForm.camera.pixelSize)
            : undefined,
          resolution: equipmentForm.camera.resolution || undefined,
        }
      : undefined;

    // Build filters array from comma-separated names
    const filters: FilterType[] | undefined = equipmentForm.filters.trim()
      ? equipmentForm.filters
          .split(",")
          .map((f) => ({ name: f.trim() }))
          .filter((f) => f.name)
      : undefined;

    // Build guide scope object if any fields are filled
    const guideScope: GuideScopeType | undefined =
      equipmentForm.guideScope.name.trim()
        ? {
            name: equipmentForm.guideScope.name,
            aperture: equipmentForm.guideScope.aperture
              ? parseFloat(equipmentForm.guideScope.aperture)
              : undefined,
            focalLength: equipmentForm.guideScope.focalLength
              ? parseFloat(equipmentForm.guideScope.focalLength)
              : undefined,
          }
        : undefined;

    // Build guide camera object if any fields are filled
    const guideCamera: GuideCameraType | undefined =
      equipmentForm.guideCamera.name.trim()
        ? {
            name: equipmentForm.guideCamera.name,
            pixelSize: equipmentForm.guideCamera.pixelSize
              ? parseFloat(equipmentForm.guideCamera.pixelSize)
              : undefined,
          }
        : undefined;

    if (editingEquipmentId) {
      updateEquipmentSet(editingEquipmentId, {
        name: equipmentForm.name,
        telescope,
        mount,
        camera,
        filters,
        guideScope,
        guideCamera,
      });
      toast.success("Equipment updated");
    } else {
      addEquipmentSet({
        name: equipmentForm.name,
        telescope,
        mount,
        camera,
        filters,
        guideScope,
        guideCamera,
      });
      toast.success("Equipment added");
    }

    setEquipmentDialogOpen(false);
  };

  // Delete equipment with confirmation
  const handleDeleteEquipment = (id: string) => {
    // Check if any location is using this equipment
    const usedByLocations = locations.filter((loc) =>
      loc.equipmentIds?.includes(id),
    );
    if (usedByLocations.length > 0) {
      toast.error(
        `This equipment is used by ${usedByLocations.length} location(s). Remove it from locations first.`,
      );
      return;
    }
    deleteEquipmentSet(id);
    toast.success("Equipment deleted");
  };

  // Toggle equipment association with location
  const toggleEquipmentForLocation = (equipmentId: string) => {
    setLocationForm((prev) => {
      const current = prev.equipmentIds;
      if (current.includes(equipmentId)) {
        return {
          ...prev,
          equipmentIds: current.filter((id) => id !== equipmentId),
        };
      } else {
        return { ...prev, equipmentIds: [...current, equipmentId] };
      }
    });
  };

  // Get equipment summary string
  const getEquipmentSummary = (equipment: EquipmentSet): string => {
    const parts: string[] = [];
    if (equipment.telescope) parts.push(equipment.telescope.name);
    if (equipment.camera) parts.push(equipment.camera.name);
    if (equipment.mount) parts.push(equipment.mount.name);
    return parts.length > 0 ? parts.join(" + ") : "No components defined";
  };

  // Apply equipment preset to form
  const applyEquipmentPreset = (presetId: string) => {
    const preset = EQUIPMENT_PRESETS.find((p) => p.id === presetId);
    if (!preset) return;

    setEquipmentForm({
      name: preset.name,
      telescope: { ...preset.telescope },
      mount: { ...preset.mount },
      camera: { ...preset.camera },
      filters: preset.filters,
      guideScope: { name: "", aperture: "", focalLength: "" },
      guideCamera: { name: "", pixelSize: "" },
    });
    toast.success(`Applied "${preset.name}" preset`);
  };

  // Select telescope from catalog
  const selectCatalogTelescope = (
    telescope: (typeof equipmentCatalog.telescopes)[0],
  ) => {
    setEquipmentForm((prev) => ({
      ...prev,
      telescope: {
        name: telescope.name,
        aperture: telescope.aperture.toString(),
        focalLength: telescope.focalLength.toString(),
        type: telescope.type,
      },
    }));
    setTelescopeSearch("");
    toast.success(`Selected ${telescope.name}`);
  };

  // Select camera from catalog
  const selectCatalogCamera = (
    camera: (typeof equipmentCatalog.cameras)[0],
  ) => {
    setEquipmentForm((prev) => ({
      ...prev,
      camera: {
        name: camera.name,
        sensorWidth: camera.sensorWidth.toString(),
        sensorHeight: camera.sensorHeight.toString(),
        pixelSize: camera.pixelSize.toString(),
        resolution: camera.resolution,
      },
    }));
    setCameraSearch("");
    toast.success(`Selected ${camera.name}`);
  };

  // Select mount from catalog
  const selectCatalogMount = (mount: (typeof equipmentCatalog.mounts)[0]) => {
    setEquipmentForm((prev) => ({
      ...prev,
      mount: {
        name: mount.name,
        type: mount.type,
      },
    }));
    setMountSearch("");
    toast.success(`Selected ${mount.name}`);
  };

  // Delete location with confirmation
  const handleDeleteLocation = (id: string) => {
    if (locations.length === 1) {
      toast.error("Cannot delete the only location");
      return;
    }
    deleteLocation(id);
    toast.success("Location deleted");
  };

  // Get horizon stats for a location
  const getHorizonStats = (horizon?: HorizonProfile) => {
    if (!horizon?.points.length) return null;
    return {
      count: horizon.points.length,
      minAlt: Math.min(...horizon.points.map((p) => p.altitude)),
      maxAlt: Math.max(...horizon.points.map((p) => p.altitude)),
      avgAlt:
        horizon.points.reduce((sum, p) => sum + p.altitude, 0) /
        horizon.points.length,
    };
  };

  // Save plate solve solver preference
  const savePlateSolveSolver = (value: string) => {
    setPlateSolveSolver(value);
    localStorage.setItem("plate_solve_solver", value);
    toast.success("Solver preference saved");
  };

  // Save astrometry API key
  const saveAstrometryApiKey = () => {
    localStorage.setItem("astrometry_api_key", astrometryApiKey);
    toast.success("API key saved");
  };

  // Save local astrometry URL
  const saveLocalAstrometryUrl = () => {
    localStorage.setItem("local_astrometry_url", localAstrometryUrl);
    toast.success("Local API URL saved");
  };

  // Save tetra3 database path
  const saveTetra3DbPath = (path: string) => {
    setTetra3DbPath(path);
    localStorage.setItem("tetra3_db_path", path);
    toast.success("Tetra3 database path saved");
  };

  // Solver fallback chain
  const updateSolverChain = (chain: SolverId[]) => {
    setSolverChain(chain);
    saveSolverChain(chain);
  };

  const moveChainEntry = (index: number, dir: -1 | 1) => {
    const next = [...solverChain];
    const target = index + dir;
    if (target < 0 || target >= next.length) return;
    [next[index], next[target]] = [next[target], next[index]];
    updateSolverChain(next);
  };

  const saveAstapPathField = () => {
    saveAstapPath(astapPath.trim());
    toast.success(astapPath.trim() ? "ASTAP path saved" : "ASTAP path cleared");
  };

  const saveSolveFieldPathField = () => {
    saveSolveFieldPath(solveFieldPath.trim());
    toast.success(
      solveFieldPath.trim() ? "solve-field path saved" : "solve-field path cleared",
    );
  };

  const testSolverConfig = async (solver: SolverId) => {
    setTestingSolver(solver);
    setSolverTestResults((prev) => ({ ...prev, [solver]: "" }));
    try {
      const result = await plateSolveApi.testSolver(buildChainEntry(solver, 120));
      setSolverTestResults((prev) => ({
        ...prev,
        [solver]: result.success
          ? `Solved: RA ${result.centerRa.toFixed(4)}°, Dec ${result.centerDec.toFixed(4)}° in ${result.solveTime.toFixed(1)}s`
          : `Failed: ${result.errorMessage || "no solution"}`,
      }));
    } catch (e) {
      setSolverTestResults((prev) => ({ ...prev, [solver]: `Error: ${e}` }));
    } finally {
      setTestingSolver(null);
    }
  };

  // Browse for tetra3 database file
  const browseTetra3Db = async () => {
    const selected = await open({
      multiple: false,
      filters: [{ name: "Tetra3 Database", extensions: ["bin", "rkyv"] }],
    });
    if (selected) {
      saveTetra3DbPath(selected as string);
    }
  };

  // Download a tetra3 database from astra.gallery via Rust (streams to disk, emits progress)
  const downloadTetra3Db = async (filename: string, label: string) => {
    setIsDownloadingDb(true);
    setDownloadProgress({ label, downloaded: 0, total: 0 });
    try {
      const result = await imageApi.downloadTetra3Db(filename);
      saveTetra3DbPath(result.path);
      await checkDownloadedDbs();
      toast.success(`Downloaded ${label} (${formatSize(result.bytes)})`);
    } catch (err) {
      toast.error(`Download failed: ${err}`);
    } finally {
      setIsDownloadingDb(false);
      setDownloadProgress(null);
    }
  };

  // Format file size
  const formatSize = (bytes: number): string => {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  };

  // Run the unimported-files scan, optionally filtered to stacks only
  const runUnimportedScan = async (stacksOnly: boolean) => {
    setIsScanningLibrary(true);
    setScanProgress(null);
    setScanScope([]);
    setShowScanScope(false);
    try {
      const result = await imageApi.scanUnimportedFiles(undefined, stacksOnly);
      setLibraryScanResult(result);
      const label = stacksOnly ? "stacked" : "unimported";
      if (result.cancelled) {
        toast.info(
          `Scan cancelled — ${result.totalFiles} ${label} files found so far.`,
        );
      } else if (result.totalFiles === 0) {
        toast.success(
          stacksOnly
            ? "All stacked images on disk are already in the database."
            : "All images in known directories are already imported.",
        );
      } else {
        toast.info(
          `Found ${result.totalFiles} ${label} files (${formatSize(result.totalBytes)})`,
        );
      }
      // Refresh stats since the user is likely about to import new images
      imageApi.getImageStats().then(setImageStats).catch(console.error);
    } catch (e) {
      toast.error("Scan failed: " + e);
    } finally {
      setIsScanningLibrary(false);
      setScanProgress(null);
    }
  };

  const cancelUnimportedScan = async () => {
    try {
      await imageApi.cancelUnimportedScan();
    } catch (e) {
      console.error("Cancel failed:", e);
    }
  };

  // Library verification
  const runLibraryVerification = async () => {
    setIsVerifying(true);
    setVerifyProgress(null);
    // Mount-level health shown alongside the per-image results
    imageApi.checkSourceHealth().then(setSourceHealth).catch(console.error);
    try {
      const report = await imageApi.verifyLibrarySources();
      setVerifyReport(report);
      const flags =
        report.unreachable.length +
        report.drifted.length +
        report.variantsMissing.length;
      if (report.cancelled) {
        toast.info(`Verification cancelled — ${report.okCount} images checked OK so far.`);
      } else if (flags === 0) {
        toast.success(`All ${report.total} images verified.`);
      } else {
        toast.info(`Verification found ${flags} issue${flags === 1 ? "" : "s"}.`);
      }
    } catch (e) {
      toast.error("Verification failed: " + e);
    } finally {
      setIsVerifying(false);
      setVerifyProgress(null);
    }
  };

  const cancelLibraryVerification = async () => {
    try {
      await imageApi.cancelLibraryVerification();
    } catch (e) {
      console.error("Cancel failed:", e);
    }
  };

  const regenerateVariants = async (imageId: string) => {
    setRegeneratingIds((prev) => new Set(prev).add(imageId));
    try {
      // Fetching variants lazily regenerates missing ones
      await imageApi.getThumbnailHoardfs(imageId);
      await imageApi.getPreviewHoardfs(imageId);
      toast.success("Variants regenerated.");
      setVerifyReport((prev) =>
        prev
          ? {
              ...prev,
              variantsMissing: prev.variantsMissing.filter(
                (f) => f.imageId !== imageId,
              ),
            }
          : prev,
      );
    } catch (e) {
      toast.error("Regenerate failed: " + e);
    } finally {
      setRegeneratingIds((prev) => {
        const next = new Set(prev);
        next.delete(imageId);
        return next;
      });
    }
  };

  const removeFlaggedImage = async (imageId: string, filename: string) => {
    if (
      !window.confirm(
        `Remove "${filename}" from the library? The database record is deleted; files on disk are untouched.`,
      )
    ) {
      return;
    }
    try {
      await imageApi.delete(imageId);
      toast.success(`Removed ${filename} from the library.`);
      setVerifyReport((prev) =>
        prev
          ? {
              ...prev,
              unreachable: prev.unreachable.filter((f) => f.imageId !== imageId),
              drifted: prev.drifted.filter((f) => f.imageId !== imageId),
              variantsMissing: prev.variantsMissing.filter(
                (f) => f.imageId !== imageId,
              ),
            }
          : prev,
      );
    } catch (e) {
      toast.error("Remove failed: " + e);
    }
  };

  // Scan-root management
  const addScanRootFromPicker = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: true,
        title: "Choose a scan root",
      });
      if (!selected) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      let roots = scanRoots;
      for (const p of paths) {
        roots = await imageApi.addScanRoot(p);
      }
      setScanRoots(roots);
    } catch (e) {
      toast.error("Failed to add scan root: " + e);
    }
  };

  const handleRemoveScanRoot = async (path: string) => {
    try {
      setScanRoots(await imageApi.removeScanRoot(path));
    } catch (e) {
      toast.error("Failed to remove scan root: " + e);
    }
  };

  const deriveRoots = async () => {
    setIsDerivingRoots(true);
    try {
      const candidates = await imageApi.deriveScanRoots();
      setDerivedRoots(candidates);
      if (candidates.length === 0) {
        toast.info("No candidate roots derived — the library has no reachable image paths.");
      }
    } catch (e) {
      toast.error("Derive failed: " + e);
    } finally {
      setIsDerivingRoots(false);
    }
  };

  const addDerivedRoot = async (path: string) => {
    try {
      setScanRoots(await imageApi.addScanRoot(path));
    } catch (e) {
      toast.error("Failed to add scan root: " + e);
    }
  };

  const addAllDerivedRoots = async () => {
    if (!derivedRoots) return;
    try {
      const merged = [...new Set([...scanRoots, ...derivedRoots.map((d) => d.path)])];
      setScanRoots(await imageApi.setScanRoots(merged));
      setDerivedRoots(null);
    } catch (e) {
      toast.error("Failed to add scan roots: " + e);
    }
  };

  // Format date
  const formatDate = (dateStr: string): string => {
    try {
      return new Date(dateStr).toLocaleString();
    } catch {
      return dateStr;
    }
  };

  return (
    <div className="flex gap-6 h-[calc(100vh-8rem)]">
      {/* Sidebar */}
      <div className="w-56 flex-shrink-0">
        <div className="flex items-center gap-3 mb-6">
          <Settings className="w-6 h-6 text-slate-400" />
          <div>
            <p className="text-[11px] uppercase tracking-[0.2em] text-slate-400">
              Observatory
            </p>
            <h1 className="font-serif text-2xl font-light tracking-wide text-slate-100">
              Settings
            </h1>
          </div>
        </div>
        <nav className="space-y-1">
          {SETTINGS_SECTIONS.filter((s) => {
            if (!developerMode && s.id === "plate-solving") return false;
            return true;
          }).map((section) => (
            <button
              key={section.id}
              onClick={() => setActiveSection(section.id)}
              className={`w-full flex items-center gap-3 px-3 py-2 rounded-md text-sm font-medium transition-colors ${
                activeSection === section.id
                  ? "bg-indigo-500/15 text-slate-100"
                  : "text-slate-400 hover:bg-slate-700/40 hover:text-slate-200"
              }`}
            >
              {section.icon}
              {section.label}
            </button>
          ))}
        </nav>
      </div>

      {/* Main Content */}
      <div className="flex-1 overflow-y-auto pr-2 space-y-6">
        {/* Locations Section */}
        {activeSection === "account" && (
          <>
          <Card>
            <CardHeader>
              <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                <Info className="w-5 h-5" />
                Account
              </CardTitle>
              <CardDescription>
                Your identity on this Astra server.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              {sessionUser ? (
                <div className="grid grid-cols-2 gap-x-4 gap-y-2 text-sm max-w-md">
                  <span className="text-muted-foreground">Username</span>
                  <span>{sessionUser.username ? `@${sessionUser.username}` : "—"}</span>
                  <span className="text-muted-foreground">Display name</span>
                  <span>{sessionUser.displayName || "—"}</span>
                  <span className="text-muted-foreground">Role</span>
                  <span className="capitalize">{sessionUser.role}</span>
                  <span className="text-muted-foreground">User ID</span>
                  <span className="font-mono text-xs self-center">
                    {sessionUser.userId}
                  </span>
                </div>
              ) : (
                <p className="text-sm text-muted-foreground">Loading session…</p>
              )}
              <div className="pt-2 border-t">
                <Button variant="outline" onClick={() => void signOut()}>
                  Sign out
                </Button>
                <p className="text-xs text-muted-foreground mt-2">
                  Ends this browser session and signs you out of the identity
                  provider.
                </p>
              </div>
            </CardContent>
          </Card>
          <SubdomainCard user={sessionUser} onChange={setSessionUser} />
          <AccessTokensCard />
          </>
        )}

        {activeSection === "locations" && (
          <>
            <Card>
              <CardHeader>
                <div className="flex items-center justify-between">
                  <div>
                    <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                      <MapPin className="w-5 h-5" />
                      Observer Locations
                    </CardTitle>
                    <CardDescription>
                      Manage your observing locations with custom horizons
                    </CardDescription>
                  </div>
                  <Button onClick={openAddLocationDialog}>
                    <Plus className="w-4 h-4 mr-2" />
                    Add Location
                  </Button>
                </div>
              </CardHeader>
              <CardContent>
                {locations.length === 0 ? (
                  <div className="text-center py-8 text-muted-foreground">
                    <MapPin className="w-12 h-12 mx-auto mb-4 opacity-50" />
                    <p>
                      No locations configured. Add your first observing location
                      to get started.
                    </p>
                  </div>
                ) : (
                  <div className="grid gap-4 md:grid-cols-2 lg:grid-cols-3">
                    {locations.map((loc) => {
                      const horizonStats = getHorizonStats(loc.horizon);
                      const isActive = loc.id === activeLocation?.id;
                      return (
                        <div
                          key={loc.id}
                          className={`p-4 border rounded-xl ${isActive ? "border-indigo-500/50 bg-indigo-500/5" : "border-border"}`}
                        >
                          <div className="flex items-start justify-between mb-3">
                            <div>
                              <h3 className="font-medium flex items-center gap-2">
                                {loc.name}
                                {isActive && (
                                  <Badge variant="default" className="text-xs">
                                    Active
                                  </Badge>
                                )}
                              </h3>
                              <p className="text-xs text-muted-foreground font-mono">
                                {loc.latitude.toFixed(4)}°,{" "}
                                {loc.longitude.toFixed(4)}°
                              </p>
                            </div>
                            <div className="flex gap-1">
                              <Button
                                variant="ghost"
                                size="sm"
                                className="h-8 w-8 p-0"
                                onClick={() => openEditLocationDialog(loc)}
                              >
                                <Edit2 className="w-4 h-4" />
                              </Button>
                              {!isActive && (
                                <Button
                                  variant="ghost"
                                  size="sm"
                                  className="h-8 w-8 p-0"
                                  onClick={() => handleDeleteLocation(loc.id)}
                                >
                                  <Trash2 className="w-4 h-4 text-destructive" />
                                </Button>
                              )}
                            </div>
                          </div>

                          {/* Horizon info */}
                          <div className="mb-2">
                            {horizonStats ? (
                              <div className="text-xs text-muted-foreground flex items-center gap-2">
                                <Mountain className="w-3 h-3" />
                                <span>
                                  {horizonStats.count} points, avg{" "}
                                  {horizonStats.avgAlt.toFixed(1)}°
                                </span>
                              </div>
                            ) : (
                              <div className="text-xs text-muted-foreground flex items-center gap-2">
                                <Mountain className="w-3 h-3 opacity-50" />
                                <span>No horizon profile</span>
                              </div>
                            )}
                          </div>

                          {/* Equipment info */}
                          <div className="mb-3">
                            {loc.equipmentIds && loc.equipmentIds.length > 0 ? (
                              <div className="text-xs text-muted-foreground flex items-center gap-2">
                                <Telescope className="w-3 h-3" />
                                <span>
                                  {loc.equipmentIds.length} equipment set
                                  {loc.equipmentIds.length > 1 ? "s" : ""}
                                </span>
                              </div>
                            ) : (
                              <div className="text-xs text-muted-foreground flex items-center gap-2">
                                <Telescope className="w-3 h-3 opacity-50" />
                                <span>No equipment</span>
                              </div>
                            )}
                          </div>

                          {/* Set active button */}
                          {!isActive && (
                            <Button
                              variant="outline"
                              size="sm"
                              className="w-full"
                              onClick={() => setActiveLocationId(loc.id)}
                            >
                              <Check className="w-4 h-4 mr-2" />
                              Set Active
                            </Button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </CardContent>
            </Card>
          </>
        )}

        {/* Equipment Section */}
        {activeSection === "equipment" && (
          <>
            <Card>
              <CardHeader>
                <div className="flex items-center justify-between">
                  <div>
                    <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                      <Telescope className="w-5 h-5" />
                      Equipment Sets
                    </CardTitle>
                    <CardDescription>
                      Define your imaging equipment configurations
                    </CardDescription>
                  </div>
                  <Button onClick={openAddEquipmentDialog}>
                    <Plus className="w-4 h-4 mr-2" />
                    Add Equipment
                  </Button>
                </div>
              </CardHeader>
              <CardContent>
                {equipmentSets.length === 0 ? (
                  <div className="text-center py-8 text-muted-foreground">
                    <Telescope className="w-12 h-12 mx-auto mb-4 opacity-50" />
                    <p>
                      No equipment configured. Add your first equipment set to
                      get started.
                    </p>
                  </div>
                ) : (
                  <div className="grid gap-4 md:grid-cols-2 lg:grid-cols-3">
                    {equipmentSets.map((eq) => {
                      const usedByCount = locations.filter((loc) =>
                        loc.equipmentIds?.includes(eq.id),
                      ).length;
                      return (
                        <div
                          key={eq.id}
                          className="p-4 border rounded-xl border-border"
                        >
                          <div className="flex items-start justify-between mb-3">
                            <div>
                              <h3 className="font-medium">{eq.name}</h3>
                              <p className="text-xs text-muted-foreground">
                                {getEquipmentSummary(eq)}
                              </p>
                            </div>
                            <div className="flex gap-1">
                              <Button
                                variant="ghost"
                                size="sm"
                                className="h-8 w-8 p-0"
                                onClick={() => openEditEquipmentDialog(eq)}
                              >
                                <Edit2 className="w-4 h-4" />
                              </Button>
                              <Button
                                variant="ghost"
                                size="sm"
                                className="h-8 w-8 p-0"
                                onClick={() => handleDeleteEquipment(eq.id)}
                              >
                                <Trash2 className="w-4 h-4 text-destructive" />
                              </Button>
                            </div>
                          </div>

                          {/* Equipment details */}
                          <div className="space-y-1 text-xs text-muted-foreground">
                            {eq.telescope && (
                              <div className="flex items-center gap-2">
                                <Telescope className="w-3 h-3" />
                                <span>{eq.telescope.name}</span>
                                {eq.telescope.aperture && (
                                  <span className="opacity-60">
                                    ({eq.telescope.aperture}mm)
                                  </span>
                                )}
                              </div>
                            )}
                            {eq.camera && (
                              <div className="flex items-center gap-2">
                                <CameraIcon className="w-3 h-3" />
                                <span>{eq.camera.name}</span>
                              </div>
                            )}
                            {eq.mount && (
                              <div className="flex items-center gap-2">
                                <Crosshair className="w-3 h-3" />
                                <span>{eq.mount.name}</span>
                              </div>
                            )}
                            {eq.filters && eq.filters.length > 0 && (
                              <div className="flex items-center gap-2">
                                <Circle className="w-3 h-3" />
                                <span>
                                  {eq.filters.map((f) => f.name).join(", ")}
                                </span>
                              </div>
                            )}
                            {eq.guideScope && (
                              <div className="flex items-center gap-2 opacity-60">
                                <Telescope className="w-3 h-3" />
                                <span>Guide: {eq.guideScope.name}</span>
                              </div>
                            )}
                          </div>

                          {/* Usage info */}
                          <div className="mt-3 pt-2 border-t text-xs text-muted-foreground">
                            {usedByCount > 0 ? (
                              <span>
                                Used by {usedByCount} location
                                {usedByCount > 1 ? "s" : ""}
                              </span>
                            ) : (
                              <span className="opacity-50">
                                Not assigned to any location
                              </span>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </CardContent>
            </Card>
          </>
        )}

        {/* About Section */}
        {activeSection === "about" && (
          <div className="grid gap-6 md:grid-cols-2">
            {/* App Info */}
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <Info className="w-5 h-5" />
                  Application Info
                </CardTitle>
              </CardHeader>
              <CardContent className="space-y-4">
                {appInfo ? (
                  <>
                    <div>
                      <Label className="text-muted-foreground">Name</Label>
                      <p className="font-medium">{appInfo.name}</p>
                    </div>
                    <div>
                      <Label className="text-muted-foreground">Version</Label>
                      <p>
                        <Badge variant="secondary">{appInfo.version}</Badge>
                      </p>
                    </div>
                    <div>
                      <Label className="text-muted-foreground">
                        Description
                      </Label>
                      <p>{appInfo.description}</p>
                    </div>
                  </>
                ) : (
                  <p className="text-muted-foreground">Loading...</p>
                )}
              </CardContent>
            </Card>

            {/* Moon Phase */}
            <MoonPhase
              latitude={activeLocation?.latitude}
              longitude={activeLocation?.longitude}
            />
          </div>
        )}

        {/* Developer Section */}
        {activeSection === "developer" && (
          <Card>
            <CardHeader>
              <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                <Code className="w-5 h-5" />
                Developer Mode
              </CardTitle>
              <CardDescription>
                Enable advanced features that are under active development. These may be unstable or require local dependencies.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="flex items-center justify-between">
                <div>
                  <Label className="text-base font-medium">Developer Mode</Label>
                  <p className="text-sm text-muted-foreground">
                    Show experimental features: image processing and plate solving settings
                  </p>
                </div>
                <Button
                  variant={developerMode ? "default" : "outline"}
                  size="sm"
                  onClick={() => setDeveloperMode(!developerMode)}
                  className="gap-2"
                >
                  {developerMode ? (
                    <ToggleRight className="w-4 h-4" />
                  ) : (
                    <ToggleLeft className="w-4 h-4" />
                  )}
                  {developerMode ? "Enabled" : "Disabled"}
                </Button>
              </div>
              {developerMode && (
                <div className="rounded-md bg-muted/50 p-3 text-sm text-muted-foreground">
                  <p className="font-medium mb-1">Unlocked features:</p>
                  <ul className="list-disc list-inside space-y-1">
                    <li>Plate Solving settings and image plate solving</li>
                    <li>Image Processing (FITS stretch and enhancements)</li>
                  </ul>
                </div>
              )}
            </CardContent>
          </Card>
        )}

        {/* Plate Solving Section */}
        {activeSection === "plate-solving" && (
          <Card>
            <CardHeader>
              <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                <Compass className="w-5 h-5" />
                Plate Solving
              </CardTitle>
              <CardDescription>
                Configure plate solving settings for image coordinate detection
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="space-y-2">
                <Label>Solver</Label>
                <Select
                  value={plateSolveSolver}
                  onValueChange={savePlateSolveSolver}
                >
                  <SelectTrigger>
                    <SelectValue placeholder="Select solver" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="tetra3">
                      Tetra3 (built-in)
                    </SelectItem>
                    <SelectItem value="nova">
                      Nova (astrometry.net API)
                    </SelectItem>
                    <SelectItem value="local">Local (solve-field)</SelectItem>
                    <SelectItem value="astap">ASTAP</SelectItem>
                  </SelectContent>
                </Select>
                <p className="text-xs text-muted-foreground">
                  {plateSolveSolver === "tetra3" &&
                    "Built-in blind solver. Requires a star pattern database (download below)."}
                  {plateSolveSolver === "nova" &&
                    "Uses the free nova.astrometry.net web API. Requires API key."}
                  {plateSolveSolver === "local" &&
                    "Requires local astrometry.net installation with index files."}
                  {plateSolveSolver === "astap" &&
                    "Requires ASTAP solver installed with star database."}
                </p>
              </div>

              {/* Fallback chain, binary paths, and per-solver testing */}
              <Card className="border-dashed">
                <CardHeader className="pb-3">
                  <CardTitle className="text-sm flex items-center gap-2">
                    <Wrench className="w-4 h-4" />
                    Solver Fallback Chain
                  </CardTitle>
                  <CardDescription>
                    Solvers are tried top to bottom until one succeeds. Leave
                    empty to always use only the solver selected above.
                  </CardDescription>
                </CardHeader>
                <CardContent className="space-y-4">
                  {solverChain.length > 0 && (
                    <ul className="rounded-md border divide-y">
                      {solverChain.map((solver, index) => (
                        <li
                          key={solver}
                          className="flex items-center justify-between gap-2 p-2"
                        >
                          <span className="text-sm">
                            <span className="text-muted-foreground tabular-nums mr-2">
                              {index + 1}.
                            </span>
                            {SOLVER_LABELS[solver]}
                          </span>
                          <span className="flex gap-1">
                            <Button
                              variant="ghost"
                              size="sm"
                              disabled={index === 0}
                              onClick={() => moveChainEntry(index, -1)}
                            >
                              <ChevronUp className="w-4 h-4" />
                            </Button>
                            <Button
                              variant="ghost"
                              size="sm"
                              disabled={index === solverChain.length - 1}
                              onClick={() => moveChainEntry(index, 1)}
                            >
                              <ChevronDown className="w-4 h-4" />
                            </Button>
                            <Button
                              variant="ghost"
                              size="sm"
                              onClick={() =>
                                updateSolverChain(
                                  solverChain.filter((_, i) => i !== index),
                                )
                              }
                            >
                              <X className="w-4 h-4" />
                            </Button>
                          </span>
                        </li>
                      ))}
                    </ul>
                  )}
                  {SOLVER_IDS.some((s) => !solverChain.includes(s)) && (
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-xs text-muted-foreground">Add:</span>
                      {SOLVER_IDS.filter((s) => !solverChain.includes(s)).map(
                        (s) => (
                          <Button
                            key={s}
                            variant="outline"
                            size="sm"
                            onClick={() => updateSolverChain([...solverChain, s])}
                          >
                            <Plus className="w-4 h-4 mr-1" />
                            {SOLVER_LABELS[s]}
                          </Button>
                        ),
                      )}
                    </div>
                  )}

                  <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1">
                      <Label htmlFor="astap-path" className="text-xs">
                        ASTAP binary path
                      </Label>
                      <div className="flex gap-2">
                        <Input
                          id="astap-path"
                          value={astapPath}
                          onChange={(e) => setAstapPath(e.target.value)}
                          placeholder="astap (found via PATH)"
                        />
                        <Button
                          variant="outline"
                          size="sm"
                          onClick={saveAstapPathField}
                        >
                          Save
                        </Button>
                      </div>
                    </div>
                    <div className="space-y-1">
                      <Label htmlFor="solve-field-path" className="text-xs">
                        solve-field binary path
                      </Label>
                      <div className="flex gap-2">
                        <Input
                          id="solve-field-path"
                          value={solveFieldPath}
                          onChange={(e) => setSolveFieldPath(e.target.value)}
                          placeholder="solve-field (found via PATH)"
                        />
                        <Button
                          variant="outline"
                          size="sm"
                          onClick={saveSolveFieldPathField}
                        >
                          Save
                        </Button>
                      </div>
                    </div>
                  </div>

                  <div className="space-y-2">
                    <Label className="text-xs">
                      Test a solver against your most recent image (nothing is
                      saved)
                    </Label>
                    <div className="flex flex-wrap gap-2">
                      {SOLVER_IDS.map((s) => (
                        <Button
                          key={s}
                          variant="outline"
                          size="sm"
                          disabled={testingSolver !== null}
                          onClick={() => testSolverConfig(s)}
                        >
                          {testingSolver === s ? (
                            <Loader2 className="w-4 h-4 mr-1 animate-spin" />
                          ) : (
                            <Play className="w-4 h-4 mr-1" />
                          )}
                          {SOLVER_LABELS[s]}
                        </Button>
                      ))}
                    </div>
                    {Object.entries(solverTestResults)
                      .filter(([, v]) => v)
                      .map(([s, v]) => (
                        <p
                          key={s}
                          className={`text-xs font-mono ${
                            v.startsWith("Solved")
                              ? "text-green-500"
                              : "text-destructive"
                          }`}
                        >
                          {SOLVER_LABELS[s as SolverId]}: {v}
                        </p>
                      ))}
                  </div>
                </CardContent>
              </Card>

              {plateSolveSolver === "tetra3" && (
                <Card className="border-dashed">
                  <CardHeader className="pb-3">
                    <CardTitle className="text-sm flex items-center gap-2">
                      <HardDrive className="w-4 h-4" />
                      Star Pattern Database
                    </CardTitle>
                    <CardDescription>
                      Tetra3 needs a star pattern database for your telescope's field of view.
                    </CardDescription>
                  </CardHeader>
                  <CardContent className="space-y-4">
                    {tetra3DbPath ? (
                      <div className="space-y-2">
                        <Label className="text-muted-foreground text-xs">Current database</Label>
                        <div className="flex items-center gap-2">
                          <code className="text-xs bg-muted px-2 py-1 rounded flex-1 truncate">
                            {tetra3DbPath}
                          </code>
                          <Button variant="outline" size="sm" onClick={browseTetra3Db}>
                            Change
                          </Button>
                        </div>
                      </div>
                    ) : (
                      <div className="text-sm text-muted-foreground">
                        No database configured. Download one below or browse for an existing file.
                      </div>
                    )}

                    {tetra3DbPath?.toLowerCase().endsWith(".rkyv") && (
                      <div className="text-xs rounded-md border border-amber-500/40 bg-amber-500/10 p-3">
                        Your saved database file ends in <code>.rkyv</code>. Tetra3 0.7 changed
                        the file format to postcard (<code>.bin</code>). Old <code>.rkyv</code>
                        databases will fail to load — re-download or regenerate as a
                        <code> .bin</code> file.
                      </div>
                    )}

                    <div className="space-y-2">
                      <Label className="text-xs text-muted-foreground">Download a database</Label>
                      <div className="grid gap-2">
                        {[
                          { file: "tetra3_unified_05_5deg.bin", label: "Unified (0.5°–5°)", desc: "2.6 GB — single multiscale DB covering all common astrophotography FOVs (replaces all per-FOV files)" },
                        ].map(({ file, label, desc }) => (
                          <div key={file} className="flex items-center justify-between p-3 border rounded-md">
                            <div>
                              <p className="text-sm font-medium">{label}</p>
                              <p className="text-xs text-muted-foreground">{desc}</p>
                            </div>
                            {downloadedDbs[file] ? (
                              <Badge variant="secondary" className="gap-1">
                                <Check className="w-3 h-3" />
                                Downloaded
                              </Badge>
                            ) : (
                              <Button
                                variant="outline"
                                size="sm"
                                disabled={isDownloadingDb}
                                onClick={() => downloadTetra3Db(file, label)}
                              >
                                <Download className="w-4 h-4 mr-1" />
                                Download
                              </Button>
                            )}
                          </div>
                        ))}
                      </div>
                      {downloadProgress && (
                        <div className="space-y-1">
                          <div className="flex justify-between text-xs text-muted-foreground">
                            <span>Downloading {downloadProgress.label}…</span>
                            <span>
                              {formatSize(downloadProgress.downloaded)}
                              {downloadProgress.total > 0 && (
                                <>
                                  {" / "}
                                  {formatSize(downloadProgress.total)}
                                  {" ("}
                                  {Math.round(
                                    (downloadProgress.downloaded / downloadProgress.total) * 100,
                                  )}
                                  %)
                                </>
                              )}
                            </span>
                          </div>
                          <div className="h-2 w-full overflow-hidden rounded-full bg-muted">
                            <div
                              className="h-full bg-primary transition-[width] duration-150"
                              style={{
                                width:
                                  downloadProgress.total > 0
                                    ? `${Math.min(
                                        100,
                                        (downloadProgress.downloaded / downloadProgress.total) *
                                          100,
                                      )}%`
                                    : "100%",
                              }}
                            />
                          </div>
                        </div>
                      )}
                    </div>

                    <Button variant="outline" size="sm" onClick={browseTetra3Db}>
                      <FolderSearch className="w-4 h-4 mr-2" />
                      Browse for existing database file
                    </Button>
                  </CardContent>
                </Card>
              )}

              {plateSolveSolver === "nova" && (
                <>
                  <div className="space-y-2">
                    <Label htmlFor="api-key">Astrometry.net API Key</Label>
                    <div className="flex gap-2">
                      <div className="relative flex-1">
                        <Input
                          id="api-key"
                          type={showApiKey ? "text" : "password"}
                          value={astrometryApiKey}
                          onChange={(e) => setAstrometryApiKey(e.target.value)}
                          placeholder="Enter your API key"
                          className="pr-10"
                        />
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="absolute right-0 top-0 h-full px-3 hover:bg-transparent"
                          onClick={() => setShowApiKey(!showApiKey)}
                        >
                          {showApiKey ? (
                            <EyeOff className="h-4 w-4 text-muted-foreground" />
                          ) : (
                            <Eye className="h-4 w-4 text-muted-foreground" />
                          )}
                        </Button>
                      </div>
                      <Button variant="outline" onClick={saveAstrometryApiKey}>
                        Save
                      </Button>
                    </div>
                    <p className="text-xs text-muted-foreground">
                      Get your free API key from{" "}
                      <a
                        href="https://nova.astrometry.net/api_help"
                        target="_blank"
                        rel="noopener noreferrer"
                        className="text-primary hover:underline"
                      >
                        nova.astrometry.net
                      </a>
                    </p>
                  </div>

                  <div className="space-y-2">
                    <Label htmlFor="local-api-url">
                      Local API URL (Optional)
                    </Label>
                    <div className="flex gap-2">
                      <Input
                        id="local-api-url"
                        type="url"
                        value={localAstrometryUrl}
                        onChange={(e) => setLocalAstrometryUrl(e.target.value)}
                        placeholder="http://localhost:8080"
                      />
                      <Button
                        variant="outline"
                        onClick={saveLocalAstrometryUrl}
                      >
                        Save
                      </Button>
                    </div>
                    <p className="text-xs text-muted-foreground">
                      Leave empty to use the public nova.astrometry.net server.
                      Set this if you have a local astrometry.net instance
                      running (e.g., http://localhost:8080 or
                      http://192.168.1.100:8080).
                    </p>
                  </div>
                </>
              )}
            </CardContent>
          </Card>
        )}

        {/* Sharing Section */}
        {activeSection === "sharing" && (
          <div className="space-y-6">
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <Upload className="w-5 h-5" />
                  Gallery Daemon
                </CardTitle>
                <CardDescription>
                  Publish collections by pushing them to your hosted Astra daemon.
                  Mint a token with <code className="text-xs">astra_daemon --mint-token &lt;user&gt; &lt;name&gt;</code> and paste it here.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="grid grid-cols-2 gap-4">
                  <div className="col-span-2">
                    <Label htmlFor="daemon-url">Daemon URL</Label>
                    <Input
                      id="daemon-url"
                      placeholder="https://astra.gallery"
                      value={daemonUrl}
                      onChange={(e) => setDaemonUrl(e.target.value)}
                      className="mt-1"
                    />
                  </div>
                  <div className="col-span-2">
                    <Label htmlFor="daemon-token">Access Token</Label>
                    <Input
                      id="daemon-token"
                      type="password"
                      placeholder={daemonConfig?.hasToken ? "••••••••  (saved)" : "astra_..."}
                      value={daemonToken}
                      onChange={(e) => setDaemonToken(e.target.value)}
                      className="mt-1"
                    />
                  </div>
                </div>
                <div className="flex gap-2">
                  <Button
                    onClick={handleSaveShareConfig}
                    disabled={isSavingShare || !daemonUrl || !daemonToken}
                  >
                    {isSavingShare ? (
                      <>
                        <RefreshCw className="w-4 h-4 mr-2 animate-spin" />
                        Saving...
                      </>
                    ) : (
                      "Save"
                    )}
                  </Button>
                  <Button
                    variant="outline"
                    onClick={handleTestShareUpload}
                    disabled={isTestingShare || !daemonConfig}
                  >
                    {isTestingShare ? (
                      <>
                        <RefreshCw className="w-4 h-4 mr-2 animate-spin" />
                        Testing...
                      </>
                    ) : (
                      "Test Connection"
                    )}
                  </Button>
                  {daemonConfig && (
                    <Button
                      variant="outline"
                      className="text-destructive"
                      onClick={handleClearShareConfig}
                    >
                      <Trash2 className="w-4 h-4 mr-2" />
                      Clear
                    </Button>
                  )}
                </div>
                {daemonConfig && (
                  <p className="text-sm text-muted-foreground">
                    Configured: {daemonConfig.baseUrl}
                  </p>
                )}
                <p className="text-xs text-muted-foreground">
                  Sign-in via browser (OIDC device flow) is planned; for now the
                  daemon CLI mints tokens.
                </p>
              </CardContent>
            </Card>
          </div>
        )}

        {/* Database Section */}
        {activeSection === "auto-import" && (
          <div className="space-y-6">
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <FolderSearch className="w-5 h-5" />
                  Auto-Import
                </CardTitle>
                <CardDescription>
                  Automatically watch directories for new stacked FITS files and
                  import them into your library.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-6">
                {/* Enable/Disable Toggle */}
                <div className="flex items-center justify-between">
                  <div>
                    <Label className="text-base font-medium">
                      Enable Auto-Import
                    </Label>
                    <p className="text-sm text-muted-foreground">
                      Periodically scan watch folders for new stacked images
                    </p>
                  </div>
                  <Button
                    variant={autoImportConfig.enabled ? "destructive" : "default"}
                    onClick={handleToggleAutoImport}
                  >
                    {autoImportConfig.enabled ? "Stop" : "Start"}
                  </Button>
                </div>

                {/* Import Sources */}
                <div className="space-y-3">
                  <div className="flex items-center justify-between">
                    <Label className="text-base font-medium">
                      Import Sources
                    </Label>
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={handleAddSource}
                    >
                      <FolderPlus className="w-4 h-4 mr-2" />
                      Add Source
                    </Button>
                  </div>
                  {(autoImportConfig.sources || []).length === 0 ? (
                    <div className="text-sm text-muted-foreground border rounded-lg p-4 text-center">
                      No import sources configured. Add a telescope or camera source to start.
                    </div>
                  ) : (
                    <div className="space-y-3">
                      {(autoImportConfig.sources || []).map((source, idx) => (
                        <div
                          key={idx}
                          className="border rounded-lg p-3 space-y-2"
                        >
                          <div className="flex items-center gap-2">
                            <Input
                              value={source.name}
                              onChange={(e) => handleUpdateSource(idx, { name: e.target.value })}
                              className="font-medium flex-1"
                              placeholder="Source name"
                            />
                            <Button variant="ghost" size="sm" onClick={() => handleRemoveSource(idx)}>
                              <X className="w-4 h-4" />
                            </Button>
                          </div>
                          <div className="text-xs text-muted-foreground font-mono break-all">
                            Watch: {source.watchFolder}
                          </div>
                          <div className="flex items-center gap-2">
                            <Input
                              value={source.libraryPath || ""}
                              onChange={(e) => handleUpdateSource(idx, { libraryPath: e.target.value || undefined })}
                              placeholder="Library path (optional)"
                              className="flex-1 text-sm"
                            />
                            <Button
                              variant="outline"
                              size="sm"
                              onClick={async () => {
                                const selected = await open({ directory: true, multiple: false });
                                if (selected && typeof selected === "string") {
                                  handleUpdateSource(idx, { libraryPath: selected });
                                }
                              }}
                            >
                              Browse
                            </Button>
                          </div>
                          <div className="flex gap-4">
                            <label className="flex items-center gap-1.5 text-xs text-muted-foreground cursor-pointer">
                              <input
                                type="checkbox"
                                checked={source.copySubframes || false}
                                onChange={(e) => handleUpdateSource(idx, { copySubframes: e.target.checked })}
                                className="accent-indigo-500"
                              />
                              Copy subframes
                            </label>
                            <label className="flex items-center gap-1.5 text-xs text-muted-foreground cursor-pointer">
                              <input
                                type="checkbox"
                                checked={source.copyCalibration || false}
                                onChange={(e) => handleUpdateSource(idx, { copyCalibration: e.target.checked })}
                                className="accent-indigo-500"
                              />
                              Copy calibration frames
                            </label>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>

                {/* Stretch Preset */}
                <div className="space-y-2">
                  <Label className="text-base font-medium">Stretch Preset</Label>
                  <p className="text-sm text-muted-foreground">
                    MTF stretch parameters for preview generation
                  </p>
                  <Select
                    value={`${autoImportConfig.stretchBgPercent ?? 0.15}:${autoImportConfig.stretchSigma ?? 3.0}`}
                    onValueChange={(val) => {
                      const [bg, sig] = val.split(":").map(Number);
                      const newConfig = { ...autoImportConfig, stretchBgPercent: bg, stretchSigma: sig };
                      saveAutoImportConfig(newConfig);
                    }}
                  >
                    <SelectTrigger className="w-64">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="0.1:3">10% Bg, 3 sigma — darker</SelectItem>
                      <SelectItem value="0.15:3">15% Bg, 3 sigma — default</SelectItem>
                      <SelectItem value="0.2:3">20% Bg, 3 sigma — brighter</SelectItem>
                      <SelectItem value="0.3:2">30% Bg, 2 sigma — most detail</SelectItem>
                    </SelectContent>
                  </Select>
                </div>

                {/* Plate Solve on Import */}
                <div className="flex items-center justify-between">
                  <div>
                    <Label className="text-base font-medium">Plate Solve on Import</Label>
                    <p className="text-sm text-muted-foreground">
                      Automatically plate solve new images using {plateSolveSolver} solver
                    </p>
                  </div>
                  <Button
                    variant={autoImportConfig.plateSolve ? "default" : "outline"}
                    size="sm"
                    onClick={() => {
                      const newConfig = { ...autoImportConfig, plateSolve: !autoImportConfig.plateSolve };
                      saveAutoImportConfig(newConfig);
                    }}
                  >
                    {autoImportConfig.plateSolve ? "Enabled" : "Disabled"}
                  </Button>
                </div>

                {/* Poll Interval */}
                <div className="space-y-2">
                  <Label className="text-base font-medium">Poll Interval</Label>
                  <Select
                    value={String(autoImportConfig.pollIntervalSecs)}
                    onValueChange={(val) => {
                      const newConfig = {
                        ...autoImportConfig,
                        pollIntervalSecs: Number(val),
                      };
                      saveAutoImportConfig(newConfig);
                      if (autoImportConfig.enabled) {
                        autoImportApi.start(newConfig).catch(console.error);
                      }
                    }}
                  >
                    <SelectTrigger className="w-48">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="60">Every 1 minute</SelectItem>
                      <SelectItem value="120">Every 2 minutes</SelectItem>
                      <SelectItem value="300">Every 5 minutes</SelectItem>
                      <SelectItem value="600">Every 10 minutes</SelectItem>
                      <SelectItem value="1800">Every 30 minutes</SelectItem>
                      <SelectItem value="3600">Every hour</SelectItem>
                    </SelectContent>
                  </Select>
                </div>

                {/* Scan Now Button */}
                <div>
                  <Button
                    variant="outline"
                    onClick={handleScanNow}
                    disabled={
                      autoImportStatus?.isScanning ||
                      (autoImportConfig.sources || []).length === 0
                    }
                  >
                    <RefreshCw
                      className={`w-4 h-4 mr-2 ${autoImportStatus?.isScanning ? "animate-spin" : ""}`}
                    />
                    {autoImportStatus?.isScanning
                      ? "Scanning..."
                      : "Scan Now"}
                  </Button>
                </div>
              </CardContent>
            </Card>

            {/* Status Card */}
            {autoImportStatus && (
              <Card>
                <CardHeader>
                  <CardTitle className="text-base">Import Status</CardTitle>
                </CardHeader>
                <CardContent className="space-y-3">
                  <div className="grid grid-cols-2 gap-4 text-sm">
                    <div>
                      <Label className="text-muted-foreground">Status</Label>
                      <p>
                        {autoImportStatus.isScanning ? (
                          <Badge variant="default">Scanning</Badge>
                        ) : autoImportStatus.enabled ? (
                          <Badge variant="secondary">Watching</Badge>
                        ) : (
                          <Badge variant="outline">Stopped</Badge>
                        )}
                      </p>
                    </div>
                    <div>
                      <Label className="text-muted-foreground">
                        Total Imported
                      </Label>
                      <p className="font-medium">
                        {autoImportStatus.totalImported}
                      </p>
                    </div>
                    <div>
                      <Label className="text-muted-foreground">
                        Last Scan
                      </Label>
                      <p>
                        {autoImportStatus.lastScanTime
                          ? new Date(
                              autoImportStatus.lastScanTime,
                            ).toLocaleString()
                          : "Never"}
                      </p>
                    </div>
                    <div>
                      <Label className="text-muted-foreground">
                        Last Import Count
                      </Label>
                      <p className="font-medium">
                        {autoImportStatus.lastImportCount}
                      </p>
                    </div>
                  </div>
                  {autoImportStatus.errors.length > 0 && (
                    <div className="mt-3">
                      <Label className="text-muted-foreground">Errors</Label>
                      <div className="mt-1 space-y-1 max-h-32 overflow-y-auto">
                        {autoImportStatus.errors.map((error, i) => (
                          <p
                            key={i}
                            className="text-sm text-destructive break-all"
                          >
                            {error}
                          </p>
                        ))}
                      </div>
                    </div>
                  )}
                </CardContent>
              </Card>
            )}
          </div>
        )}

        {activeSection === "database" && (
          <div className="space-y-6">
            {/* Database Info */}
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <Database className="w-5 h-5" />
                  Database
                </CardTitle>
                <CardDescription>
                  Local SQLite database information
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div>
                  <Label className="text-muted-foreground">Storage</Label>
                  <p>SQLite (local)</p>
                </div>
                <div>
                  <Label className="text-muted-foreground">Location</Label>
                  <p className="text-sm font-mono break-all">
                    ~/.local/share/com.astra.app/astra.db
                  </p>
                </div>
              </CardContent>
            </Card>

            {/* Backup & Restore */}
            <Card className="md:col-span-2">
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <HardDrive className="w-5 h-5" />
                  Backup & Restore
                </CardTitle>
                <CardDescription>
                  Create and restore database backups
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="flex gap-2 flex-wrap">
                  <Button
                    onClick={handleCreateBackup}
                    disabled={isCreatingBackup}
                  >
                    <Download className="w-4 h-4 mr-2" />
                    {isCreatingBackup ? "Creating..." : "Create Backup"}
                  </Button>
                  <Button
                    variant="outline"
                    onClick={handleImportBackup}
                    disabled={isImporting}
                  >
                    <FileUp className="w-4 h-4 mr-2" />
                    {isImporting ? "Importing..." : "Import from File"}
                  </Button>
                  <Button
                    variant="outline"
                    onClick={loadBackups}
                    disabled={isLoadingBackups}
                  >
                    <RefreshCw
                      className={`w-4 h-4 mr-2 ${isLoadingBackups ? "animate-spin" : ""}`}
                    />
                    Refresh
                  </Button>
                </div>

                <div className="border rounded-lg">
                  <div className="p-3 border-b bg-muted/50">
                    <h4 className="font-medium">Available Backups</h4>
                  </div>
                  <div className="divide-y max-h-64 overflow-y-auto">
                    {backups.length === 0 ? (
                      <div className="p-4 text-center text-muted-foreground">
                        {isLoadingBackups
                          ? "Loading backups..."
                          : "No backups available"}
                      </div>
                    ) : (
                      backups.map((backup) => (
                        <div
                          key={backup.path}
                          className="p-3 flex items-center justify-between hover:bg-muted/30"
                        >
                          <div>
                            <p className="font-mono text-sm">
                              {backup.filename}
                            </p>
                            <div className="flex gap-3 text-xs text-muted-foreground">
                              <span>{formatSize(backup.size_bytes)}</span>
                              <span>{formatDate(backup.created_at)}</span>
                            </div>
                          </div>
                          <div className="flex gap-2">
                            <Button
                              variant="outline"
                              size="sm"
                              onClick={() => {
                                setSelectedBackup(backup);
                                setRestoreDialogOpen(true);
                              }}
                            >
                              <Upload className="w-4 h-4" />
                            </Button>
                            <Button
                              variant="ghost"
                              size="sm"
                              onClick={() => handleDeleteBackup(backup)}
                            >
                              <Trash2 className="w-4 h-4 text-destructive" />
                            </Button>
                          </div>
                        </div>
                      ))
                    )}
                  </div>
                </div>
              </CardContent>
            </Card>

            {/* Unimported Files Scanner */}
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <FolderSearch className="w-5 h-5" />
                  Find Unimported Images
                </CardTitle>
                <CardDescription>
                  Scan known image directories for files not yet in your library.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                {imageStats && (
                  <div className="grid grid-cols-2 gap-3">
                    <div className="rounded-md border bg-muted/30 p-3">
                      <p className="text-xs text-muted-foreground">Total images</p>
                      <p className="text-2xl font-semibold tabular-nums">
                        {imageStats.totalImages.toLocaleString()}
                      </p>
                    </div>
                    <div className="rounded-md border bg-muted/30 p-3">
                      <p className="text-xs text-muted-foreground">Stacked images</p>
                      <p className="text-2xl font-semibold tabular-nums">
                        {imageStats.stackedImages.toLocaleString()}
                      </p>
                    </div>
                  </div>
                )}

                {/* Curated scan roots — the explicit scope the scan walks */}
                <div className="space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <p className="text-sm font-medium">Scan roots</p>
                    <div className="flex gap-2">
                      <Button size="sm" variant="outline" onClick={addScanRootFromPicker}>
                        <FolderPlus className="w-4 h-4 mr-2" />
                        Add folder…
                      </Button>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={deriveRoots}
                        disabled={isDerivingRoots}
                      >
                        <Wrench className="w-4 h-4 mr-2" />
                        {isDerivingRoots ? "Deriving…" : "Auto-derive from library"}
                      </Button>
                    </div>
                  </div>
                  {scanRoots.length === 0 ? (
                    <p className="text-xs text-muted-foreground">
                      No scan roots configured — the scan will find nothing. Add the
                      folders where new captures land, or auto-derive candidates from
                      your current library and curate the list.
                    </p>
                  ) : (
                    <ul className="rounded-md border divide-y max-h-48 overflow-y-auto">
                      {scanRoots.map((root) => (
                        <li
                          key={root}
                          className="flex items-center justify-between gap-2 p-2"
                        >
                          <span className="truncate font-mono text-xs" title={root}>
                            {root}
                          </span>
                          <Button
                            variant="ghost"
                            size="sm"
                            onClick={() => handleRemoveScanRoot(root)}
                          >
                            <Trash2 className="w-4 h-4 text-destructive" />
                          </Button>
                        </li>
                      ))}
                    </ul>
                  )}
                  {derivedRoots && derivedRoots.length > 0 && (
                    <div className="rounded-md border bg-muted/30 p-2 space-y-2">
                      <div className="flex items-center justify-between">
                        <p className="text-xs font-medium">
                          Derived candidates ({derivedRoots.length})
                        </p>
                        <div className="flex gap-2">
                          <Button size="sm" variant="outline" onClick={addAllDerivedRoots}>
                            <Plus className="w-4 h-4 mr-1" />
                            Add all
                          </Button>
                          <Button
                            size="sm"
                            variant="ghost"
                            onClick={() => setDerivedRoots(null)}
                          >
                            <X className="w-4 h-4" />
                          </Button>
                        </div>
                      </div>
                      <ul className="max-h-48 overflow-y-auto divide-y">
                        {derivedRoots.map((c) => (
                          <li
                            key={c.path}
                            className="flex items-center justify-between gap-2 py-1.5"
                          >
                            <span
                              className="truncate font-mono text-[11px]"
                              title={c.path}
                            >
                              {c.path}
                            </span>
                            <div className="flex shrink-0 items-center gap-2">
                              <span className="text-[11px] text-muted-foreground tabular-nums">
                                {c.contributingImages}{" "}
                                {c.contributingImages === 1 ? "image" : "images"}
                              </span>
                              {scanRoots.includes(c.path) ? (
                                <Check className="w-4 h-4 text-muted-foreground" />
                              ) : (
                                <Button
                                  size="sm"
                                  variant="ghost"
                                  onClick={() => addDerivedRoot(c.path)}
                                >
                                  <Plus className="w-4 h-4" />
                                </Button>
                              )}
                            </div>
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>

                <div className="flex flex-wrap gap-2">
                  <Button
                    onClick={() => runUnimportedScan(false)}
                    disabled={isScanningLibrary || scanRoots.length === 0}
                  >
                    <Search className="w-4 h-4 mr-2" />
                    {isScanningLibrary ? "Scanning..." : "Scan for Unimported Files"}
                  </Button>
                  <Button
                    variant="outline"
                    onClick={() => runUnimportedScan(true)}
                    disabled={isScanningLibrary || scanRoots.length === 0}
                  >
                    <Search className="w-4 h-4 mr-2" />
                    Rescan Stacks Only
                  </Button>
                </div>

                {isScanningLibrary && scanProgress && (
                  <div className="space-y-2 rounded-md border bg-muted/30 p-3">
                    <div className="flex justify-between text-xs text-muted-foreground">
                      <span>
                        Directory {Math.min(scanProgress.dirIndex + 1, scanProgress.dirTotal)}{" "}
                        of {scanProgress.dirTotal}
                      </span>
                      <span>
                        {scanProgress.filesScanned.toLocaleString()} files scanned ·{" "}
                        {scanProgress.unimportedFound.toLocaleString()} unimported
                      </span>
                    </div>
                    {scanScope.length > 0 && (
                      <div className="text-xs">
                        <button
                          type="button"
                          className="text-muted-foreground hover:text-foreground underline-offset-2 hover:underline"
                          onClick={() => setShowScanScope((v) => !v)}
                        >
                          {showScanScope ? "Hide" : "Show"} scan scope ({scanScope.length}{" "}
                          {scanScope.length === 1 ? "directory" : "directories"})
                        </button>
                        {showScanScope && (
                          <ul className="mt-1 max-h-48 overflow-y-auto rounded border bg-background/60 p-2 space-y-0.5">
                            {scanScope.map((d) => (
                              <li
                                key={d.path}
                                className="flex justify-between gap-2 font-mono text-[11px]"
                                title={d.path}
                              >
                                <span className="truncate">{d.path}</span>
                                {d.contributingImages > 0 && (
                                  <span className="shrink-0 text-muted-foreground tabular-nums">
                                    {d.contributingImages}{" "}
                                    {d.contributingImages === 1 ? "image" : "images"}
                                  </span>
                                )}
                              </li>
                            ))}
                          </ul>
                        )}
                      </div>
                    )}
                    {scanProgress.currentDir && (
                      <p
                        className="font-mono text-xs text-muted-foreground truncate"
                        title={scanProgress.currentDir}
                      >
                        {scanProgress.currentDir}
                      </p>
                    )}
                    {scanProgress.dirTotal > 0 && (
                      <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                        <div
                          className="h-full bg-primary transition-[width] duration-150"
                          style={{
                            width: `${Math.min(
                              100,
                              (scanProgress.dirIndex / Math.max(1, scanProgress.dirTotal)) * 100,
                            )}%`,
                          }}
                        />
                      </div>
                    )}
                    <div className="flex justify-end">
                      <Button size="sm" variant="outline" onClick={cancelUnimportedScan}>
                        Cancel scan
                      </Button>
                    </div>
                  </div>
                )}

                {libraryScanResult && libraryScanResult.totalFiles > 0 && (
                  <div className="space-y-3">
                    <div className="flex gap-4 text-sm text-muted-foreground">
                      <span>{libraryScanResult.totalFiles} files</span>
                      <span>{formatSize(libraryScanResult.totalBytes)}</span>
                      <span>{libraryScanResult.directoriesScanned} directories scanned</span>
                    </div>
                    <div className="border rounded-lg divide-y max-h-64 overflow-y-auto">
                      {libraryScanResult.groups.map((group) => (
                        <div key={group.path} className="p-3 hover:bg-muted/30">
                          <div className="flex items-center justify-between">
                            <div>
                              <p className="font-mono text-sm truncate max-w-md" title={group.path}>
                                {group.path}
                              </p>
                              <div className="flex gap-3 text-xs text-muted-foreground mt-1">
                                <span>{group.fileCount} files</span>
                                <span>{formatSize(group.totalBytes)}</span>
                                <span>{group.extensions.join(", ")}</span>
                              </div>
                            </div>
                          </div>
                          {group.samples.length > 0 && (
                            <div className="mt-1 text-xs text-muted-foreground">
                              {group.samples.join(", ")}
                              {group.fileCount > 5 && ` ... and ${group.fileCount - 5} more`}
                            </div>
                          )}
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                {libraryScanResult && libraryScanResult.totalFiles === 0 && (
                  <p className="text-sm text-muted-foreground">
                    All images in known directories are already in your library.
                  </p>
                )}
              </CardContent>
            </Card>

            {/* Per-Image Library Verification */}
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <HardDrive className="w-5 h-5" />
                  Verify Library Sources
                </CardTitle>
                <CardDescription>
                  Confirm every image's source file is reachable, unchanged, and
                  has its cached variants.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="flex flex-wrap gap-2">
                  <Button onClick={runLibraryVerification} disabled={isVerifying}>
                    <RefreshCw
                      className={`w-4 h-4 mr-2 ${isVerifying ? "animate-spin" : ""}`}
                    />
                    {isVerifying ? "Verifying..." : "Verify Library Sources"}
                  </Button>
                  {isVerifying && (
                    <Button variant="outline" onClick={cancelLibraryVerification}>
                      Cancel
                    </Button>
                  )}
                </div>

                {sourceHealth && sourceHealth.length > 0 && (
                  <div className="rounded-md border bg-muted/30 p-3 space-y-1">
                    <p className="text-xs font-medium text-muted-foreground">
                      Mount health
                    </p>
                    {sourceHealth.map(([mount, available, count]) => (
                      <div
                        key={mount}
                        className="flex items-center justify-between gap-2 text-xs"
                      >
                        <span className="font-mono truncate" title={mount}>
                          {mount}
                        </span>
                        <span className="shrink-0 tabular-nums text-muted-foreground">
                          {count} {count === 1 ? "image" : "images"} ·{" "}
                          <span
                            className={available ? "text-green-500" : "text-destructive"}
                          >
                            {available ? "online" : "offline"}
                          </span>
                        </span>
                      </div>
                    ))}
                  </div>
                )}

                {isVerifying && verifyProgress && (
                  <div className="space-y-2 rounded-md border bg-muted/30 p-3">
                    <div className="flex justify-between text-xs text-muted-foreground">
                      <span>
                        {verifyProgress.checked.toLocaleString()} of{" "}
                        {verifyProgress.total.toLocaleString()} checked
                      </span>
                      <span>
                        {verifyProgress.unreachable} unreachable ·{" "}
                        {verifyProgress.drifted} drifted ·{" "}
                        {verifyProgress.variantsMissing} variant gaps
                      </span>
                    </div>
                    {verifyProgress.currentFile && (
                      <p
                        className="font-mono text-xs text-muted-foreground truncate"
                        title={verifyProgress.currentFile}
                      >
                        {verifyProgress.currentFile}
                      </p>
                    )}
                    {verifyProgress.total > 0 && (
                      <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                        <div
                          className="h-full bg-primary transition-[width] duration-150"
                          style={{
                            width: `${Math.min(
                              100,
                              (verifyProgress.checked /
                                Math.max(1, verifyProgress.total)) *
                                100,
                            )}%`,
                          }}
                        />
                      </div>
                    )}
                  </div>
                )}

                {verifyReport && (
                  <div className="space-y-3">
                    <div className="flex gap-4 text-sm text-muted-foreground">
                      <span>
                        {verifyReport.okCount.toLocaleString()} of{" "}
                        {verifyReport.total.toLocaleString()} OK
                      </span>
                      {verifyReport.cancelled && <span>(cancelled — partial)</span>}
                    </div>

                    {(
                      [
                        {
                          key: "unreachable",
                          title: "Unreachable sources",
                          items: verifyReport.unreachable,
                          hint: "Source file missing — mount offline or file moved. Re-link tooling can fix moved files; Remove drops the record.",
                        },
                        {
                          key: "drifted",
                          title: "Drifted files",
                          items: verifyReport.drifted,
                          hint: "File on disk no longer matches the size recorded at import — likely overwritten.",
                        },
                        {
                          key: "variantsMissing",
                          title: "Missing variants",
                          items: verifyReport.variantsMissing,
                          hint: "Cached thumbnail/preview absent — regenerate while the source is reachable.",
                        },
                      ] as const
                    ).map(
                      (group) =>
                        group.items.length > 0 && (
                          <div key={group.key} className="border rounded-lg">
                            <div className="p-3 border-b bg-muted/50">
                              <h4 className="font-medium text-sm">
                                {group.title} ({group.items.length})
                              </h4>
                              <p className="text-xs text-muted-foreground mt-0.5">
                                {group.hint}
                              </p>
                            </div>
                            <div className="divide-y max-h-64 overflow-y-auto">
                              {group.items.map((f) => (
                                <div
                                  key={`${group.key}-${f.imageId}`}
                                  className="p-3 flex items-center justify-between gap-3 hover:bg-muted/30"
                                >
                                  <div className="min-w-0">
                                    <p className="font-mono text-sm truncate">
                                      {f.filename}
                                    </p>
                                    {f.path && (
                                      <p
                                        className="font-mono text-[11px] text-muted-foreground truncate"
                                        title={f.path}
                                      >
                                        {f.path}
                                      </p>
                                    )}
                                    <p className="text-xs text-muted-foreground">
                                      {f.detail}
                                    </p>
                                  </div>
                                  <div className="flex shrink-0 gap-2">
                                    {group.key === "variantsMissing" && (
                                      <Button
                                        size="sm"
                                        variant="outline"
                                        disabled={regeneratingIds.has(f.imageId)}
                                        onClick={() => regenerateVariants(f.imageId)}
                                      >
                                        <RefreshCw
                                          className={`w-4 h-4 ${
                                            regeneratingIds.has(f.imageId)
                                              ? "animate-spin"
                                              : ""
                                          }`}
                                        />
                                      </Button>
                                    )}
                                    <Button
                                      size="sm"
                                      variant="ghost"
                                      onClick={() =>
                                        removeFlaggedImage(f.imageId, f.filename)
                                      }
                                    >
                                      <Trash2 className="w-4 h-4 text-destructive" />
                                    </Button>
                                  </div>
                                </div>
                              ))}
                            </div>
                          </div>
                        ),
                    )}
                  </div>
                )}
              </CardContent>
            </Card>

            {/* Path Remapping */}
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <MapPin className="w-5 h-5" />
                  Remap Image Paths
                </CardTitle>
                <CardDescription>
                  After importing a backup from another computer, image file
                  paths may need updating to match this machine's directory
                  structure.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <Button
                  variant="outline"
                  onClick={loadPathPrefixes}
                  disabled={isLoadingPrefixes}
                >
                  <RefreshCw
                    className={`w-4 h-4 mr-2 ${isLoadingPrefixes ? "animate-spin" : ""}`}
                  />
                  Detect Path Prefixes
                </Button>

                {pathPrefixes.length > 0 && (
                  <>
                    <div className="border rounded-lg">
                      <div className="p-3 border-b bg-muted/50">
                        <h4 className="font-medium text-sm">
                          Detected Prefixes
                        </h4>
                      </div>
                      <div className="divide-y max-h-40 overflow-y-auto">
                        {pathPrefixes.map((p) => (
                          <button
                            key={p.prefix}
                            className={`w-full p-2 text-left hover:bg-muted/30 text-sm ${
                              remapOldPrefix === p.prefix ? "bg-primary/10" : ""
                            }`}
                            onClick={() => setRemapOldPrefix(p.prefix)}
                          >
                            <span className="font-mono text-xs">
                              {p.prefix}
                            </span>
                            <span className="text-muted-foreground ml-2">
                              ({p.count} images)
                            </span>
                          </button>
                        ))}
                      </div>
                    </div>

                    <div className="grid gap-3">
                      <div>
                        <Label htmlFor="old-prefix" className="text-sm">
                          Old Path Prefix
                        </Label>
                        <Input
                          id="old-prefix"
                          value={remapOldPrefix}
                          onChange={(e) => setRemapOldPrefix(e.target.value)}
                          placeholder="/home/olduser/images"
                          className="mt-1 font-mono text-sm"
                        />
                      </div>
                      <div>
                        <Label htmlFor="new-prefix" className="text-sm">
                          New Path Prefix
                        </Label>
                        <Input
                          id="new-prefix"
                          value={remapNewPrefix}
                          onChange={(e) => setRemapNewPrefix(e.target.value)}
                          placeholder="/Users/newuser/images"
                          className="mt-1 font-mono text-sm"
                        />
                      </div>
                      <Button
                        onClick={handleRemapPaths}
                        disabled={
                          isRemapping ||
                          !remapOldPrefix.trim() ||
                          !remapNewPrefix.trim()
                        }
                      >
                        {isRemapping ? "Remapping..." : "Remap Paths"}
                      </Button>
                    </div>
                  </>
                )}
              </CardContent>
            </Card>

            {/* Database Maintenance */}
            <Card>
              <CardHeader>
                <CardTitle className="font-serif text-xl font-light tracking-wide text-slate-100 flex items-center gap-2">
                  <Wrench className="w-5 h-5" />
                  Database Maintenance
                </CardTitle>
                <CardDescription>
                  Maintenance tasks for the image database
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div>
                  <Label className="text-muted-foreground">
                    Populate FITS URLs
                  </Label>
                  <p className="text-sm text-muted-foreground mb-2">
                    Scan images for companion FITS files and update database
                    records. This links JPG preview images with their original
                    FITS data.
                  </p>
                  <Button
                    onClick={handlePopulateFitsUrls}
                    disabled={isPopulatingFits}
                    variant="outline"
                  >
                    <RefreshCw
                      className={`w-4 h-4 mr-2 ${isPopulatingFits ? "animate-spin" : ""}`}
                    />
                    {isPopulatingFits ? "Scanning..." : "Populate FITS URLs"}
                  </Button>
                </div>

                {fitsPopulateResult && (
                  <div className="border rounded-lg p-3 bg-muted/30 text-sm space-y-1">
                    <p>
                      <strong>Results:</strong>
                    </p>
                    <p>Images checked: {fitsPopulateResult.totalChecked}</p>
                    <p>Updated with FITS URL: {fitsPopulateResult.updated}</p>
                    <p>Already had FITS URL: {fitsPopulateResult.alreadySet}</p>
                    <p>No FITS file found: {fitsPopulateResult.noFitsFound}</p>
                  </div>
                )}
              </CardContent>
            </Card>
          </div>
        )}
      </div>

      {/* Add/Edit Location Dialog */}
      <Dialog open={locationDialogOpen} onOpenChange={setLocationDialogOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {editingLocationId ? "Edit Location" : "Add Location"}
            </DialogTitle>
            <DialogDescription>
              Configure your observing location with optional horizon profile
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-4 py-4">
            <div>
              <Label htmlFor="loc-name">Location Name</Label>
              <Input
                id="loc-name"
                value={locationForm.name}
                onChange={(e) =>
                  setLocationForm((prev) => ({ ...prev, name: e.target.value }))
                }
                placeholder="e.g., Backyard Observatory"
                className="mt-1"
              />
            </div>

            <div className="grid grid-cols-2 gap-4">
              <div>
                <Label htmlFor="loc-lat">Latitude</Label>
                <Input
                  id="loc-lat"
                  type="number"
                  step="0.0001"
                  min="-90"
                  max="90"
                  value={locationForm.latitude}
                  onChange={(e) =>
                    setLocationForm((prev) => ({
                      ...prev,
                      latitude: e.target.value,
                    }))
                  }
                  placeholder="e.g., 40.7128"
                  className="mt-1 font-mono"
                />
              </div>
              <div>
                <Label htmlFor="loc-lng">Longitude</Label>
                <Input
                  id="loc-lng"
                  type="number"
                  step="0.0001"
                  min="-180"
                  max="180"
                  value={locationForm.longitude}
                  onChange={(e) =>
                    setLocationForm((prev) => ({
                      ...prev,
                      longitude: e.target.value,
                    }))
                  }
                  placeholder="e.g., -74.0060"
                  className="mt-1 font-mono"
                />
              </div>
            </div>

            {/* Tauri geolocation plugin — no web equivalent wired up. */}
            {isTauri() && (
              <Button
                variant="outline"
                onClick={autoDetectLocation}
                className="w-full"
              >
                <MapPin className="w-4 h-4 mr-2" />
                Auto-detect Location
              </Button>
            )}

            <div className="pt-2 border-t">
              <div className="flex items-center justify-between mb-2">
                <Label className="flex items-center gap-2">
                  <Mountain className="w-4 h-4" />
                  Horizon Profile
                </Label>
                <label>
                  <input
                    type="file"
                    accept=".txt,.csv"
                    onChange={handleHorizonFileUpload}
                    className="hidden"
                  />
                  <Button variant="ghost" size="sm" asChild>
                    <span>
                      <FileUp className="w-4 h-4 mr-1" />
                      Upload
                    </span>
                  </Button>
                </label>
              </div>
              <textarea
                value={locationForm.horizonText}
                onChange={(e) =>
                  setLocationForm((prev) => ({
                    ...prev,
                    horizonText: e.target.value,
                  }))
                }
                placeholder="azimuth altitude (one per line)&#10;0 5&#10;45 10&#10;90 3&#10;..."
                className="w-full h-24 p-2 text-sm font-mono bg-background border rounded-md resize-none"
              />
              <p className="text-xs text-muted-foreground mt-1">
                Format: each line contains "azimuth altitude" in degrees (0-360,
                elevation above horizon)
              </p>
            </div>

            {/* Equipment selection */}
            {equipmentSets.length > 0 && (
              <div className="pt-2 border-t">
                <Label className="flex items-center gap-2 mb-2">
                  <Telescope className="w-4 h-4" />
                  Equipment Sets
                </Label>
                <div className="space-y-2 max-h-32 overflow-y-auto">
                  {equipmentSets.map((eq) => (
                    <div
                      key={eq.id}
                      className={`flex items-center gap-2 p-2 border rounded cursor-pointer transition-colors ${
                        locationForm.equipmentIds.includes(eq.id)
                          ? "border-primary bg-primary/10"
                          : "border-border hover:bg-muted/50"
                      }`}
                      onClick={() => toggleEquipmentForLocation(eq.id)}
                    >
                      <div
                        className={`w-4 h-4 border rounded flex items-center justify-center ${
                          locationForm.equipmentIds.includes(eq.id)
                            ? "bg-primary border-primary"
                            : "border-muted-foreground"
                        }`}
                      >
                        {locationForm.equipmentIds.includes(eq.id) && (
                          <Check className="w-3 h-3 text-primary-foreground" />
                        )}
                      </div>
                      <div className="flex-1 min-w-0">
                        <p className="text-sm font-medium truncate">
                          {eq.name}
                        </p>
                        <p className="text-xs text-muted-foreground truncate">
                          {getEquipmentSummary(eq)}
                        </p>
                      </div>
                    </div>
                  ))}
                </div>
                <p className="text-xs text-muted-foreground mt-1">
                  Click to toggle equipment association
                </p>
              </div>
            )}
          </div>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setLocationDialogOpen(false)}
            >
              Cancel
            </Button>
            <Button onClick={handleSaveLocation}>
              {editingLocationId ? "Save Changes" : "Add Location"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Restore Confirmation Dialog */}
      <Dialog open={restoreDialogOpen} onOpenChange={setRestoreDialogOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Restore Database</DialogTitle>
            <DialogDescription>
              Are you sure you want to restore from this backup? The current
              database will be backed up before restoring.
            </DialogDescription>
          </DialogHeader>
          {selectedBackup && (
            <div className="p-3 bg-muted rounded-lg">
              <p className="font-mono text-sm">{selectedBackup.filename}</p>
              <p className="text-xs text-muted-foreground">
                {formatSize(selectedBackup.size_bytes)} -{" "}
                {formatDate(selectedBackup.created_at)}
              </p>
            </div>
          )}
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setRestoreDialogOpen(false)}
            >
              Cancel
            </Button>
            <Button onClick={handleRestoreBackup} disabled={isRestoring}>
              {isRestoring ? "Restoring..." : "Restore"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Add/Edit Equipment Dialog */}
      <Dialog open={equipmentDialogOpen} onOpenChange={setEquipmentDialogOpen}>
        <DialogContent className="max-w-2xl max-h-[90vh] overflow-y-auto">
          <DialogHeader>
            <DialogTitle>
              {editingEquipmentId ? "Edit Equipment Set" : "Add Equipment Set"}
            </DialogTitle>
            <DialogDescription>
              Define your imaging equipment configuration. All fields except
              name are optional.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-6 py-4">
            {/* Preset Selector - only show for new equipment */}
            {!editingEquipmentId && (
              <div className="p-3 bg-muted/50 rounded-lg">
                <Label className="text-sm font-medium mb-2 block">
                  Quick Start with Preset
                </Label>
                <Select onValueChange={applyEquipmentPreset}>
                  <SelectTrigger>
                    <SelectValue placeholder="Select a preset to populate fields..." />
                  </SelectTrigger>
                  <SelectContent>
                    {EQUIPMENT_PRESETS.map((preset) => (
                      <SelectItem key={preset.id} value={preset.id}>
                        {preset.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <p className="text-xs text-muted-foreground mt-1">
                  Choosing a preset will populate all fields below. You can then
                  customize as needed.
                </p>
              </div>
            )}

            {/* Equipment Set Name */}
            <div>
              <Label htmlFor="eq-name">Equipment Set Name *</Label>
              <Input
                id="eq-name"
                value={equipmentForm.name}
                onChange={(e) =>
                  setEquipmentForm((prev) => ({
                    ...prev,
                    name: e.target.value,
                  }))
                }
                placeholder="e.g., Main Imaging Rig"
                className="mt-1"
              />
            </div>

            {/* Telescope */}
            <div className="pt-2 border-t">
              <Label className="flex items-center gap-2 mb-3">
                <Telescope className="w-4 h-4" />
                Telescope
              </Label>
              {/* Telescope Search */}
              <div className="mb-3 relative">
                <div className="flex items-center gap-2">
                  <Search className="w-4 h-4 text-muted-foreground" />
                  <Input
                    value={telescopeSearch}
                    onChange={(e) => setTelescopeSearch(e.target.value)}
                    placeholder="Search catalog (e.g., RedCat, Esprit, Seestar...)"
                    className="flex-1"
                  />
                </div>
                {filteredTelescopes.length > 0 && (
                  <div className="absolute z-10 mt-1 w-full bg-background border rounded-md shadow-lg max-h-48 overflow-y-auto">
                    {filteredTelescopes.map((t, i) => (
                      <button
                        key={i}
                        type="button"
                        className="w-full px-3 py-2 text-left text-sm hover:bg-muted flex justify-between items-center"
                        onClick={() => selectCatalogTelescope(t)}
                      >
                        <span className="font-medium">{t.name}</span>
                        <span className="text-xs text-muted-foreground">
                          {t.aperture}mm f/
                          {(t.focalLength / t.aperture).toFixed(1)}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
              </div>
              <div className="grid grid-cols-2 gap-4">
                <div className="col-span-2">
                  <Label htmlFor="eq-telescope-name" className="text-xs">
                    Name
                  </Label>
                  <Input
                    id="eq-telescope-name"
                    value={equipmentForm.telescope.name}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        telescope: { ...prev.telescope, name: e.target.value },
                      }))
                    }
                    placeholder="e.g., Celestron EdgeHD 8"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-telescope-aperture" className="text-xs">
                    Aperture (mm)
                  </Label>
                  <Input
                    id="eq-telescope-aperture"
                    type="number"
                    value={equipmentForm.telescope.aperture}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        telescope: {
                          ...prev.telescope,
                          aperture: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., 203"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-telescope-focal" className="text-xs">
                    Focal Length (mm)
                  </Label>
                  <Input
                    id="eq-telescope-focal"
                    type="number"
                    value={equipmentForm.telescope.focalLength}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        telescope: {
                          ...prev.telescope,
                          focalLength: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., 2032"
                    className="mt-1"
                  />
                </div>
                <div className="col-span-2">
                  <Label htmlFor="eq-telescope-type" className="text-xs">
                    Type
                  </Label>
                  <Input
                    id="eq-telescope-type"
                    value={equipmentForm.telescope.type}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        telescope: { ...prev.telescope, type: e.target.value },
                      }))
                    }
                    placeholder="e.g., SCT, Refractor, Newtonian"
                    className="mt-1"
                  />
                </div>
              </div>
            </div>

            {/* Mount */}
            <div className="pt-2 border-t">
              <Label className="flex items-center gap-2 mb-3">
                <Crosshair className="w-4 h-4" />
                Mount
              </Label>
              {/* Mount Search */}
              <div className="mb-3 relative">
                <div className="flex items-center gap-2">
                  <Search className="w-4 h-4 text-muted-foreground" />
                  <Input
                    value={mountSearch}
                    onChange={(e) => setMountSearch(e.target.value)}
                    placeholder="Search catalog (e.g., AM5, EQ6, RST...)"
                    className="flex-1"
                  />
                </div>
                {filteredMounts.length > 0 && (
                  <div className="absolute z-10 mt-1 w-full bg-background border rounded-md shadow-lg max-h-48 overflow-y-auto">
                    {filteredMounts.map((m, i) => (
                      <button
                        key={i}
                        type="button"
                        className="w-full px-3 py-2 text-left text-sm hover:bg-muted flex justify-between items-center"
                        onClick={() => selectCatalogMount(m)}
                      >
                        <span className="font-medium">{m.name}</span>
                        <span className="text-xs text-muted-foreground">
                          {m.type} ({m.payload}kg)
                        </span>
                      </button>
                    ))}
                  </div>
                )}
              </div>
              <div className="grid grid-cols-2 gap-4">
                <div>
                  <Label htmlFor="eq-mount-name" className="text-xs">
                    Name
                  </Label>
                  <Input
                    id="eq-mount-name"
                    value={equipmentForm.mount.name}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        mount: { ...prev.mount, name: e.target.value },
                      }))
                    }
                    placeholder="e.g., EQ6-R Pro"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-mount-type" className="text-xs">
                    Type
                  </Label>
                  <Input
                    id="eq-mount-type"
                    value={equipmentForm.mount.type}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        mount: { ...prev.mount, type: e.target.value },
                      }))
                    }
                    placeholder="e.g., EQ, Alt-Az, Fork"
                    className="mt-1"
                  />
                </div>
              </div>
            </div>

            {/* Camera */}
            <div className="pt-2 border-t">
              <Label className="flex items-center gap-2 mb-3">
                <CameraIcon className="w-4 h-4" />
                Camera
              </Label>
              {/* Camera Search */}
              <div className="mb-3 relative">
                <div className="flex items-center gap-2">
                  <Search className="w-4 h-4 text-muted-foreground" />
                  <Input
                    value={cameraSearch}
                    onChange={(e) => setCameraSearch(e.target.value)}
                    placeholder="Search catalog (e.g., ASI2600, Poseidon, 533...)"
                    className="flex-1"
                  />
                </div>
                {filteredCameras.length > 0 && (
                  <div className="absolute z-10 mt-1 w-full bg-background border rounded-md shadow-lg max-h-48 overflow-y-auto">
                    {filteredCameras.map((c, i) => (
                      <button
                        key={i}
                        type="button"
                        className="w-full px-3 py-2 text-left text-sm hover:bg-muted flex justify-between items-center"
                        onClick={() => selectCatalogCamera(c)}
                      >
                        <span className="font-medium">{c.name}</span>
                        <span className="text-xs text-muted-foreground">
                          {c.pixelSize}µm {c.resolution}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
              </div>
              <div className="grid grid-cols-2 gap-4">
                <div className="col-span-2">
                  <Label htmlFor="eq-camera-name" className="text-xs">
                    Name
                  </Label>
                  <Input
                    id="eq-camera-name"
                    value={equipmentForm.camera.name}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        camera: { ...prev.camera, name: e.target.value },
                      }))
                    }
                    placeholder="e.g., ZWO ASI294MC Pro"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-camera-sensor-w" className="text-xs">
                    Sensor Width (mm)
                  </Label>
                  <Input
                    id="eq-camera-sensor-w"
                    type="number"
                    step="0.1"
                    value={equipmentForm.camera.sensorWidth}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        camera: { ...prev.camera, sensorWidth: e.target.value },
                      }))
                    }
                    placeholder="e.g., 23.2"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-camera-sensor-h" className="text-xs">
                    Sensor Height (mm)
                  </Label>
                  <Input
                    id="eq-camera-sensor-h"
                    type="number"
                    step="0.1"
                    value={equipmentForm.camera.sensorHeight}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        camera: {
                          ...prev.camera,
                          sensorHeight: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., 15.5"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-camera-pixel" className="text-xs">
                    Pixel Size (microns)
                  </Label>
                  <Input
                    id="eq-camera-pixel"
                    type="number"
                    step="0.01"
                    value={equipmentForm.camera.pixelSize}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        camera: { ...prev.camera, pixelSize: e.target.value },
                      }))
                    }
                    placeholder="e.g., 4.63"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-camera-resolution" className="text-xs">
                    Resolution
                  </Label>
                  <Input
                    id="eq-camera-resolution"
                    value={equipmentForm.camera.resolution}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        camera: { ...prev.camera, resolution: e.target.value },
                      }))
                    }
                    placeholder="e.g., 4144 x 2822"
                    className="mt-1"
                  />
                </div>
              </div>
            </div>

            {/* Filters */}
            <div className="pt-2 border-t">
              <Label className="flex items-center gap-2 mb-3">
                <Circle className="w-4 h-4" />
                Filters
              </Label>
              <Input
                value={equipmentForm.filters}
                onChange={(e) =>
                  setEquipmentForm((prev) => ({
                    ...prev,
                    filters: e.target.value,
                  }))
                }
                placeholder="e.g., L, R, G, B, Ha, OIII, SII"
              />
              <p className="text-xs text-muted-foreground mt-1">
                Comma-separated list of filter names
              </p>
            </div>

            {/* Guide Scope */}
            <div className="pt-2 border-t">
              <Label className="flex items-center gap-2 mb-3">
                <Telescope className="w-4 h-4" />
                Guide Scope
              </Label>
              <div className="grid grid-cols-3 gap-4">
                <div>
                  <Label htmlFor="eq-guide-name" className="text-xs">
                    Name
                  </Label>
                  <Input
                    id="eq-guide-name"
                    value={equipmentForm.guideScope.name}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        guideScope: {
                          ...prev.guideScope,
                          name: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., ZWO 60mm"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-guide-aperture" className="text-xs">
                    Aperture (mm)
                  </Label>
                  <Input
                    id="eq-guide-aperture"
                    type="number"
                    value={equipmentForm.guideScope.aperture}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        guideScope: {
                          ...prev.guideScope,
                          aperture: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., 60"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-guide-focal" className="text-xs">
                    Focal Length (mm)
                  </Label>
                  <Input
                    id="eq-guide-focal"
                    type="number"
                    value={equipmentForm.guideScope.focalLength}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        guideScope: {
                          ...prev.guideScope,
                          focalLength: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., 228"
                    className="mt-1"
                  />
                </div>
              </div>
            </div>

            {/* Guide Camera */}
            <div className="pt-2 border-t">
              <Label className="flex items-center gap-2 mb-3">
                <CameraIcon className="w-4 h-4" />
                Guide Camera
              </Label>
              <div className="grid grid-cols-2 gap-4">
                <div>
                  <Label htmlFor="eq-guidecam-name" className="text-xs">
                    Name
                  </Label>
                  <Input
                    id="eq-guidecam-name"
                    value={equipmentForm.guideCamera.name}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        guideCamera: {
                          ...prev.guideCamera,
                          name: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., ZWO ASI120MM Mini"
                    className="mt-1"
                  />
                </div>
                <div>
                  <Label htmlFor="eq-guidecam-pixel" className="text-xs">
                    Pixel Size (microns)
                  </Label>
                  <Input
                    id="eq-guidecam-pixel"
                    type="number"
                    step="0.01"
                    value={equipmentForm.guideCamera.pixelSize}
                    onChange={(e) =>
                      setEquipmentForm((prev) => ({
                        ...prev,
                        guideCamera: {
                          ...prev.guideCamera,
                          pixelSize: e.target.value,
                        },
                      }))
                    }
                    placeholder="e.g., 3.75"
                    className="mt-1"
                  />
                </div>
              </div>
            </div>
          </div>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setEquipmentDialogOpen(false)}
            >
              Cancel
            </Button>
            <Button onClick={handleSaveEquipment}>
              {editingEquipmentId ? "Save Changes" : "Add Equipment"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

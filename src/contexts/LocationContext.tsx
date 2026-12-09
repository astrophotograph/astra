/**
 * Location Context - Manages observer locations and provides reactive updates.
 *
 * Desktop: stored in localStorage. Web: locations are stored per user on the
 * daemon (see `lib/user-settings-api.ts`), with this browser's localStorage
 * locations imported once. The active location stays a per-device choice
 * (localStorage) on both platforms: a laptop at a dark site and a desktop at
 * home can each have their own.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { toast } from "sonner";
import {
  loadLocations,
  saveLocations,
  type ObserverLocation,
  type LocationsState,
  generateLocationId,
  parseHorizonFile,
  type HorizonProfile,
} from "@/lib/astronomy-utils";
import { isTauri } from "@/lib/tauri/commands";
import {
  deleteItem,
  loadWithImport,
  putItem,
  SettingsHttpError,
} from "@/lib/user-settings-api";

interface LocationContextValue {
  locations: ObserverLocation[];
  activeLocation: ObserverLocation | null;
  activeLocationId: string | null;
  setActiveLocationId: (id: string) => void;
  addLocation: (location: Omit<ObserverLocation, "id">) => ObserverLocation;
  updateLocation: (
    id: string,
    updates: Partial<Omit<ObserverLocation, "id">>,
  ) => void;
  deleteLocation: (id: string) => void;
  updateLocationHorizon: (id: string, horizonText: string) => void;
  refreshLocations: () => void;
}

const LocationContext = createContext<LocationContextValue | null>(null);

/** Web only: this device's active location id. */
const ACTIVE_LOCATION_KEY = "astra_active_location_id";

function pickActive(
  locations: ObserverLocation[],
  preferred: string | null,
): string | null {
  if (preferred && locations.some((loc) => loc.id === preferred))
    return preferred;
  return locations.length > 0 ? locations[0].id : null;
}

export function LocationProvider({ children }: { children: ReactNode }) {
  const web = !isTauri();
  const [state, setState] = useState<LocationsState>(() =>
    web ? { locations: [], activeLocationId: null } : loadLocations(),
  );
  const stateRef = useRef(state);
  stateRef.current = state;

  const commit = useCallback(
    (newState: LocationsState) => {
      stateRef.current = newState;
      setState(newState);
      if (!web) {
        saveLocations(newState);
      } else if (newState.activeLocationId) {
        localStorage.setItem(ACTIVE_LOCATION_KEY, newState.activeLocationId);
      } else {
        localStorage.removeItem(ACTIVE_LOCATION_KEY);
      }
    },
    [web],
  );

  // Reload from storage (localStorage on desktop, the daemon on web)
  const refreshLocations = useCallback(() => {
    if (!web) {
      setState(loadLocations());
      return;
    }
    loadWithImport<ObserverLocation>(
      "locations",
      () => loadLocations().locations,
    )
      .then((locations) => {
        const preferred =
          localStorage.getItem(ACTIVE_LOCATION_KEY) ??
          loadLocations().activeLocationId;
        commit({
          locations,
          activeLocationId: pickActive(locations, preferred),
        });
      })
      .catch((err: unknown) => {
        // Signed-out visitors simply have no locations.
        if (err instanceof SettingsHttpError && err.status === 401) return;
        console.error("Failed to load locations", err);
        toast.error("Couldn't load locations from the server");
      });
  }, [web, commit]);

  useEffect(() => {
    if (web) refreshLocations();
  }, [web, refreshLocations]);

  // Send a web write; on failure, tell the user and resync from the server.
  const persist = useCallback(
    (op: () => Promise<void>) => {
      if (!web) return;
      op().catch((err: unknown) => {
        console.error("Failed to save location", err);
        toast.error("Couldn't save location change");
        refreshLocations();
      });
    },
    [web, refreshLocations],
  );

  // Get active location object
  const activeLocation = state.activeLocationId
    ? state.locations.find((loc) => loc.id === state.activeLocationId) || null
    : null;

  // Set active location
  const setActiveLocationId = useCallback(
    (id: string) => {
      const prev = stateRef.current;
      if (!prev.locations.some((loc) => loc.id === id)) return;
      commit({ ...prev, activeLocationId: id });
    },
    [commit],
  );

  // Add a new location
  const addLocation = useCallback(
    (location: Omit<ObserverLocation, "id">): ObserverLocation => {
      const newLocation: ObserverLocation = {
        ...location,
        id: generateLocationId(),
      };
      const prev = stateRef.current;
      const newLocations = [...prev.locations, newLocation];
      commit({
        locations: newLocations,
        activeLocationId:
          newLocations.length === 1 ? newLocation.id : prev.activeLocationId,
      });
      persist(() => putItem("locations", newLocation));
      return newLocation;
    },
    [commit, persist],
  );

  // Update a location
  const updateLocation = useCallback(
    (id: string, updates: Partial<Omit<ObserverLocation, "id">>) => {
      const prev = stateRef.current;
      const index = prev.locations.findIndex((loc) => loc.id === id);
      if (index === -1) return;

      const updated: ObserverLocation = {
        ...prev.locations[index],
        ...updates,
      };
      const newLocations = [...prev.locations];
      newLocations[index] = updated;
      commit({ ...prev, locations: newLocations });
      persist(() => putItem("locations", updated));
    },
    [commit, persist],
  );

  // Delete a location
  const deleteLocation = useCallback(
    (id: string) => {
      const prev = stateRef.current;
      const newLocations = prev.locations.filter((loc) => loc.id !== id);
      const newActiveId =
        prev.activeLocationId === id
          ? newLocations.length > 0
            ? newLocations[0].id
            : null
          : prev.activeLocationId;
      commit({ locations: newLocations, activeLocationId: newActiveId });
      persist(() => deleteItem("locations", id));
    },
    [commit, persist],
  );

  // Update location horizon from text
  const updateLocationHorizon = useCallback(
    (id: string, horizonText: string) => {
      const horizon: HorizonProfile | undefined = horizonText.trim()
        ? parseHorizonFile(horizonText)
        : undefined;

      updateLocation(id, { horizon });
    },
    [updateLocation],
  );

  const value: LocationContextValue = {
    locations: state.locations,
    activeLocation,
    activeLocationId: state.activeLocationId,
    setActiveLocationId,
    addLocation,
    updateLocation,
    deleteLocation,
    updateLocationHorizon,
    refreshLocations,
  };

  return (
    <LocationContext.Provider value={value}>
      {children}
    </LocationContext.Provider>
  );
}

export function useLocations() {
  const context = useContext(LocationContext);
  if (!context) {
    throw new Error("useLocations must be used within a LocationProvider");
  }
  return context;
}

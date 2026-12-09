/**
 * Equipment Context - Manages equipment sets and provides reactive updates.
 *
 * Desktop: stored in localStorage. Web: stored per user on the daemon
 * (see `lib/user-settings-api.ts`), with this browser's localStorage sets
 * imported once.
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
  loadEquipment,
  saveEquipment,
  type EquipmentSet,
  type EquipmentState,
  generateEquipmentId,
} from "@/lib/astronomy-utils";
import { isTauri } from "@/lib/tauri/commands";
import {
  deleteItem,
  loadWithImport,
  putItem,
  SettingsHttpError,
} from "@/lib/user-settings-api";

interface EquipmentContextValue {
  equipmentSets: EquipmentSet[];
  getEquipmentById: (id: string) => EquipmentSet | null;
  addEquipmentSet: (equipment: Omit<EquipmentSet, "id">) => EquipmentSet;
  updateEquipmentSet: (
    id: string,
    updates: Partial<Omit<EquipmentSet, "id">>,
  ) => void;
  deleteEquipmentSet: (id: string) => void;
  refreshEquipment: () => void;
}

const EquipmentContext = createContext<EquipmentContextValue | null>(null);

export function EquipmentProvider({ children }: { children: ReactNode }) {
  const web = !isTauri();
  const [state, setState] = useState<EquipmentState>(() =>
    web ? { equipmentSets: [] } : loadEquipment(),
  );
  const stateRef = useRef(state);
  stateRef.current = state;

  const commit = useCallback(
    (newState: EquipmentState) => {
      stateRef.current = newState;
      setState(newState);
      if (!web) saveEquipment(newState);
    },
    [web],
  );

  // Reload from storage (localStorage on desktop, the daemon on web)
  const refreshEquipment = useCallback(() => {
    if (!web) {
      setState(loadEquipment());
      return;
    }
    loadWithImport<EquipmentSet>(
      "equipment",
      () => loadEquipment().equipmentSets,
    )
      .then((equipmentSets) => setState({ equipmentSets }))
      .catch((err: unknown) => {
        // Signed-out visitors simply have no equipment.
        if (err instanceof SettingsHttpError && err.status === 401) return;
        console.error("Failed to load equipment", err);
        toast.error("Couldn't load equipment from the server");
      });
  }, [web]);

  useEffect(() => {
    if (web) refreshEquipment();
  }, [web, refreshEquipment]);

  // Send a web write; on failure, tell the user and resync from the server.
  const persist = useCallback(
    (op: () => Promise<void>) => {
      if (!web) return;
      op().catch((err: unknown) => {
        console.error("Failed to save equipment", err);
        toast.error("Couldn't save equipment change");
        refreshEquipment();
      });
    },
    [web, refreshEquipment],
  );

  // Get equipment by ID
  const getEquipmentById = useCallback(
    (id: string): EquipmentSet | null => {
      return state.equipmentSets.find((eq) => eq.id === id) || null;
    },
    [state.equipmentSets],
  );

  // Add a new equipment set
  const addEquipmentSet = useCallback(
    (equipment: Omit<EquipmentSet, "id">): EquipmentSet => {
      const newEquipment: EquipmentSet = {
        ...equipment,
        id: generateEquipmentId(),
      };
      commit({
        equipmentSets: [...stateRef.current.equipmentSets, newEquipment],
      });
      persist(() => putItem("equipment", newEquipment));
      return newEquipment;
    },
    [commit, persist],
  );

  // Update an equipment set
  const updateEquipmentSet = useCallback(
    (id: string, updates: Partial<Omit<EquipmentSet, "id">>) => {
      const sets = stateRef.current.equipmentSets;
      const index = sets.findIndex((eq) => eq.id === id);
      if (index === -1) return;

      const updated: EquipmentSet = { ...sets[index], ...updates };
      const newSets = [...sets];
      newSets[index] = updated;
      commit({ equipmentSets: newSets });
      persist(() => putItem("equipment", updated));
    },
    [commit, persist],
  );

  // Delete an equipment set
  const deleteEquipmentSet = useCallback(
    (id: string) => {
      commit({
        equipmentSets: stateRef.current.equipmentSets.filter(
          (eq) => eq.id !== id,
        ),
      });
      persist(() => deleteItem("equipment", id));
    },
    [commit, persist],
  );

  const value: EquipmentContextValue = {
    equipmentSets: state.equipmentSets,
    getEquipmentById,
    addEquipmentSet,
    updateEquipmentSet,
    deleteEquipmentSet,
    refreshEquipment,
  };

  return (
    <EquipmentContext.Provider value={value}>
      {children}
    </EquipmentContext.Provider>
  );
}

export function useEquipment() {
  const context = useContext(EquipmentContext);
  if (!context) {
    throw new Error("useEquipment must be used within an EquipmentProvider");
  }
  return context;
}

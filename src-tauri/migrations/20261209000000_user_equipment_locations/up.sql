-- Per-user equipment sets and observer locations, previously browser
-- localStorage only (per-device, unsynced). Each row stores the frontend's
-- EquipmentSet / ObserverLocation object (minus `id`) as JSON in `data`;
-- the shapes are nested (filters, horizon profiles) and owned by the
-- frontend, so the daemon validates only that `data` is an object with a
-- string `name`.
--
-- Ids are client-generated UUIDs (existing localStorage ids are kept so
-- location.equipmentIds references survive the import). The primary key is
-- (user_id, id), so one user can never collide with or probe another's ids.
CREATE TABLE equipment_sets (
    user_id TEXT NOT NULL REFERENCES users(id),
    id TEXT NOT NULL,
    data TEXT NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    PRIMARY KEY (user_id, id)
);

CREATE TABLE observer_locations (
    user_id TEXT NOT NULL REFERENCES users(id),
    id TEXT NOT NULL,
    data TEXT NOT NULL,
    created_at TIMESTAMP NOT NULL,
    updated_at TIMESTAMP NOT NULL,
    PRIMARY KEY (user_id, id)
);

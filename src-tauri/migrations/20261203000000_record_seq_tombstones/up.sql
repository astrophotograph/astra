-- Change feed for mirrors (kenning-host): a monotonic sequence number on
-- every stored record, and a tombstone wherever one is removed, so a mirror
-- can ask "what changed since N" instead of re-walking every collection.
--
-- record_seq: one row, the per-database counter. `value` is the last seq
-- handed out; it is bumped inside the transaction that writes the row, so
-- commit order is seq order (SQLite has one writer). `pruned_through` is
-- the highest seq of any tombstone already pruned: a reader whose `since`
-- is below it may have missed a deletion and must do a full walk.
CREATE TABLE record_seq (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    value BIGINT NOT NULL,
    pruned_through BIGINT NOT NULL DEFAULT 0
);

-- Every insert and every re-sign gives the row a fresh seq. Existing rows
-- take their rowid, which is unique and already in write order.
ALTER TABLE published_records ADD COLUMN seq BIGINT NOT NULL DEFAULT 0;
UPDATE published_records SET seq = rowid;
INSERT INTO record_seq (id, value, pruned_through)
    VALUES (1, (SELECT COALESCE(MAX(seq), 0) FROM published_records), 0);
CREATE INDEX idx_published_records_user_seq ON published_records(user_id, seq);

-- One row per removal. `private` and `grants` freeze who could read the
-- record when it went away (grants: JSON [[ownerDid, circle], ...]), so
-- the deletion of a circle record is shown to exactly the viewers who
-- could have seen the record, after its publish row is gone. A public
-- record that turns private also leaves a public tombstone: to an
-- anonymous reader it has been removed.
CREATE TABLE record_tombstones (
    seq BIGINT PRIMARY KEY NOT NULL,
    uri TEXT NOT NULL,
    user_id TEXT NOT NULL,
    collection TEXT NOT NULL,
    rkey TEXT NOT NULL,
    private INTEGER NOT NULL DEFAULT 0,
    grants TEXT NOT NULL DEFAULT '[]',
    deleted_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX idx_record_tombstones_user_seq ON record_tombstones(user_id, seq);
CREATE INDEX idx_record_tombstones_deleted_at ON record_tombstones(deleted_at);

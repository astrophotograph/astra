DROP INDEX IF EXISTS idx_record_tombstones_deleted_at;
DROP INDEX IF EXISTS idx_record_tombstones_user_seq;
DROP TABLE record_tombstones;
DROP INDEX IF EXISTS idx_published_records_user_seq;
ALTER TABLE published_records DROP COLUMN seq;
DROP TABLE record_seq;

-- A refined version's linear intermediate (src/versions/linear.rs): the
-- variant holding the calibrated, sharpened float file its pass stretched.
-- Versions tweaked from one another share it. NULL: made before this, or
-- not refined; such a version is tweaked from the original.
ALTER TABLE image_versions ADD COLUMN linear_key TEXT;

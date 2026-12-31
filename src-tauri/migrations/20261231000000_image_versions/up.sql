-- Versions of an image's picture (src/versions/): every finished picture
-- made from an image's original is kept, with how it was made. A row
-- never changes after it is written, except `name` and `description`.
--
-- The pictures themselves are HoardFS variants of the image's file, named
-- by the row's id (`v/<id>/full`, `v/<id>/preview`, `v/<id>/thumb`).
--
-- kind:        fast (the look an upload gets), processed (Process, Stretch,
--              a crop), refined, external (attached from outside).
-- recipe:      JSON. fast, processed: the recipe that ran. refined: the
--              pass's record. external: NULL.
-- params:      JSON, provenance that is not a recipe.
-- crop_rect:   the crop the version was made with, as images.crop_rect.
-- parent_id:   the version this one was tweaked from.
-- source_blob: the blob of the original it was made from.
-- has_full:    0 for versions made from what was stored before versions
--              existed and had no full-size picture.
-- master_key:  refined only: the variant holding the whole-frame result
--              of the pass the version is drawn from.
CREATE TABLE image_versions (
    id TEXT PRIMARY KEY NOT NULL,
    image_id TEXT NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    user_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    name TEXT,
    description TEXT,
    recipe TEXT,
    params TEXT,
    crop_rect TEXT,
    parent_id TEXT,
    source_blob TEXT NOT NULL,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    has_full BOOLEAN NOT NULL DEFAULT 1,
    master_key TEXT,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (image_id, seq)
);
CREATE INDEX idx_image_versions_image ON image_versions(image_id);

-- The version an image shows, and whether the owner chose it by hand (a
-- refined pass nobody asked for then leaves it alone). NULL: the image
-- has no versions yet.
ALTER TABLE images ADD COLUMN default_version_id TEXT;
ALTER TABLE images ADD COLUMN default_pinned BOOLEAN NOT NULL DEFAULT 0;

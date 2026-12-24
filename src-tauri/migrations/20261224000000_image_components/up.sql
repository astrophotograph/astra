-- Composite images (several filter stacks shown as one colour picture), see
-- src/composite/. A composite is an ordinary row in `images`; this table
-- says which images it is made of and which channel each one feeds.
--
-- A join table rather than a parent column: one stack can feed several
-- composites (an SHO and an HOO version of the same night).
--
-- channel:      the channel id in the composite's view (H, O, S, L, R, G, B).
-- source_plane: which plane of the component is used: L for a mono file,
--               R / G / B for one plane of a colour file.
CREATE TABLE image_components (
    id TEXT PRIMARY KEY NOT NULL,
    composite_id TEXT NOT NULL REFERENCES images(id),
    component_id TEXT NOT NULL REFERENCES images(id),
    channel TEXT NOT NULL,
    source_plane TEXT NOT NULL DEFAULT 'L',
    position INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (composite_id, component_id, source_plane)
);
CREATE INDEX idx_image_components_composite ON image_components(composite_id);
CREATE INDEX idx_image_components_component ON image_components(component_id);

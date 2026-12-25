//! The manifest: what a composite is made of, as a document.
//!
//! ```json
//! { "version": 1, "compositeId": "…",
//!   "sources": [
//!     { "imageId": "…", "blobId": "blake3:…",
//!       "planes": [ { "plane": "L", "channel": "H" } ],
//!       "transform": { "kind": "identity" } } ] }
//! ```
//!
//! It is stored as the composite image's file, so the composite has a
//! content hash for its preview variants to hang off. `compositeId` is in
//! the document for that reason: two composites over the same sources (an
//! SHO and an HOO version) must not share a hash, or they would share
//! previews.
//!
//! It says what the composite is made of and nothing else. How it is shown
//! (palette, view) and who made it (automation or a person, edited or not)
//! are on the image row, under `metadata.composite` (`store::Settings`):
//! those change without the sources changing, and a change to this
//! document changes the content hash.
//!
//! Two slots are wider than version 1 uses, on purpose. `transform` is how
//! a source is brought onto the common pixel grid: `identity`, or a small
//! `translate` (stacks from one session are registered to within a pixel
//! or two; `composite::align` measures the rest), later a full
//! registration. And a channel is fed by exactly one plane today;
//! combining several nights means letting several sources feed one
//! channel. Both are additions to this document, not a new one.
//!
//! `crop`, when there is one, is the part of the common grid the composite
//! is: the rectangle every source covers once each is moved by its
//! transform (`composite::align::common_area`). It is left out when the
//! sources cover the whole frame, to within a few pixels, so a manifest
//! without it is the whole frame.

use serde::{Deserialize, Serialize};

pub const MANIFEST_VERSION: u32 = 1;

/// How a source is brought onto the composite's pixel grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Transform {
    /// The source already shares the grid.
    #[default]
    Identity,
    /// The source is read `dx`, `dy` pixels along: the composite's pixel
    /// `(x, y)` is the source's `(x + dx, y + dy)`.
    Translate { dx: f64, dy: f64 },
}

/// A rectangle of the common pixel grid, in its pixels: the top left
/// corner and the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One plane of a source feeding one channel of the composite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePlane {
    /// Plane of the source file: `L` for a mono file, `R` / `G` / `B` for
    /// one plane of a colour file.
    pub plane: String,
    /// Channel id in the composite's view (`H`, `O`, `S`, `L`, `R`, …).
    pub channel: String,
}

/// One source image.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRef {
    pub image_id: String,
    /// The source's content when the composite was built, so a later
    /// change of the source's bytes is detectable.
    pub blob_id: String,
    pub planes: Vec<SourcePlane>,
    #[serde(default)]
    pub transform: Transform,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub version: u32,
    pub composite_id: String,
    pub sources: Vec<SourceRef>,
    /// The part of the common grid the composite is; absent for all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Version(u32),
    NoSources,
    /// A source lists no plane.
    EmptySource(String),
    /// Two planes feed the same channel (not until several nights combine).
    DuplicateChannel(String),
    BadPlane(String),
    /// A translation that is not a number, or further than one is ever
    /// measured; names the source.
    BadTransform(String),
    /// A crop with no area.
    BadCrop,
    Json(String),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version(v) => write!(f, "manifest version {v} is not supported"),
            Self::NoSources => write!(f, "a composite needs at least one source"),
            Self::EmptySource(id) => write!(f, "source {id} feeds no channel"),
            Self::DuplicateChannel(c) => write!(f, "channel {c} is fed by more than one plane"),
            Self::BadPlane(p) => write!(f, "source plane {p} is not one of L, R, G, B"),
            Self::BadTransform(id) => write!(
                f,
                "source {id} has a translation that is not within {} pixels",
                super::align::MAX_SHIFT
            ),
            Self::BadCrop => write!(f, "the crop has no area"),
            Self::Json(e) => write!(f, "manifest is not valid JSON: {e}"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    pub fn new(composite_id: impl Into<String>, sources: Vec<SourceRef>) -> Self {
        Self {
            version: MANIFEST_VERSION,
            composite_id: composite_id.into(),
            sources,
            crop: None,
        }
    }

    /// The same, of `crop` only.
    pub fn cropped(mut self, crop: Option<Crop>) -> Self {
        self.crop = crop;
        self
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.version != MANIFEST_VERSION {
            return Err(ManifestError::Version(self.version));
        }
        if self.sources.is_empty() {
            return Err(ManifestError::NoSources);
        }
        // Whether it lies inside the frame is checked where the frame is
        // known, when it is applied (`composite::align::crop`).
        if self.crop.is_some_and(|c| c.width == 0 || c.height == 0) {
            return Err(ManifestError::BadCrop);
        }
        let mut seen: Vec<&str> = Vec::new();
        for source in &self.sources {
            if source.planes.is_empty() {
                return Err(ManifestError::EmptySource(source.image_id.clone()));
            }
            if let Transform::Translate { dx, dy } = source.transform {
                let limit = f64::from(super::align::MAX_SHIFT);
                if !(dx.is_finite() && dy.is_finite() && dx.abs() <= limit && dy.abs() <= limit) {
                    return Err(ManifestError::BadTransform(source.image_id.clone()));
                }
            }
            for plane in &source.planes {
                if !["L", "R", "G", "B"].contains(&plane.plane.as_str()) {
                    return Err(ManifestError::BadPlane(plane.plane.clone()));
                }
                if seen.contains(&plane.channel.as_str()) {
                    return Err(ManifestError::DuplicateChannel(plane.channel.clone()));
                }
                seen.push(&plane.channel);
            }
        }
        Ok(())
    }

    /// The channel ids, in source order.
    pub fn channels(&self) -> Vec<String> {
        self.sources
            .iter()
            .flat_map(|s| s.planes.iter().map(|p| p.channel.clone()))
            .collect()
    }

    /// The bytes stored as the composite's file.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).expect("manifest serialises")
    }

    /// Parse and validate stored bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ManifestError> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|e| ManifestError::Json(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(image: &str, plane: &str, channel: &str) -> SourceRef {
        SourceRef {
            image_id: image.to_string(),
            blob_id: format!("blake3:{image}"),
            planes: vec![SourcePlane {
                plane: plane.to_string(),
                channel: channel.to_string(),
            }],
            transform: Transform::Identity,
        }
    }

    #[test]
    fn round_trips_through_its_stored_bytes() {
        let manifest = Manifest::new(
            "comp-1",
            vec![
                source("a", "L", "S"),
                source("b", "L", "H"),
                source("c", "L", "O"),
            ],
        );
        let bytes = manifest.to_bytes();
        assert_eq!(Manifest::from_bytes(&bytes).unwrap(), manifest);
        assert_eq!(manifest.channels(), ["S", "H", "O"]);

        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["compositeId"], "comp-1");
        assert_eq!(json["sources"][0]["imageId"], "a");
        assert_eq!(json["sources"][0]["transform"]["kind"], "identity");
    }

    #[test]
    fn the_composite_id_makes_equal_sources_hash_differently() {
        let sources = vec![source("a", "L", "H"), source("b", "L", "O")];
        let one = Manifest::new("comp-1", sources.clone()).to_bytes();
        let two = Manifest::new("comp-2", sources).to_bytes();
        assert_ne!(one, two);
    }

    #[test]
    fn a_translation_round_trips_and_is_checked() {
        let mut moved = source("b", "L", "O");
        moved.transform = Transform::Translate {
            dx: -1.46,
            dy: 0.66,
        };
        let manifest = Manifest::new("comp-1", vec![source("a", "L", "H"), moved]);
        let bytes = manifest.to_bytes();
        assert_eq!(Manifest::from_bytes(&bytes).unwrap(), manifest);
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            json["sources"][1]["transform"],
            serde_json::json!({ "kind": "translate", "dx": -1.46, "dy": 0.66 })
        );

        let limit = f64::from(crate::composite::align::MAX_SHIFT);
        for (dx, dy) in [
            (limit + 1.0, 0.0),
            (0.0, -limit - 0.5),
            (f64::NAN, 0.0),
            (f64::INFINITY, 1.0),
        ] {
            let mut wrong = manifest.clone();
            wrong.sources[1].transform = Transform::Translate { dx, dy };
            assert_eq!(
                wrong.validate(),
                Err(ManifestError::BadTransform("b".to_string())),
                "({dx}, {dy})"
            );
        }
        let mut edge = manifest.clone();
        edge.sources[1].transform = Transform::Translate {
            dx: limit,
            dy: -limit,
        };
        assert_eq!(edge.validate(), Ok(()));
    }

    #[test]
    fn a_crop_is_optional_and_must_have_an_area() {
        // A manifest written before there were crops is the whole frame
        let bytes = br#"{"version":1,"compositeId":"c","sources":[
            {"imageId":"a","blobId":"blake3:a","planes":[{"plane":"L","channel":"H"}]}]}"#;
        let old = Manifest::from_bytes(bytes).unwrap();
        assert_eq!(old.crop, None);
        // …and one without a crop is still written that way, byte for byte
        let plain = Manifest::new("c", vec![source("a", "L", "H")]);
        assert!(!String::from_utf8(plain.to_bytes())
            .unwrap()
            .contains("crop"));

        let crop = Crop {
            x: 58,
            y: 0,
            width: 662,
            height: 590,
        };
        let cropped = plain.clone().cropped(Some(crop));
        assert_eq!(cropped.validate(), Ok(()));
        let written: serde_json::Value = serde_json::from_slice(&cropped.to_bytes()).unwrap();
        assert_eq!(
            written["crop"],
            serde_json::json!({ "x": 58, "y": 0, "width": 662, "height": 590 })
        );
        assert_eq!(Manifest::from_bytes(&cropped.to_bytes()).unwrap(), cropped);
        // Another crop is another document: the previews hang off its hash
        assert_ne!(cropped.to_bytes(), plain.to_bytes());

        for (width, height) in [(0, 590), (662, 0)] {
            let empty = plain.clone().cropped(Some(Crop {
                width,
                height,
                ..crop
            }));
            assert_eq!(empty.validate(), Err(ManifestError::BadCrop));
        }
    }

    #[test]
    fn a_missing_transform_reads_as_identity() {
        let bytes = br#"{"version":1,"compositeId":"c","sources":[
            {"imageId":"a","blobId":"blake3:a","planes":[{"plane":"L","channel":"H"}]}]}"#;
        let manifest = Manifest::from_bytes(bytes).unwrap();
        assert_eq!(manifest.sources[0].transform, Transform::Identity);
    }

    #[test]
    fn validation_names_what_is_wrong() {
        let ok = Manifest::new("c", vec![source("a", "L", "H")]);
        assert_eq!(ok.validate(), Ok(()));

        let mut wrong_version = ok.clone();
        wrong_version.version = 2;
        assert_eq!(wrong_version.validate(), Err(ManifestError::Version(2)));

        assert_eq!(
            Manifest::new("c", vec![]).validate(),
            Err(ManifestError::NoSources)
        );

        let twice = Manifest::new("c", vec![source("a", "L", "H"), source("b", "L", "H")]);
        assert_eq!(
            twice.validate(),
            Err(ManifestError::DuplicateChannel("H".to_string()))
        );

        let bad_plane = Manifest::new("c", vec![source("a", "X", "H")]);
        assert_eq!(
            bad_plane.validate(),
            Err(ManifestError::BadPlane("X".to_string()))
        );

        let mut empty = ok.clone();
        empty.sources[0].planes.clear();
        assert_eq!(
            empty.validate(),
            Err(ManifestError::EmptySource("a".to_string()))
        );

        assert!(matches!(
            Manifest::from_bytes(b"not json"),
            Err(ManifestError::Json(_))
        ));
    }
}

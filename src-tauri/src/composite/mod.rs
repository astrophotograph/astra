//! Composite images: several filter stacks of one target shown as one
//! colour picture.
//!
//! A mono camera behind a filter wheel produces one stack per filter (H, O,
//! S …); an OSC live stack can arrive as three plane files. Each of those
//! is an ordinary image. A **composite** is one more ordinary image row
//! whose pixels come from the others: its stored content is a small
//! [`Manifest`] naming the source images and the channel each one feeds,
//! and its preview is rendered from those sources through a stretchinator
//! view (`processinator::apply_view`). Because it is an image row,
//! collections, the observation log, galleries and publishing treat it
//! like any other picture.
//!
//! The link between a composite and its components lives in the
//! `image_components` table (`db::repository`): a component can feed more
//! than one composite, and it stays an image of its own that can be opened
//! from the composite.

pub mod align;
pub mod auto;
pub mod grouping;
pub mod manifest;
pub mod palette;
pub mod prep;
pub mod render;
pub mod store;

pub use manifest::{Manifest, ManifestError, SourcePlane, SourceRef, Transform};
pub use palette::Palette;

use crate::db::models::Image;

/// `images.content_type` of a composite row. Its stored bytes are the
/// manifest JSON; the picture is in its Preview / Thumbnail variants.
pub const CONTENT_TYPE: &str = "application/vnd.astra.composite+json";

/// Whether an image row is a composite.
pub fn is_composite(image: &Image) -> bool {
    image.content_type.as_deref() == Some(CONTENT_TYPE)
}

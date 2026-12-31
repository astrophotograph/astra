//! FITS variant generator for HoardFS.
//!
//! Implements the HoardFS VariantGenerator trait for FITS files,
//! using the processinator stretch pipeline to produce JPEG thumbnails
//! and previews.

use async_trait::async_trait;
use hoardfs_core::{Quality, Result as HoardResult};
use hoardfs_variant::{VariantGenerator, VariantOutput};
use processinator::{read_fits, stretch, to_dynamic_image, StretchAlgorithm, StretchOptions};
use std::io::Cursor;

use crate::crop::CropRect;
use crate::stretch::StretchParams;

/// Variant generator for FITS astrophotography files.
///
/// Generates JPEG thumbnails and previews by running the MTF stretch
/// pipeline on raw FITS data. Registered with HoardFS's VariantPipeline
/// at app startup.
pub struct FitsVariantGenerator {
    params: StretchParams,
}

impl FitsVariantGenerator {
    pub fn new() -> Self {
        Self {
            params: StretchParams::default(),
        }
    }
}

#[async_trait]
impl VariantGenerator for FitsVariantGenerator {
    fn supported_types(&self) -> &[&str] {
        &["image/fits", "application/fits", "application/x-fits"]
    }

    async fn generate(
        &self,
        source: &[u8],
        _source_type: &str,
        quality: &Quality,
    ) -> HoardResult<Option<VariantOutput>> {
        // HoardFS runs generators while the caller holds the volume lock.
        // The FITS reader panics on headers it cannot make sense of (a
        // writer bug is enough: NAXIS1 = 12919261629376, NAXIS2 = 0), and
        // a panic here would poison that lock and take storage down for
        // every user until a restart. A file we cannot render is only a
        // failed rendition.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.generate_sync(source, quality, None)
        }))
        .unwrap_or_else(|_| {
            Err(hoardfs_core::HoardError::Backend(
                "FITS decode panicked (malformed file?)".to_string(),
            ))
        })
    }
}

/// The preview and thumbnail a FITS upload gets by default, of the frame
/// cut to `crop` (`crate::crop`).
///
/// HoardFS hands a generator the bytes and nothing about the image they
/// belong to, so the generator itself always draws the whole frame: that
/// is right when a file arrives, which is before anyone can have cropped
/// it. The places that draw an image known to be cropped call this
/// instead (the crop route, and the owner's read of an image whose
/// renditions are missing). The file is read and stretched once for both.
pub fn render_default(
    source: &[u8],
    crop: Option<CropRect>,
) -> Result<(VariantOutput, VariantOutput), String> {
    let generator = FitsVariantGenerator::new();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let img = generator.stretched(source, crop)?;
        let (preview_dim, preview_quality) = sizes(&Quality::Preview).expect("a preview is made");
        let (thumb_dim, thumb_quality) = sizes(&Quality::Thumbnail).expect("a thumbnail is made");
        Ok((
            encode(&img, preview_dim, preview_quality)?,
            encode(&img, thumb_dim, thumb_quality)?,
        ))
    }))
    .map_err(|_| "FITS decode panicked (malformed file?)".to_string())?
    .map_err(|e: hoardfs_core::HoardError| e.to_string())
}

/// Longest side and JPEG quality of a rendition; `None` for a quality
/// that is not made from a FITS file.
pub(crate) fn sizes(quality: &Quality) -> Option<(u32, u8)> {
    match quality {
        Quality::Thumbnail => Some((256, 70)),
        Quality::Preview => Some((1920, 85)),
        Quality::Full => Some((4096, 90)),
        _ => None,
    }
}

/// `img` no larger than `max_dim` a side, as a JPEG.
pub(crate) fn encode(
    img: &image::RgbImage,
    max_dim: u32,
    jpeg_quality: u8,
) -> HoardResult<VariantOutput> {
    let (width, height) = (img.width(), img.height());

    // Resize if needed
    let (out_w, out_h) = if width > max_dim || height > max_dim {
        let scale = max_dim as f64 / (width.max(height) as f64);
        (
            (width as f64 * scale) as u32,
            (height as f64 * scale) as u32,
        )
    } else {
        (width, height)
    };

    let resized = if out_w != width || out_h != height {
        image::imageops::resize(img, out_w, out_h, image::imageops::FilterType::Lanczos3)
    } else {
        image::imageops::resize(img, out_w, out_h, image::imageops::FilterType::Nearest)
    };

    // Encode as JPEG
    let mut buf = Cursor::new(Vec::new());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, jpeg_quality);
    encoder
        .encode(
            resized.as_raw(),
            out_w,
            out_h,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| hoardfs_core::HoardError::Backend(format!("JPEG encode: {}", e)))?;

    Ok(VariantOutput {
        data: buf.into_inner(),
        content_type: "image/jpeg".to_string(),
        width: out_w,
        height: out_h,
        metadata: None,
    })
}

impl FitsVariantGenerator {
    fn generate_sync(
        &self,
        source: &[u8],
        quality: &Quality,
        crop: Option<CropRect>,
    ) -> HoardResult<Option<VariantOutput>> {
        // Only Thumbnail, Preview and Full are made
        let Some((max_dim, jpeg_quality)) = sizes(quality) else {
            return Ok(None);
        };
        let img = self.stretched(source, crop)?;
        Ok(Some(encode(&img, max_dim, jpeg_quality)?))
    }

    /// The file read, cut to `crop` and stretched, as 8-bit RGB.
    fn stretched(&self, source: &[u8], crop: Option<CropRect>) -> HoardResult<image::RgbImage> {
        // The FITS reader only works from file paths, so write to a temp file
        let tmp = std::env::temp_dir().join(format!("astra_fits_{}.fits", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, source)
            .map_err(|e| hoardfs_core::HoardError::Backend(format!("Temp write: {}", e)))?;
        let result = read_fits(&tmp);
        let _ = std::fs::remove_file(&tmp);
        let data =
            result.map_err(|e| hoardfs_core::HoardError::Backend(format!("FITS parse: {}", e)))?;
        let data = crate::crop::cut(data, crop).map_err(hoardfs_core::HoardError::Backend)?;

        // Normalize + MTF stretch (no autocrop for variants, matching the
        // pre-processinator behavior)
        let stretched = stretch(
            data,
            &StretchOptions {
                algorithm: StretchAlgorithm::Mtf {
                    bg_percent: self.params.bg_percent,
                    sigma: self.params.sigma,
                    linked: true,
                },
                shoulder: None,
                autocrop: false,
                pre_normalized: false,
            },
        );

        // Mono comes back as Luma8; variants are always RGB JPEGs
        Ok(to_dynamic_image(&stretched).to_rgb8())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HoardFS calls generators under the volume lock: a reader panic
    /// must come back as a failed rendition, not unwind through it.
    #[tokio::test]
    async fn a_header_the_reader_panics_on_is_an_error_not_a_panic() {
        let bad = crate::daemon::upload::tests::malformed_fits();
        let result = FitsVariantGenerator::new()
            .generate(&bad, "image/fits", &Quality::Preview)
            .await;
        assert!(result.is_err(), "malformed FITS must not render");
    }
}

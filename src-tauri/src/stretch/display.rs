//! Binary payload for the WebGL live-stretch preview.
//!
//! The payload is processinator's display payload, version 2
//! (`processinator::build_display_payload`, `src/display.rs` there): the
//! pre-stretch pixel data (processinator `prepare`: normalize + gradient
//! removal + renormalize) block-averaged down to a texture-friendly size,
//! and statistics and a histogram for **every** channel, computed at full
//! resolution, so the browser can solve a linked stretch or stretch each
//! channel on its own without another Rust round-trip. The browser side is
//! the stretchinator library (`parseDisplayPayload`).
//!
//! Until 2026-12-18 this module built its own version 1 payload, which
//! carried statistics and a histogram for one reference channel only; that
//! is why the preview could only do a linked stretch.

use std::path::Path;

use processinator::{
    build_display_payload, build_display_payload_named, prepare_with_bounds, read_fits,
    DisplayPayloadOptions, NamedPlane, PixelFormat,
};

use crate::crop::CropRect;

use super::StretchParams;

/// Histogram resolution. The linked solver in the browser reads the
/// reference channel's histogram at this resolution; processinator's display
/// tests pin the two against each other at the same number.
const HIST_BINS: usize = 1 << 16;

/// The payload version this module produces. Anything that caches a payload
/// (the daemon's ETag) must key on it.
pub const PAYLOAD_VERSION: u32 = processinator::display::DISPLAY_PAYLOAD_VERSION;

/// Build the live-stretch payload for a FITS file.
///
/// `params` selects the pre-stretch pipeline stages (gradient removal,
/// colour calibration, autocrop) and the colour sliders' starting values in the header; its
/// bg/sigma are irrelevant here since the stretch itself happens in the
/// shader. `max_dim` caps the longer pixel-block edge.
///
/// `crop` is the owner's crop of the image (`crate::crop`): the frame is
/// cut to it before the pre-stretch stages, exactly as Apply does
/// (`processing::render_jpegs`), so the payload's size, statistics and
/// histograms are those of the cropped frame.
pub fn build_stretch_payload(
    fits_path: &Path,
    params: &StretchParams,
    max_dim: u32,
    crop: Option<CropRect>,
) -> Result<Vec<u8>, String> {
    let start = std::time::Instant::now();
    // What processinator's `build_display_payload_from_fits` does, with
    // the crop between the read and the rest
    let image = read_fits(fits_path).map_err(|e| e.to_string())?;
    let image = crate::crop::cut(image, crop)?;
    // The steps before the stretch, in the order a recipe runs them
    // (`processinator::prepare_recipe`): gradient removal, then colour
    // calibration over the same interior
    let (mut prepared, bounds) = prepare_with_bounds(image, &params.to_pipeline_config());
    if params.color_calibration {
        processinator::color_calibrate(&mut prepared, bounds);
    }
    let payload = build_display_payload(
        &prepared,
        &DisplayPayloadOptions {
            max_dim: max_dim.max(1) as usize,
            hist_bins: HIST_BINS,
            pixel_format: PixelFormat::F32,
            green_removal: params.green_removal,
            saturation: params.saturation,
        },
    );
    log::info!(
        "stretch-data: {} bytes (max_dim {max_dim}) in {:?}",
        payload.len(),
        start.elapsed()
    );
    Ok(payload)
}

/// Build the live-stretch payload for the planes of a composite image:
/// the same layout, with the planes named by their channel (`channelIds`
/// in the header) so the editor can colour each filter.
///
/// The planes are sent as a render mixes them (each normalised on its own
/// range, lined up and prepared by `composite::store::load_planes`), so
/// what the editor shows is what "Apply" will produce. `green_removal` and `saturation` are the
/// starting values the header suggests.
pub fn build_composite_payload(
    planes: &[crate::composite::render::ChannelPlane],
    green_removal: f64,
    saturation: f64,
    max_dim: u32,
) -> Result<Vec<u8>, String> {
    let start = std::time::Instant::now();
    let first = planes.first().ok_or("a composite needs a plane")?;
    let named: Vec<NamedPlane<'_>> = planes
        .iter()
        .map(|p| NamedPlane {
            id: &p.channel,
            data: &p.data,
        })
        .collect();
    let payload = build_display_payload_named(
        &named,
        first.width,
        first.height,
        &DisplayPayloadOptions {
            max_dim: max_dim.max(1) as usize,
            hist_bins: HIST_BINS,
            pixel_format: PixelFormat::F32,
            green_removal,
            saturation,
        },
    )?;
    log::info!(
        "stretch-data: composite of {} planes, {} bytes (max_dim {max_dim}) in {:?}",
        planes.len(),
        payload.len(),
        start.elapsed()
    );
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use processinator::{make_test_image, write_fits, SyntheticParams};

    fn payload_for(rgb: bool, max_dim: u32) -> Vec<u8> {
        let field = make_test_image(&SyntheticParams {
            rgb,
            seed: 42,
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.fits");
        write_fits(&field.data, &path).unwrap();
        build_stretch_payload(&path, &StretchParams::default(), max_dim, None).unwrap()
    }

    fn parse(payload: &[u8]) -> (serde_json::Value, usize) {
        let header_len = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
        assert_eq!(header_len % 4, 0, "header must be 4-byte aligned");
        let header: serde_json::Value =
            serde_json::from_slice(&payload[4..4 + header_len]).unwrap();
        (header, 4 + header_len)
    }

    #[test]
    fn rgb_payload_roundtrips() {
        let payload = payload_for(true, 4096);
        let (header, body_off) = parse(&payload);

        assert_eq!(header["version"], 2);
        assert_eq!(header["pixelFormat"], "f32");
        assert_eq!(header["channels"], 3);
        assert_eq!(header["histBins"], HIST_BINS);
        assert_eq!(header["refChannel"], 1);
        assert_eq!(header["stats"].as_array().unwrap().len(), 3);
        // The linked solver's statistics: one per channel for colour
        assert_eq!(header["linkedStats"].as_array().unwrap().len(), 3);
        assert!(header["stats"][0]["median"].as_f64().unwrap() > 0.0);
        // Pins processinator's PipelineConfig::default() SCNR strength —
        // halved to 0.5 there (full strength tinted skies magenta)
        assert_eq!(header["greenRemoval"], 0.5);
        assert_eq!(header["saturation"], 1.25);

        let w = header["width"].as_u64().unwrap() as usize;
        let h = header["height"].as_u64().unwrap() as usize;
        assert_eq!(header["fullWidth"], w as u64); // no downsample at 4096
        let expected = body_off + HIST_BINS * 4 * 3 + w * h * 3 * 4;
        assert_eq!(payload.len(), expected);

        // One histogram per channel, each counting the positive pixels of
        // that full-res channel
        for c in 0..3 {
            let at = body_off + c * HIST_BINS * 4;
            let hist_total: u64 = payload[at..at + HIST_BINS * 4]
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes(c.try_into().unwrap()) as u64)
                .sum();
            assert!(hist_total > 0 && hist_total <= (w * h) as u64);
        }

        // Pixel block is [0, 1] floats
        let px_off = body_off + HIST_BINS * 4 * 3;
        for c in payload[px_off..px_off + 64].chunks_exact(4) {
            let v = f32::from_le_bytes(c.try_into().unwrap());
            assert!((0.0..=1.0).contains(&v), "pixel out of range: {v}");
        }
    }

    #[test]
    fn mono_payload_has_one_histogram_and_no_linked_stats() {
        let payload = payload_for(false, 4096);
        let (header, body_off) = parse(&payload);

        assert_eq!(header["channels"], 1);
        assert_eq!(header["histBins"], HIST_BINS);
        assert_eq!(header["stats"].as_array().unwrap().len(), 1);
        assert!(header["linkedStats"].as_array().unwrap().is_empty());
        let w = header["width"].as_u64().unwrap() as usize;
        let h = header["height"].as_u64().unwrap() as usize;
        assert_eq!(payload.len(), body_off + HIST_BINS * 4 + w * h * 4);
    }

    #[test]
    fn downsample_caps_dimensions() {
        let payload = payload_for(true, 64);
        let (header, _) = parse(&payload);
        let w = header["width"].as_u64().unwrap();
        let h = header["height"].as_u64().unwrap();
        assert!(w <= 64 && h <= 64);
        assert!(header["fullWidth"].as_u64().unwrap() > w);
        // Stats stay full-res: unchanged vs the 4096 payload
        let (full_header, _) = parse(&payload_for(true, 4096));
        assert_eq!(header["stats"], full_header["stats"]);
        assert_eq!(header["linkedStats"], full_header["linkedStats"]);
    }
}

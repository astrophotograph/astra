//! Rendering a composite: N mono planes through a view into one colour
//! picture.
//!
//! The mix itself is `processinator::apply_view`, the same arithmetic as
//! stretchinator's WebGL renderer (the two are pinned together by shared
//! fixtures), so what is rendered here at full resolution is what the
//! browser editor draws from a downsampled copy. This module only gets the
//! planes into the shape that function wants. No database, no HTTP, no
//! storage.

use std::path::Path;

use processinator::{
    apply_view, image_planes, mtf_display_solution_with, normalize, read_fits, to_dynamic_image,
    ChannelStretch, Image, ShadowRule, View, ViewPlane,
};

use crate::processing::{encode_jpeg, Jpeg};

/// One channel's pixels: linear, normalised to 0..1, row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelPlane {
    /// Channel id, matching a channel of the view (`H`, `O`, `S`, `R`, …).
    pub channel: String,
    pub width: usize,
    pub height: usize,
    pub data: Vec<f64>,
}

/// Read one plane of a FITS file as a channel.
///
/// `source_plane` is `L` for the single plane of a mono file, or `R` / `G`
/// / `B` for one plane of a colour file. The plane is normalised to 0..1
/// on its own range (percentiles 0.1 and 99.99), exactly as the
/// single-image pipeline does before it stretches, so the statistics an
/// auto stretch sees are those a plain image of this plane would have.
pub fn load_plane(
    fits_path: &Path,
    source_plane: &str,
    channel: &str,
) -> Result<ChannelPlane, String> {
    let image = read_fits(fits_path).map_err(|e| format!("FITS read: {e}"))?;
    let (width, height) = (image.width(), image.height());
    let index = match (source_plane, image.is_color()) {
        ("L", false) => 0,
        ("R", true) => 0,
        ("G", true) => 1,
        ("B", true) => 2,
        ("L", true) => return Err("plane L asked of a colour file".to_string()),
        ("R" | "G" | "B", false) => {
            return Err(format!("plane {source_plane} asked of a mono file"))
        }
        (other, _) => return Err(format!("unknown source plane {other}")),
    };
    let data = image.into_channels().swap_remove(index);
    let mut plane = Image::new_mono(width, height, data);
    normalize(&mut plane, (0, 0, 0, 0), false);
    let data = plane.into_channels().swap_remove(0);
    Ok(ChannelPlane {
        channel: channel.to_string(),
        width,
        height,
        data,
    })
}

/// Sigma of the linked stretch's shadow point: the single-image default.
fn linked_sigma() -> f64 {
    crate::stretch::StretchParams::default().sigma
}

/// Render `view` over `planes` into an RGB image in 0..1.
///
/// Takes the planes by value: a full-size plane is hundreds of megabytes
/// and the linked case needs them as one image, so they are moved, not
/// copied.
///
/// A linked view over exactly the planes R, G and B gets one stretch for
/// all three, solved as the single-image pipeline solves it for a colour
/// image. Every other view stretches each channel by its own settings
/// (`linked` on a set of filters has nothing to share a balance with).
pub fn render(planes: Vec<ChannelPlane>, view: &View) -> Result<Image, String> {
    let first = planes
        .first()
        .ok_or("a composite needs at least one plane")?;
    let (width, height) = (first.width, first.height);
    if width == 0 || height == 0 {
        return Err("a plane has no pixels".to_string());
    }
    for plane in &planes {
        if (plane.width, plane.height) != (width, height) {
            return Err(format!(
                "channel {} is {}x{}, channel {} is {}x{}: planes must be the same size",
                first.channel, width, height, plane.channel, plane.width, plane.height
            ));
        }
        if plane.data.len() != width * height {
            return Err(format!(
                "channel {} holds {} samples, not {}x{}",
                plane.channel,
                plane.data.len(),
                width,
                height
            ));
        }
    }
    let drawn = view
        .channels
        .iter()
        .filter(|c| c.enabled)
        .any(|c| planes.iter().any(|p| p.channel == c.id));
    if !drawn {
        return Err("no enabled channel of the view has a plane".to_string());
    }

    let is_rgb = planes.len() == 3
        && ["R", "G", "B"]
            .iter()
            .all(|id| planes.iter().any(|p| p.channel == *id));
    if view.linked && is_rgb {
        let mut planes = planes;
        let mut take = |id: &str| {
            let at = planes
                .iter()
                .position(|p| p.channel == id)
                .expect("checked");
            planes.swap_remove(at).data
        };
        let image = Image::new_rgb(width, height, [take("R"), take("G"), take("B")]);
        let solution = mtf_display_solution_with(
            &image,
            view.background,
            linked_sigma(),
            ShadowRule::default(),
        );
        let mut view_planes = image_planes(&image);
        for (c, plane) in view_planes.iter_mut().enumerate() {
            let black = solution.shadows[c.min(solution.shadows.len() - 1)];
            plane.stretch = Some(ChannelStretch {
                black,
                white: black + 1.0 / solution.scale,
                mid: solution.midtone,
                // The view's own, when it has one
                shoulder: None,
            });
        }
        return Ok(apply_view(&view_planes, width, height, view));
    }

    let view_planes: Vec<ViewPlane<'_>> = planes
        .iter()
        .map(|p| ViewPlane::new(&p.channel, &p.data))
        .collect();
    Ok(apply_view(&view_planes, width, height, view))
}

/// [`render`] into the preview (long edge 1920) and thumbnail (256) JPEGs
/// an image's variants hold. Each is `(bytes, (width, height))`.
pub fn render_jpegs(planes: Vec<ChannelPlane>, view: &View) -> Result<(Jpeg, Jpeg), String> {
    let image = render(planes, view)?;
    let rgb = to_dynamic_image(&image).to_rgb8();
    // The f64 planes are ~8x the u8 copy; release them before encoding.
    drop(image);
    let preview = encode_jpeg(&rgb, 1920, 85)?;
    let thumbnail = encode_jpeg(&rgb, 256, 70)?;
    Ok((preview, thumbnail))
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// A plane of sky noise around `sky` with one bright square whose top
    /// left corner is at (`at`, `at`): enough structure for an auto
    /// stretch to have statistics. `seed` makes planes differ.
    pub fn sky_plane(channel: &str, size: usize, sky: f64, at: usize, seed: u64) -> ChannelPlane {
        plane_with(channel, size, sky, 0.02, at, 0.9, seed)
    }

    /// [`sky_plane`] with the noise width and the square's level chosen.
    pub fn plane_with(
        channel: &str,
        size: usize,
        sky: f64,
        noise_width: f64,
        at: usize,
        square: f64,
        seed: u64,
    ) -> ChannelPlane {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut noise = || {
            // xorshift: small, deterministic, no dependency
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        let mut data: Vec<f64> = (0..size * size)
            .map(|_| sky + noise_width * noise())
            .collect();
        for y in at..(at + 4).min(size) {
            for x in at..(at + 4).min(size) {
                data[y * size + x] = square;
            }
        }
        ChannelPlane {
            channel: channel.to_string(),
            width: size,
            height: size,
            data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{plane_with, sky_plane};
    use super::*;
    use crate::composite::palette::{default_view, Palette};

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn pixel(image: &Image, x: usize, y: usize) -> [f64; 3] {
        [image.get(x, y, 0), image.get(x, y, 1), image.get(x, y, 2)]
    }

    /// Three planes, each bright in its own square: S at 4, H at 12, O at 20.
    fn sho_planes() -> Vec<ChannelPlane> {
        vec![
            sky_plane("H", 32, 0.10, 12, 1),
            sky_plane("O", 32, 0.05, 20, 2),
            sky_plane("S", 32, 0.07, 4, 3),
        ]
    }

    #[test]
    fn sho_puts_each_filter_in_its_colour() {
        let view = default_view(&ids(&["H", "O", "S"]), Palette::Sho);
        let image = render(sho_planes(), &view).unwrap();
        assert_eq!((image.width(), image.height()), (32, 32));
        assert_eq!(image.num_channels(), 3);

        let [r, g, b] = pixel(&image, 5, 5); // bright in S only
        assert!(
            r > 0.9 && r > g + 0.4 && r > b + 0.4,
            "S square {r} {g} {b}"
        );
        let [r, g, b] = pixel(&image, 13, 13); // bright in H only
        assert!(g > r + 0.2 && g > b + 0.2, "H square {r} {g} {b}");
        let [r, g, b] = pixel(&image, 21, 21); // bright in O only
        assert!(
            b > 0.9 && b > r + 0.4 && b > g + 0.4,
            "O square {r} {g} {b}"
        );
    }

    #[test]
    fn each_filter_is_stretched_on_its_own_so_the_sky_is_neutral() {
        // The three skies sit at different levels (0.10, 0.05, 0.07); the
        // auto stretch lands each at the view's background.
        let view = default_view(&ids(&["H", "O", "S"]), Palette::Sho);
        let image = render(sho_planes(), &view).unwrap();
        let mean = |c: usize| {
            // rows 26.. hold no bright square
            let rows = 26..32;
            let n = (rows.len() * 32) as f64;
            rows.flat_map(|y| (0..32).map(move |x| (x, y)))
                .map(|(x, y)| image.get(x, y, c))
                .sum::<f64>()
                / n
        };
        let (r, g, b) = (mean(0), mean(1), mean(2));
        for (name, v) in [("r", r), ("g", g), ("b", b)] {
            assert!((v - view.background).abs() < 0.06, "{name} sky at {v}");
        }
        assert!((r - g).abs() < 0.05 && (g - b).abs() < 0.05, "{r} {g} {b}");
    }

    #[test]
    fn hoo_shows_oxygen_as_cyan() {
        let view = default_view(&ids(&["H", "O"]), Palette::Hoo);
        let planes = vec![
            sky_plane("H", 32, 0.10, 12, 1),
            sky_plane("O", 32, 0.05, 20, 2),
        ];
        let image = render(planes, &view).unwrap();
        let [r, g, b] = pixel(&image, 21, 21); // bright in O only
        assert!(g > 0.9 && b > 0.9 && r < 0.5, "O square {r} {g} {b}");
        assert!((g - b).abs() < 1e-9);
        let [r, g, b] = pixel(&image, 13, 13); // bright in H only
        assert!(r > 0.9 && g < 0.5 && b < 0.5, "H square {r} {g} {b}");
    }

    #[test]
    fn a_view_with_set_numbers_is_applied_as_written() {
        // Not auto: black 0, white 1, mid 0.5 is the identity transfer, so
        // the output is the plane times the channel colour.
        let mut view = default_view(&ids(&["H", "O"]), Palette::Hoo);
        for channel in &mut view.channels {
            channel.auto = false;
        }
        let flat = |channel: &str, value: f64| ChannelPlane {
            channel: channel.to_string(),
            width: 2,
            height: 2,
            data: vec![value; 4],
        };
        let image = render(vec![flat("H", 0.5), flat("O", 0.25)], &view).unwrap();
        let [r, g, b] = pixel(&image, 0, 0);
        assert!((r - 0.5).abs() < 1e-3 && (g - 0.25).abs() < 1e-3 && (b - 0.25).abs() < 1e-3);
    }

    #[test]
    fn linked_rgb_planes_share_one_stretch() {
        // The same faint feature (0.05 above the sky) in R, G and B, but R
        // is a much quieter plane. One shared stretch keeps the feature
        // neutral. Stretching each plane on its own statistics pulls the
        // quiet one up harder and the feature turns red: the colour
        // balance of the stack is gone.
        let planes = || {
            vec![
                plane_with("B", 32, 0.10, 0.04, 4, 0.15, 1),
                plane_with("R", 32, 0.10, 0.01, 4, 0.15, 2),
                plane_with("G", 32, 0.10, 0.04, 4, 0.15, 3),
            ]
        };
        let linked = default_view(&ids(&["R", "G", "B"]), Palette::Rgb);
        assert!(linked.linked);
        let [r, g, b] = pixel(&render(planes(), &linked).unwrap(), 5, 5);
        assert!(
            (r - g).abs() < 0.02 && (g - b).abs() < 0.02,
            "linked feature is not neutral: {r} {g} {b}"
        );
        assert!(r > 0.3, "linked feature was not lifted: {r}");

        let mut unlinked = linked.clone();
        unlinked.linked = false;
        let [r, g, _] = pixel(&render(planes(), &unlinked).unwrap(), 5, 5);
        assert!(r > g + 0.1, "per-channel feature is not red: {r} {g}");
    }

    #[test]
    fn linked_means_nothing_for_a_set_of_filters() {
        // `linked` on H and O has no shared balance to keep: the channels
        // are stretched on their own, as if it were off.
        let planes = || {
            vec![
                sky_plane("H", 32, 0.10, 12, 1),
                sky_plane("O", 32, 0.05, 20, 2),
            ]
        };
        let view = default_view(&ids(&["H", "O"]), Palette::Hoo);
        let mut linked = view.clone();
        linked.linked = true;
        assert_eq!(
            render(planes(), &linked).unwrap(),
            render(planes(), &view).unwrap()
        );
    }

    #[test]
    fn mismatched_or_missing_planes_are_errors_not_panics() {
        let view = default_view(&ids(&["H", "O"]), Palette::Hoo);
        let err = render(
            vec![sky_plane("H", 32, 0.1, 4, 1), sky_plane("O", 16, 0.1, 4, 2)],
            &view,
        )
        .unwrap_err();
        assert!(err.contains("same size"), "{err}");

        assert!(render(vec![], &view).is_err());

        // Planes the view does not draw.
        let err = render(vec![sky_plane("S", 8, 0.1, 2, 1)], &view).unwrap_err();
        assert!(err.contains("no enabled channel"), "{err}");

        // A plane whose buffer does not match its stated size.
        let mut short = sky_plane("H", 8, 0.1, 2, 1);
        short.data.truncate(10);
        assert!(render(vec![short], &view).is_err());
    }

    #[test]
    fn jpegs_come_out_at_preview_and_thumbnail_size() {
        let view = default_view(&ids(&["H", "O", "S"]), Palette::Sho);
        let planes = vec![
            sky_plane("H", 400, 0.10, 100, 1),
            sky_plane("O", 400, 0.05, 200, 2),
            sky_plane("S", 400, 0.07, 300, 3),
        ];
        let ((preview, preview_dims), (thumb, thumb_dims)) = render_jpegs(planes, &view).unwrap();
        assert_eq!(preview_dims, (400, 400));
        assert_eq!(thumb_dims, (256, 256));
        for bytes in [&preview, &thumb] {
            assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF], "not a JPEG");
        }
    }

    /// Render real files, to look at a palette's default on actual data:
    ///
    /// ```text
    /// ASTRA_COMPOSITE_SAMPLE='H=/path/x-H.fits,O=/path/x-O.fits,S=/path/x-S.fits' \
    /// ASTRA_COMPOSITE_OUT=/tmp/out cargo test --release real_files -- --ignored --nocapture
    /// ```
    ///
    /// A channel written `R=/path/file.fits@R` takes that plane of a
    /// colour file. `ASTRA_COMPOSITE_PALETTE` (sho, hoo, …) overrides the
    /// default palette; `ASTRA_COMPOSITE_GREEN`, `_BACKGROUND` and
    /// `_SATURATION` override those numbers of the view. Writes
    /// `preview.jpg` and `thumbnail.jpg`.
    #[test]
    #[ignore = "needs ASTRA_COMPOSITE_SAMPLE; a manual look at real data"]
    fn real_files() {
        let sample = std::env::var("ASTRA_COMPOSITE_SAMPLE").expect("ASTRA_COMPOSITE_SAMPLE");
        let out = std::path::PathBuf::from(
            std::env::var("ASTRA_COMPOSITE_OUT").expect("ASTRA_COMPOSITE_OUT"),
        );
        let started = std::time::Instant::now();
        let planes: Vec<ChannelPlane> = sample
            .split(',')
            .map(|entry| {
                let (channel, rest) = entry.split_once('=').expect("CHANNEL=path");
                let (path, plane) = rest.rsplit_once('@').unwrap_or((rest, "L"));
                load_plane(Path::new(path), plane, channel).expect("plane loads")
            })
            .collect();
        let channels: Vec<String> = planes.iter().map(|p| p.channel.clone()).collect();
        let palette = match std::env::var("ASTRA_COMPOSITE_PALETTE") {
            Ok(name) => serde_json::from_value(serde_json::Value::String(name)).expect("palette"),
            Err(_) => crate::composite::palette::default_palette(&channels),
        };
        let mut view = default_view(&channels, palette);
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok());
        if let Some(v) = number("ASTRA_COMPOSITE_GREEN") {
            view.green_removal = v;
        }
        if let Some(v) = number("ASTRA_COMPOSITE_BACKGROUND") {
            view.background = v;
        }
        if let Some(v) = number("ASTRA_COMPOSITE_SATURATION") {
            view.saturation = v;
        }
        println!("loaded {} planes in {:?}", planes.len(), started.elapsed());
        // Lined up and cropped as `store` does it: against H, else the first
        let mut planes = planes;
        {
            use crate::composite::align;
            let anchor = channels.iter().position(|c| c == "H").unwrap_or(0);
            let reference = planes[anchor].clone();
            let transforms: Vec<_> = planes
                .iter()
                .enumerate()
                .map(|(index, plane)| {
                    if index == anchor {
                        Default::default()
                    } else {
                        align::measure(&reference, plane)
                    }
                })
                .collect();
            let area = align::common_area(reference.width, reference.height, &transforms);
            println!("transforms {transforms:?}, crop {area:?}");
            for (plane, transform) in planes.iter_mut().zip(&transforms) {
                align::apply(plane, *transform);
                if let Some(area) = area {
                    align::crop(plane, area).unwrap();
                }
            }
        }
        // ASTRA_COMPOSITE_PREP: JSON steps run on every channel first
        if let Ok(steps) = std::env::var("ASTRA_COMPOSITE_PREP") {
            let steps: Vec<processinator::Step> = serde_json::from_str(&steps).expect("steps");
            let prep: crate::composite::prep::Prep = channels
                .iter()
                .map(|c| (c.clone(), steps.clone()))
                .collect();
            crate::composite::prep::check(&prep, &channels).expect("prep");
            for plane in &mut planes {
                let each = std::time::Instant::now();
                crate::composite::prep::apply(plane, &prep);
                println!("prepared {} in {:?}", plane.channel, each.elapsed());
            }
        }
        let ((preview, dims), (thumbnail, _)) = render_jpegs(planes, &view).unwrap();
        println!("{palette:?} {dims:?} in {:?} total", started.elapsed());
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("preview.jpg"), preview).unwrap();
        std::fs::write(out.join("thumbnail.jpg"), thumbnail).unwrap();
    }

    #[test]
    fn load_plane_reads_and_normalises_a_mono_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.fits");
        // Raw counts well outside 0..1.
        let data: Vec<f64> = (0..64 * 64)
            .map(|i| 500.0 + (i % 97) as f64 * 40.0)
            .collect();
        processinator::write_fits(&Image::new_mono(64, 64, data), &path).unwrap();

        let plane = load_plane(&path, "L", "H").unwrap();
        assert_eq!(
            (plane.channel.as_str(), plane.width, plane.height),
            ("H", 64, 64)
        );
        assert_eq!(plane.data.len(), 64 * 64);
        let (min, max) = plane
            .data
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        assert!(
            min >= 0.0 && max <= 1.0 && max > 0.9 && min < 0.1,
            "{min}..{max}"
        );

        let err = load_plane(&path, "R", "R").unwrap_err();
        assert!(err.contains("mono"), "{err}");
        assert!(load_plane(&path, "X", "H").is_err());
        assert!(load_plane(&dir.path().join("absent.fits"), "L", "H").is_err());
    }

    #[test]
    fn load_plane_takes_one_plane_of_a_colour_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rgb.fits");
        let ramp = |scale: f64| -> Vec<f64> { (0..16 * 16).map(|i| i as f64 * scale).collect() };
        let flat: Vec<f64> = vec![7.0; 16 * 16];
        processinator::write_fits(&Image::new_rgb(16, 16, [ramp(1.0), flat, ramp(2.0)]), &path)
            .unwrap();

        // G is flat: no range, so it normalises to zero. R and B are ramps.
        let g = load_plane(&path, "G", "G").unwrap();
        assert!(g.data.iter().all(|v| *v == 0.0));
        let r = load_plane(&path, "R", "R").unwrap();
        assert!(r.data[255] > 0.9 && r.data[0] < 0.1);
        assert!(load_plane(&path, "L", "L").unwrap_err().contains("colour"));
    }
}

//! Which files count as uploadable — the desktop auto-importer's stacked
//! frame heuristics (ASI Air, SharpCap, Seestar layouts), so a watched
//! folder uploads the same set the desktop would have imported.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

const IMAGE_EXTS: &[&str] = &[
    "fit", "fits", "fts", "xisf", "jpg", "jpeg", "png", "tif", "tiff",
];

/// Originals as opposed to processed rasters: what `--fits-only` keeps.
const ORIGINAL_EXTS: &[&str] = &["fit", "fits", "fts", "xisf"];

/// What a directory walk (or watch) keeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    /// Any image that is not calibration or a raw subframe, instead of
    /// only stacked frames.
    pub all: bool,
    /// Only FITS/XISF originals; JPG/PNG/TIFF are never sent, not even as
    /// renditions of a FITS beside them.
    pub fits_only: bool,
}

fn ext_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn lower_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn lower_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

pub fn is_image(path: &Path) -> bool {
    IMAGE_EXTS.contains(&ext_of(path).as_str())
}

/// A FITS or XISF file: an original rather than a processed raster.
pub fn is_original(path: &Path) -> bool {
    ORIGINAL_EXTS.contains(&ext_of(path).as_str())
}

/// Dark/flat/bias frames and masters, by name or directory.
pub fn is_calibration(path: &Path) -> bool {
    let p = lower_path(path);
    let n = lower_name(path);
    p.contains("/dark/")
        || p.contains("/flat/")
        || p.contains("/bias/")
        || p.contains("/darks/")
        || p.contains("/flats/")
        || n.starts_with("dark_")
        || n.starts_with("flat_")
        || n.starts_with("bias_")
        || n.starts_with("master_")
}

/// Raw light subframes: ASI Air `Light_*.fit` under `/Light/`, SharpCap
/// `frame_*` under `/rawframes/`, Seestar `*_sub/` folders.
pub fn is_subframe(path: &Path) -> bool {
    let p = lower_path(path);
    let n = lower_name(path);
    (n.starts_with("light_")
        || n.starts_with("frame_")
        || p.contains("/rawframes/")
        || p.contains("_sub/"))
        && !is_stacked(path)
}

/// Stacked output: in a `Stacked/` directory, or `Stack_`/`Stacked_`
/// prefixed, or "stacked" anywhere in the name, or a N.I.N.A. / PINS live
/// stack (`LiveStack/…/<target>-<filter>.fits`; the frames it is fed from
/// sit in `LiveStack/temp/` and are not stacks). Seestar thumbnails
/// (`*_thn.jpg`) are never stacked images.
pub fn is_stacked(path: &Path) -> bool {
    let p = lower_path(path);
    let n = lower_name(path);
    if !is_image(path) || n.ends_with("_thn.jpg") || is_calibration(path) {
        return false;
    }
    p.contains("/stacked/")
        || n.starts_with("stack_")
        || n.starts_with("stacked")
        || n.contains("stacked")
        || n.contains("_stack.")
        || is_live_stack(&p)
}

/// `p` is a lowercased, `/`-separated path under a `LiveStack/` directory
/// other than its `temp/` working area.
fn is_live_stack(p: &str) -> bool {
    match p.rfind("/livestack/") {
        Some(at) => !p[at + "/livestack/".len()..].starts_with("temp/"),
        None => false,
    }
}

/// What a directory walk keeps: stacked frames, or with `all` any image
/// that is not calibration or a raw subframe; with `fits_only`, originals
/// only.
pub fn wanted(path: &Path, filter: Filter) -> bool {
    if !is_image(path) || is_calibration(path) || lower_name(path).ends_with("_thn.jpg") {
        return false;
    }
    if filter.fits_only && !is_original(path) {
        return false;
    }
    if filter.all {
        !is_subframe(path)
    } else {
        is_stacked(path)
    }
}

/// Explicit files are taken as given (except that `--fits-only` still
/// drops rasters, with a note); directories are walked (one level, or
/// fully with `recursive`) and filtered through [`wanted`].
pub fn expand(paths: &[PathBuf], recursive: bool, filter: Filter) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for path in paths {
        if path.is_file() {
            if filter.fits_only && !is_original(path) {
                eprintln!("skipping {} (--fits-only)", path.display());
                continue;
            }
            out.push(path.clone());
        } else if path.is_dir() {
            out.extend(walk(path, recursive, filter)?);
        } else {
            bail!("{} does not exist", path.display());
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub fn walk(dir: &Path, recursive: bool, filter: Filter) -> Result<Vec<PathBuf>> {
    let depth = if recursive { usize::MAX } else { 1 };
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(dir)
        .max_depth(depth)
        .follow_links(true)
    {
        let entry = entry.with_context(|| format!("walking {}", dir.display()))?;
        if entry.file_type().is_file() && wanted(entry.path(), filter) {
            out.push(entry.into_path());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    const STACKED: Filter = Filter { all: false, fits_only: false };
    const ALL: Filter = Filter { all: true, fits_only: false };
    const FITS: Filter = Filter { all: false, fits_only: true };

    #[test]
    fn stacked_layouts() {
        assert!(is_stacked(&p(
            "/asiair/Autorun/Light/M42/Stacked/Stack_M42.fit"
        )));
        assert!(is_stacked(&p("/data/Stack_16bits_13frames_130s.fits")));
        assert!(is_stacked(&p(
            "/seestar/MyWorks/M 42/Stacked_120_M 42_10.0s_IRCUT_20240101.fit"
        )));
        assert!(is_stacked(&p("/seestar/MyWorks/M 42/Stacked_120_M 42.jpg")));
        assert!(is_stacked(&p("/data/M42_stacked.xisf")));
        assert!(!is_stacked(&p(
            "/seestar/MyWorks/M 42/Stacked_120_M 42_thn.jpg"
        )));
        assert!(!is_stacked(&p(
            "/asiair/Autorun/Light/M42/Light_M42_10s.fit"
        )));
        assert!(!is_stacked(&p("/data/Dark/Dark_10s.fit")));
        assert!(!is_stacked(&p("/data/notes.txt")));
    }

    #[test]
    fn live_stacks_are_stacked_but_their_working_frames_are_not() {
        assert!(is_stacked(&p("/pins/LiveStack/stacks/IC 1848-H.fits")));
        assert!(is_stacked(&p("/pins/Livestack/SH2-240-R_OSC.fits")));
        assert!(wanted(&p("/pins/LiveStack/stacks/IC 1848-H.fits"), FITS));
        // The composite is a stack too, but not an original.
        assert!(is_stacked(&p("/pins/LiveStack/stacks/IC 1848-RGB.png")));
        assert!(!wanted(&p("/pins/LiveStack/stacks/IC 1848-RGB.png"), FITS));
        // Frames being fed to the stacker, a half-written stack, raw subs.
        assert!(!is_stacked(&p(
            "/pins/LiveStack/temp/af60b71e/2026-12-17_20-11-43_H_-10.10_90.00s_Sh2-223_0068.fits"
        )));
        assert!(!is_stacked(&p("/pins/LiveStack/stacks/Sh2-223-H.fits.tmp")));
        assert!(!is_stacked(&p(
            "/pins/2026-12-17/LIGHT/2026-12-17_22-00-08_H_-9.90_90.00s_IC 444_0105.xisf"
        )));
    }

    #[test]
    fn all_mode_keeps_images_but_not_subs_or_calibration() {
        assert!(wanted(&p("/data/final_M31.tif"), ALL));
        assert!(!wanted(&p("/data/final_M31.tif"), STACKED));
        assert!(!wanted(
            &p("/asiair/Autorun/Light/M42/Light_M42_10s.fit"), ALL));
        assert!(!wanted(
            &p("/seestar/MyWorks/M 42_sub/Light_0001.fit"), ALL));
        assert!(!wanted(&p("/data/Flat/Flat_001.fit"), ALL));
        assert!(!wanted(
            &p("/seestar/MyWorks/M 42/Stacked_120_M 42_thn.jpg"), ALL));
    }

    #[test]
    fn expand_walks_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("M42/Stacked")).unwrap();
        std::fs::create_dir_all(root.join("M42/Light")).unwrap();
        std::fs::write(root.join("M42/Stacked/Stack_1.fit"), b"x").unwrap();
        std::fs::write(root.join("M42/Light/Light_1.fit"), b"x").unwrap();
        std::fs::write(root.join("Stacked_top.jpg"), b"x").unwrap();
        std::fs::write(root.join("readme.md"), b"x").unwrap();

        let shallow = expand(&[root.to_path_buf()], false, STACKED).unwrap();
        assert_eq!(shallow, vec![root.join("Stacked_top.jpg")]);

        let deep = expand(&[root.to_path_buf()], true, STACKED).unwrap();
        assert_eq!(
            deep,
            vec![
                root.join("M42/Stacked/Stack_1.fit"),
                root.join("Stacked_top.jpg")
            ]
        );

        // An explicit file is always taken, filter or not.
        let explicit = expand(&[root.join("readme.md")], false, STACKED).unwrap();
        assert_eq!(explicit, vec![root.join("readme.md")]);
        assert!(expand(&[root.join("missing")], false, STACKED).is_err());

        // --fits-only drops rasters everywhere: in walks and even when
        // named explicitly.
        let fits = expand(&[root.to_path_buf()], true, FITS).unwrap();
        assert_eq!(fits, vec![root.join("M42/Stacked/Stack_1.fit")]);
        let explicit = expand(
            &[root.join("Stacked_top.jpg"), root.join("M42/Stacked/Stack_1.fit")],
            false,
            FITS,
        )
        .unwrap();
        assert_eq!(explicit, vec![root.join("M42/Stacked/Stack_1.fit")]);
    }

    #[test]
    fn fits_only_keeps_originals_and_drops_rasters() {
        assert!(wanted(&p("/seestar/MyWorks/M 42/Stacked_120_M 42_10.0s.fit"), FITS));
        assert!(wanted(&p("/data/M42_stacked.xisf"), FITS));
        assert!(!wanted(&p("/seestar/MyWorks/M 42/Stacked_120_M 42.jpg"), FITS));
        assert!(!wanted(&p("/data/final_M31.tif"), Filter { all: true, fits_only: true }));
        assert!(wanted(&p("/data/final_M31.fits"), Filter { all: true, fits_only: true }));
        // Still only stacked frames unless --all
        assert!(!wanted(&p("/data/final_M31.fits"), FITS));
    }
}

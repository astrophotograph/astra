//! Which channel an image is, and which target it belongs to: the facts
//! that decide whether several stored images are filter stacks of one
//! thing. Pure functions over what a row already holds (filename and the
//! FITS header map in `images.metadata`); no database, no files.
//!
//! The header map comes in two forms. Uploads store raw headers as fitrs
//! prints them (`Some(CharacterString("H"))`, `Some(IntegerNumber(6224))`);
//! the desktop importer stored clean values. Both are read here.
//!
//! Naming seen in the wild (N.I.N.A. / PINS live stacks): mono stacks are
//! `<target>-<filter>.fits` with a `FILTER` card; an OSC live stack is
//! written as three plane files `<target>-R_OSC.fits`, `-G_OSC.fits`,
//! `-B_OSC.fits` with no `FILTER` card.

use crate::commands::scan::{extract_int_value, extract_string_value};

/// A header value as text, from either stored form.
fn header_text(metadata: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        let value = metadata.get(key)?;
        let text = match value {
            serde_json::Value::String(s) => extract_string_value(s)?,
            serde_json::Value::Number(n) => n.to_string(),
            _ => return None,
        };
        let text = text.trim().to_string();
        (!text.is_empty()).then_some(text)
    })
}

fn header_int(metadata: &serde_json::Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| match metadata.get(key)? {
        serde_json::Value::Number(n) => n.as_i64(),
        serde_json::Value::String(s) => extract_int_value(s).map(i64::from),
        _ => None,
    })
}

/// A numeric header (an exposure time, a frame count), from either
/// stored form.
pub fn header_number(metadata: &serde_json::Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| match metadata.get(key)? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => crate::commands::scan::extract_float_value(s)
            .or_else(|| extract_int_value(s).map(f64::from)),
        _ => None,
    })
}

/// Filename without directory and extension.
fn stem(filename: &str) -> &str {
    let name = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// A filter name as people and capture software write it → canonical
/// channel id.
fn role_of_filter(name: &str) -> Option<&'static str> {
    let key: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    Some(match key.as_str() {
        "H" | "HA" | "HALPHA" => "H",
        "O" | "O3" | "OIII" => "O",
        "S" | "S2" | "SII" => "S",
        "L" | "LUM" | "LUMINANCE" => "L",
        "R" | "RED" => "R",
        "G" | "GREEN" => "G",
        "B" | "BLUE" => "B",
        _ => return None,
    })
}

/// The plane an `…-R_OSC` style filename names.
fn osc_plane_suffix(stem: &str) -> Option<&'static str> {
    let lower = stem.to_ascii_lowercase();
    [("-r_osc", "R"), ("-g_osc", "G"), ("-b_osc", "B")]
        .into_iter()
        .find_map(|(suffix, role)| lower.ends_with(suffix).then_some(role))
}

/// The canonical channel id of an image (`H`, `O`, `S`, `L`, `R`, `G`,
/// `B`), or `None` when it is not a filter stack this feature combines (a
/// Seestar `IRCUT` / `LP` frame, an OSC image, no filter recorded).
pub fn channel_role(filename: &str, metadata: &serde_json::Value) -> Option<String> {
    if let Some(role) = osc_plane_suffix(stem(filename)) {
        return Some(role.to_string());
    }
    let filter = header_text(metadata, &["FILTER", "filter"])?;
    role_of_filter(&filter).map(str::to_string)
}

/// The filename stem with a trailing `-<filter>` or `-<plane>_OSC` removed.
fn stem_without_role(filename: &str) -> &str {
    let stem = stem(filename);
    if osc_plane_suffix(stem).is_some() {
        return &stem[..stem.len() - "-r_osc".len()];
    }
    match stem.rfind('-') {
        Some(dash) if role_of_filter(&stem[dash + 1..]).is_some() => &stem[..dash],
        _ => stem,
    }
}

/// What groups filter stacks of one target: the `OBJECT` header, else the
/// filename without its filter suffix, folded so that `SH 2-230`,
/// `SH2-230` and `sh2_230` agree.
pub fn target_key(filename: &str, metadata: &serde_json::Value) -> Option<String> {
    let name = header_text(metadata, &["OBJECT", "object_name"])
        .unwrap_or_else(|| stem_without_role(filename).to_string());
    let key: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    (!key.is_empty()).then_some(key)
}

/// A readable target name for a composite's title: the `OBJECT` header,
/// else the filename without its filter suffix.
pub fn target_name(filename: &str, metadata: &serde_json::Value) -> String {
    header_text(metadata, &["OBJECT", "object_name"])
        .unwrap_or_else(|| stem_without_role(filename).trim().to_string())
}

/// Pixel dimensions (width, height) from `NAXIS1` / `NAXIS2`.
pub fn dimensions(metadata: &serde_json::Value) -> Option<(u32, u32)> {
    let width = header_int(metadata, &["NAXIS1", "image_width"])?;
    let height = header_int(metadata, &["NAXIS2", "image_height"])?;
    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
        .filter(|(w, h)| *w > 0 && *h > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Headers as an upload stores them.
    fn raw(filter: Option<&str>, object: Option<&str>) -> serde_json::Value {
        let mut m = json!({
            "NAXIS1": "Some(IntegerNumber(6224))",
            "NAXIS2": "Some(IntegerNumber(4168))",
        });
        if let Some(f) = filter {
            m["FILTER"] = json!(format!("Some(CharacterString(\"{f}\"))"));
        }
        if let Some(o) = object {
            m["OBJECT"] = json!(format!("Some(CharacterString(\"{o}\"))"));
        }
        m
    }

    #[test]
    fn narrowband_and_broadband_filter_names_fold_to_channel_ids() {
        for (names, role) in [
            (&["H", "Ha", "HA", "H-alpha", "Halpha", "h_alpha"][..], "H"),
            (&["O", "O3", "OIII", "O-III", "oiii"][..], "O"),
            (&["S", "S2", "SII", "S-II"][..], "S"),
            (&["L", "Lum", "Luminance"][..], "L"),
            (&["R", "Red"][..], "R"),
            (&["G", "Green"][..], "G"),
            (&["B", "Blue"][..], "B"),
        ] {
            for name in names {
                assert_eq!(
                    channel_role("x.fits", &raw(Some(name), None)).as_deref(),
                    Some(role),
                    "{name}"
                );
                // The desktop importer's clean form.
                assert_eq!(
                    channel_role("x.fits", &json!({ "filter": name })).as_deref(),
                    Some(role),
                    "{name} (clean)"
                );
            }
        }
    }

    #[test]
    fn frames_that_are_not_filter_stacks_have_no_role() {
        let seestar = "Stacked_26_M 31_30.0s_IRCUT_20261105-201020.fit";
        assert_eq!(
            channel_role(seestar, &raw(Some("IRCUT"), Some("M 31"))),
            None
        );
        assert_eq!(channel_role("x.fit", &raw(Some("LP"), None)), None);
        assert_eq!(channel_role("x.fit", &raw(None, None)), None);
        assert_eq!(channel_role("x.fit", &json!({ "FILTER": "None" })), None);
        assert_eq!(channel_role("x.fit", &serde_json::Value::Null), None);
    }

    #[test]
    fn osc_plane_files_take_their_role_from_the_name() {
        let no_filter = raw(None, Some("SH2-240"));
        assert_eq!(
            channel_role("SH2-240-R_OSC.fits", &no_filter).as_deref(),
            Some("R")
        );
        assert_eq!(
            channel_role("Heart and Soul-B_OSC.fits", &raw(None, None)).as_deref(),
            Some("B")
        );
        assert_eq!(
            channel_role("/pins/Livestack/sh 2-230-g_osc.FITS", &raw(None, None)).as_deref(),
            Some("G")
        );
        // The name wins over a stray header.
        assert_eq!(
            channel_role("X-G_OSC.fits", &raw(Some("H"), None)).as_deref(),
            Some("G")
        );
    }

    #[test]
    fn target_key_prefers_the_object_header_and_folds_spelling() {
        assert_eq!(
            target_key("IC 1848-H.fits", &raw(Some("H"), Some("IC 1848"))).as_deref(),
            Some("ic1848")
        );
        for name in ["SH 2-230", "SH2-230", "sh2_230"] {
            assert_eq!(
                target_key("whatever.fits", &raw(None, Some(name))).as_deref(),
                Some("sh2230"),
                "{name}"
            );
        }
        assert_eq!(
            target_key("x.fits", &json!({ "object_name": "M 42" })).as_deref(),
            Some("m42")
        );
    }

    #[test]
    fn target_key_falls_back_to_the_name_without_its_filter_suffix() {
        let none = raw(None, None);
        assert_eq!(
            target_key("Heart and Soul-B_OSC.fits", &none).as_deref(),
            Some("heartandsoul")
        );
        assert_eq!(
            target_key("Rosette-H.fits", &none).as_deref(),
            Some("rosette")
        );
        assert_eq!(
            target_key("Rosette-O.fits", &none).as_deref(),
            Some("rosette")
        );
        // A dash that is part of the name stays.
        assert_eq!(
            target_key("Sh2-232-H.fits", &none).as_deref(),
            Some("sh2232")
        );
        assert_eq!(
            target_key("NGC-7000.fits", &none).as_deref(),
            Some("ngc7000")
        );
        // Nothing to key on: a blank OBJECT and a name with no letters.
        assert_eq!(target_key("--.fits", &json!({ "OBJECT": "  " })), None);

        assert_eq!(
            target_name("Heart and Soul-B_OSC.fits", &none),
            "Heart and Soul"
        );
        assert_eq!(
            target_name("IC 1848-H.fits", &raw(Some("H"), Some("IC 1848"))),
            "IC 1848"
        );
    }

    #[test]
    fn numeric_headers_read_both_stored_forms() {
        let raw = json!({
            "EXPTIME": "Some(RealFloatingNumber(90.0))",
            "IMGCOUNT": "Some(IntegerNumber(17))",
            "exposure": 30.5,
        });
        assert_eq!(header_number(&raw, &["EXPTIME"]), Some(90.0));
        assert_eq!(header_number(&raw, &["NCOMBINE", "IMGCOUNT"]), Some(17.0));
        assert_eq!(header_number(&raw, &["exposure"]), Some(30.5));
        assert_eq!(header_number(&raw, &["GAIN"]), None);
    }

    #[test]
    fn dimensions_read_both_stored_forms() {
        assert_eq!(dimensions(&raw(None, None)), Some((6224, 4168)));
        assert_eq!(
            dimensions(&json!({ "NAXIS1": 3008, "NAXIS2": 3008 })),
            Some((3008, 3008))
        );
        assert_eq!(
            dimensions(&json!({ "image_width": 1920, "image_height": 1080 })),
            Some((1920, 1080))
        );
        assert_eq!(dimensions(&json!({ "NAXIS1": 3008 })), None);
        assert_eq!(dimensions(&json!({ "NAXIS1": 0, "NAXIS2": 10 })), None);
    }
}

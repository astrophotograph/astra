//! What the Suite is asked to do with one stack, read from its FITS
//! header: which recipe, and for a colour camera the Suite knows, which
//! sensor and filter curves its colour calibration (SPCC) uses.

use serde::Serialize;

/// The Suite's recipe for the linear steps, by name (`list_recipes` on
/// the service).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Recipe {
    /// Colour stack, camera known: gradient removal, SPCC, neutral sky.
    OscBroadband,
    /// Colour stack, camera not known: no star catalogue; neutral sky and
    /// a white balance from the stars.
    OscQuick,
    /// One channel: gradient removal only.
    MonoStretch,
}

impl Recipe {
    pub fn as_str(self) -> &'static str {
        match self {
            Recipe::OscBroadband => "osc_broadband",
            Recipe::OscQuick => "osc_quick",
            Recipe::MonoStretch => "mono_stretch",
        }
    }
}

/// The linear half of the pass for one stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub recipe: Recipe,
    /// SPCC's name of the camera (`osc_broadband` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osc_camera: Option<String>,
    /// SPCC's name of the filter curve, `none` when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lp_filter: Option<String>,
}

/// The header cards of a FITS file's first unit that the plan reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Header {
    pub instrume: Option<String>,
    pub filter: Option<String>,
    pub naxis: Option<u32>,
    pub naxis3: Option<u32>,
}

impl Header {
    /// Read the cards from the start of a FITS file. Cards are 80 bytes;
    /// the header ends at `END`. Anything that is not a header gives an
    /// empty one: the plan then falls back to what needs no header.
    pub fn of(bytes: &[u8]) -> Self {
        let mut header = Self::default();
        if !bytes.starts_with(b"SIMPLE") {
            return header;
        }
        // A header of more than a few hundred cards is not one of ours
        for card in bytes.chunks_exact(80).take(4096) {
            let Ok(card) = std::str::from_utf8(card) else {
                break;
            };
            let key = card[..8.min(card.len())].trim_end();
            if key == "END" {
                break;
            }
            if card.as_bytes().get(8..10) != Some(b"= ") {
                continue;
            }
            let value = card_value(&card[10..]);
            match key {
                "INSTRUME" => header.instrume = Some(value),
                "FILTER" => header.filter = Some(value),
                "NAXIS" => header.naxis = value.parse().ok(),
                "NAXIS3" => header.naxis3 = value.parse().ok(),
                _ => {}
            }
        }
        header
    }

    fn colour(&self) -> bool {
        self.naxis == Some(3) && self.naxis3 == Some(3)
    }
}

/// The value of a card, without its quotes and its comment.
fn card_value(rest: &str) -> String {
    let rest = rest.trim_start();
    if let Some(quoted) = rest.strip_prefix('\'') {
        // A quote inside a string is doubled
        let mut out = String::new();
        let mut chars = quoted.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    break;
                }
            } else {
                out.push(c);
            }
        }
        out.trim_end().to_string()
    } else {
        rest.split('/').next().unwrap_or("").trim().to_string()
    }
}

/// Cameras whose curves are chosen here: `INSTRUME` (lower case), the
/// stack's `FILTER`, and SPCC's camera name, which for these cameras
/// includes the filter in front of the sensor.
const KNOWN: [(&str, &str, &str); 4] = [
    ("seestar s30", "IRCUT", "ZWO Seestar S30 (UV/IR-cut filter)"),
    ("seestar s30", "LP", "ZWO Seestar S30 (duo-band LP filter)"),
    ("seestar s50", "IRCUT", "ZWO Seestar S50 (UV/IR-cut filter)"),
    ("seestar s50", "LP", "ZWO Seestar S50 (duo-band LP filter)"),
];

/// The plan for a stack with this header.
///
/// `cameras` is the service's list of SPCC camera names (`spcc_curves`),
/// for cameras that are not in [`KNOWN`]: one whose name starts with the
/// stack's `INSTRUME` is taken. `filters` maps the owner's own filter
/// names (the stack's `FILTER`) to SPCC filter curves; a filter that is
/// not in it is calibrated as no filter.
pub fn plan(header: &Header, cameras: &[String], filters: &[(String, String)]) -> Plan {
    if !header.colour() {
        return Plan {
            recipe: Recipe::MonoStretch,
            osc_camera: None,
            lp_filter: None,
        };
    }
    let quick = Plan {
        recipe: Recipe::OscQuick,
        osc_camera: None,
        lp_filter: None,
    };
    let Some(instrume) = header
        .instrume
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return quick;
    };
    let filter = header.filter.as_deref().map(str::trim).unwrap_or("");
    let lower = instrume.to_lowercase();
    if let Some((_, _, camera)) = KNOWN
        .iter()
        .find(|(name, f, _)| *name == lower && f.eq_ignore_ascii_case(filter))
    {
        return Plan {
            recipe: Recipe::OscBroadband,
            osc_camera: Some((*camera).to_string()),
            lp_filter: Some("none".to_string()),
        };
    }
    // A Seestar with a filter this table does not know: do not guess
    if KNOWN.iter().any(|(name, _, _)| *name == lower) {
        return quick;
    }
    let Some(camera) = cameras
        .iter()
        .find(|c| c.to_lowercase().starts_with(&lower))
    else {
        return quick;
    };
    let lp_filter = filters
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(filter))
        .map_or("none", |(_, curve)| curve.as_str());
    Plan {
        recipe: Recipe::OscBroadband,
        osc_camera: Some(camera.clone()),
        lp_filter: Some(lp_filter.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(cards: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for card in cards.iter().chain(["END"].iter()) {
            out.extend_from_slice(format!("{card:<80}").as_bytes());
        }
        out.resize(2880, b' ');
        out
    }

    fn colour(instrume: &str, filter: &str) -> Header {
        Header::of(&fits(&[
            "SIMPLE  =                    T / conforms",
            "NAXIS   =                    3",
            "NAXIS3  =                    3",
            &format!("INSTRUME= '{instrume}'           / camera"),
            &format!("FILTER  = '{filter}'"),
        ]))
    }

    #[test]
    fn header_reads_strings_numbers_and_stops_at_end() {
        let bytes = fits(&[
            "SIMPLE  =                    T",
            "NAXIS   =                    3 / axes",
            "NAXIS3  =                    3",
            "INSTRUME= 'ZWO ASI2600MC Pro' / it's the camera",
            "FILTER  = 'O''Neill '",
            "COMMENT INSTRUME= 'not a card'",
        ]);
        let header = Header::of(&bytes);
        assert_eq!(header.instrume.as_deref(), Some("ZWO ASI2600MC Pro"));
        assert_eq!(header.filter.as_deref(), Some("O'Neill"));
        assert_eq!((header.naxis, header.naxis3), (Some(3), Some(3)));
        assert_eq!(Header::of(b"not fits"), Header::default());
    }

    #[test]
    fn a_seestar_gets_its_curve_by_filter() {
        let p = plan(&colour("Seestar S30", "IRCUT"), &[], &[]);
        assert_eq!(p.recipe, Recipe::OscBroadband);
        assert_eq!(
            p.osc_camera.as_deref(),
            Some("ZWO Seestar S30 (UV/IR-cut filter)")
        );
        assert_eq!(p.lp_filter.as_deref(), Some("none"));
        let p = plan(&colour("Seestar S50", "LP"), &[], &[]);
        assert_eq!(
            p.osc_camera.as_deref(),
            Some("ZWO Seestar S50 (duo-band LP filter)")
        );
        // a filter the table does not know: no guess
        assert_eq!(
            plan(&colour("Seestar S30", "Ha"), &[], &[]).recipe,
            Recipe::OscQuick
        );
    }

    #[test]
    fn another_camera_is_matched_against_the_services_list() {
        let cameras = vec![
            "ZWO ASI2600MC Pro / Duo / Air".to_string(),
            "ZWO ASI533MC Pro".to_string(),
        ];
        let filters = vec![("220".to_string(), "NB_OIII_3NM+HA_3NM".to_string())];
        let p = plan(&colour("ZWO ASI2600MC Pro", "220"), &cameras, &filters);
        assert_eq!(p.recipe, Recipe::OscBroadband);
        assert_eq!(
            p.osc_camera.as_deref(),
            Some("ZWO ASI2600MC Pro / Duo / Air")
        );
        assert_eq!(p.lp_filter.as_deref(), Some("NB_OIII_3NM+HA_3NM"));
        // a filter with no curve is calibrated as none
        let p = plan(&colour("ZWO ASI2600MC Pro", "260"), &cameras, &filters);
        assert_eq!(p.lp_filter.as_deref(), Some("none"));
        // a camera nobody knows
        assert_eq!(
            plan(&colour("Mystery Cam", ""), &cameras, &filters).recipe,
            Recipe::OscQuick
        );
    }

    #[test]
    fn mono_and_headerless_stacks() {
        let mono = Header::of(&fits(&[
            "SIMPLE  =                    T",
            "NAXIS   =                    2",
        ]));
        assert_eq!(plan(&mono, &[], &[]).recipe, Recipe::MonoStretch);
        let bare = Header::of(&fits(&[
            "SIMPLE  =                    T",
            "NAXIS   =                    3",
            "NAXIS3  =                    3",
        ]));
        assert_eq!(plan(&bare, &[], &[]).recipe, Recipe::OscQuick);
    }
}

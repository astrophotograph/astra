//! Palettes: which colour each channel of a composite is drawn in.
//!
//! A palette is a static mapping (one colour per channel), which is what a
//! stretchinator view expresses directly: every channel has a `color`, the
//! share of it that goes to red, green and blue. So a palette is nothing
//! more than a way to fill in a view, and a view whose colours were moved
//! by hand is simply a custom palette.

use processinator::{ChannelView, View};
use serde::{Deserialize, Serialize};

/// Where an auto stretch puts the sky background: stretchinator's default.
pub const DEFAULT_BACKGROUND: f64 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Palette {
    /// The Hubble palette: S red, H green, O blue.
    Sho,
    /// Two filters, natural-looking: H red, O green and blue.
    Hoo,
    /// Any two channels: the first red, the second cyan.
    Bicolour,
    /// R, G and B planes straight through (an OSC stack stored as three
    /// plane files).
    Rgb,
    /// One channel, shown grey.
    Mono,
}

impl Palette {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sho => "sho",
            Self::Hoo => "hoo",
            Self::Bicolour => "bicolour",
            Self::Rgb => "rgb",
            Self::Mono => "mono",
        }
    }

    /// Letters for a title: `SHO`, `HOO`, `RGB`, or the channel ids run
    /// together for a bicolour.
    pub fn label(self, channels: &[String]) -> String {
        match self {
            Self::Sho => "SHO".to_string(),
            Self::Hoo => "HOO".to_string(),
            Self::Rgb => "RGB".to_string(),
            Self::Bicolour | Self::Mono => ordered(channels, self).concat(),
        }
    }

    /// The order this palette lists channels in; channels it does not name
    /// follow, H first, then alphabetically.
    fn order(self) -> &'static [&'static str] {
        match self {
            Self::Sho => &["S", "H", "O"],
            Self::Hoo => &["H", "O"],
            Self::Rgb => &["R", "G", "B"],
            Self::Bicolour | Self::Mono => &["H"],
        }
    }
}

/// The palette a set of channels gets when nobody chose one.
pub fn default_palette(channels: &[String]) -> Palette {
    let has = |id: &str| channels.iter().any(|c| c == id);
    let distinct = ordered(channels, Palette::Mono).len();
    if has("S") && has("H") && has("O") {
        Palette::Sho
    } else if has("R") && has("G") && has("B") {
        Palette::Rgb
    } else if distinct == 2 && has("H") && has("O") {
        Palette::Hoo
    } else if distinct >= 2 {
        Palette::Bicolour
    } else {
        Palette::Mono
    }
}

/// `channels` without repeats, in the palette's order.
pub fn ordered(channels: &[String], palette: Palette) -> Vec<String> {
    let rank = |id: &str| {
        palette
            .order()
            .iter()
            .position(|p| *p == id)
            .unwrap_or(usize::MAX)
    };
    let mut out: Vec<String> = Vec::new();
    for channel in channels {
        if !out.contains(channel) {
            out.push(channel.clone());
        }
    }
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    out
}

/// The colour a palette draws `channel` in, or `None` when the palette has
/// no place for it (it is then listed but switched off). `index` is the
/// channel's place in [`ordered`].
fn color_of(palette: Palette, channel: &str, index: usize) -> Option<[f64; 3]> {
    const RED: [f64; 3] = [1.0, 0.0, 0.0];
    const GREEN: [f64; 3] = [0.0, 1.0, 0.0];
    const BLUE: [f64; 3] = [0.0, 0.0, 1.0];
    const CYAN: [f64; 3] = [0.0, 1.0, 1.0];
    const WHITE: [f64; 3] = [1.0, 1.0, 1.0];
    match (palette, channel) {
        (Palette::Sho, "S") => Some(RED),
        (Palette::Sho, "H") => Some(GREEN),
        (Palette::Sho, "O") => Some(BLUE),
        (Palette::Hoo, "H") => Some(RED),
        (Palette::Hoo, "O") => Some(CYAN),
        (Palette::Rgb, "R") => Some(RED),
        (Palette::Rgb, "G") => Some(GREEN),
        (Palette::Rgb, "B") => Some(BLUE),
        (Palette::Bicolour, _) if index == 0 => Some(RED),
        (Palette::Bicolour, _) if index == 1 => Some(CYAN),
        (Palette::Mono, _) if index == 0 => Some(WHITE),
        _ => None,
    }
}

/// Every preset, in the order they are tried when a view is matched.
pub const PALETTES: [Palette; 5] = [
    Palette::Sho,
    Palette::Hoo,
    Palette::Rgb,
    Palette::Bicolour,
    Palette::Mono,
];

/// The preset whose colours `view` has for `channels`, or `None` when the
/// colours were set by hand (a custom palette). Stretches, curves and the
/// other numbers of the view play no part: a preset is only its colours.
pub fn matching(view: &View, channels: &[String]) -> Option<Palette> {
    let colours = |v: &View| -> Vec<(String, [f64; 3])> {
        let mut list: Vec<(String, [f64; 3])> = v
            .channels
            .iter()
            .filter(|c| c.enabled && channels.contains(&c.id))
            .map(|c| (c.id.clone(), c.color))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    };
    let wanted = colours(view);
    PALETTES
        .into_iter()
        .find(|palette| colours(&default_view(channels, *palette)) == wanted)
}

fn identity_curve() -> Vec<(f64, f64)> {
    vec![(0.0, 0.0), (1.0, 1.0)]
}

/// One channel as a palette sets it up: auto stretched, identity curve.
pub fn channel_view(palette: Palette, channel: &str, index: usize) -> ChannelView {
    let color = color_of(palette, channel, index);
    ChannelView {
        id: channel.to_string(),
        enabled: color.is_some(),
        color: color.unwrap_or([1.0, 1.0, 1.0]),
        auto: true,
        black: 0.0,
        white: 1.0,
        mid: 0.5,
        curve: identity_curve(),
    }
}

/// The view a composite of `channels` starts from under `palette`.
///
/// Filters are stretched one by one (`linked: false`, every channel
/// `auto`): each lands its own sky at the same level, which is what makes
/// the background neutral and lifts the faint O and S signal up beside H.
/// R, G and B planes of one colour stack are the opposite case: they share
/// one stretch (`linked: true`: one scale and midtone, a shadow point per
/// plane that makes the sky neutral), so the ratios between the planes,
/// the stack's colour balance, survive.
pub fn default_view(channels: &[String], palette: Palette) -> View {
    let channels = ordered(channels, palette)
        .iter()
        .enumerate()
        .map(|(index, id)| channel_view(palette, id, index))
        .collect();
    View {
        channels,
        linked: palette == Palette::Rgb,
        master: identity_curve(),
        saturation: 1.0,
        // H is by far the strongest line and sits in green: take half of
        // the green excess out, the usual first move on an SHO image.
        green_removal: if palette == Palette::Sho { 0.5 } else { 0.0 },
        background: DEFAULT_BACKGROUND,
        shoulder: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn colors(view: &View) -> Vec<(String, bool, [f64; 3])> {
        view.channels
            .iter()
            .map(|c| (c.id.clone(), c.enabled, c.color))
            .collect()
    }

    #[test]
    fn channel_sets_pick_their_usual_palette() {
        assert_eq!(default_palette(&ids(&["H", "O", "S"])), Palette::Sho);
        assert_eq!(default_palette(&ids(&["O", "H"])), Palette::Hoo);
        assert_eq!(default_palette(&ids(&["H", "S"])), Palette::Bicolour);
        assert_eq!(default_palette(&ids(&["O", "S"])), Palette::Bicolour);
        assert_eq!(default_palette(&ids(&["B", "R", "G"])), Palette::Rgb);
        assert_eq!(default_palette(&ids(&["H"])), Palette::Mono);
        assert_eq!(default_palette(&ids(&["H", "H"])), Palette::Mono);
        assert_eq!(default_palette(&[]), Palette::Mono);
    }

    #[test]
    fn sho_is_s_red_h_green_o_blue_in_that_order() {
        let view = default_view(&ids(&["H", "O", "S"]), Palette::Sho);
        assert_eq!(
            colors(&view),
            [
                ("S".to_string(), true, [1.0, 0.0, 0.0]),
                ("H".to_string(), true, [0.0, 1.0, 0.0]),
                ("O".to_string(), true, [0.0, 0.0, 1.0]),
            ]
        );
        assert!(!view.linked);
        assert!(view.channels.iter().all(|c| c.auto));
        assert_eq!(view.green_removal, 0.5);
        assert_eq!(view.background, DEFAULT_BACKGROUND);
    }

    #[test]
    fn hoo_and_bicolour_put_the_second_channel_in_cyan() {
        let hoo = default_view(&ids(&["O", "H"]), Palette::Hoo);
        assert_eq!(
            colors(&hoo),
            [
                ("H".to_string(), true, [1.0, 0.0, 0.0]),
                ("O".to_string(), true, [0.0, 1.0, 1.0]),
            ]
        );
        assert_eq!(hoo.green_removal, 0.0);

        // H leads when present, otherwise alphabetical.
        let hs = default_view(&ids(&["S", "H"]), Palette::Bicolour);
        assert_eq!(hs.channels[0].id, "H");
        assert_eq!(hs.channels[1].color, [0.0, 1.0, 1.0]);
        let os = default_view(&ids(&["S", "O"]), Palette::Bicolour);
        assert_eq!(os.channels[0].id, "O");
        assert_eq!(os.channels[0].color, [1.0, 0.0, 0.0]);
    }

    #[test]
    fn rgb_planes_share_one_stretch() {
        let view = default_view(&ids(&["B", "G", "R"]), Palette::Rgb);
        assert!(view.linked);
        assert_eq!(
            colors(&view),
            [
                ("R".to_string(), true, [1.0, 0.0, 0.0]),
                ("G".to_string(), true, [0.0, 1.0, 0.0]),
                ("B".to_string(), true, [0.0, 0.0, 1.0]),
            ]
        );
    }

    #[test]
    fn a_channel_the_palette_has_no_place_for_is_listed_but_off() {
        let view = default_view(&ids(&["H", "O", "L"]), Palette::Hoo);
        assert_eq!(
            view.channels
                .iter()
                .map(|c| (c.id.as_str(), c.enabled))
                .collect::<Vec<_>>(),
            [("H", true), ("O", true), ("L", false)]
        );
    }

    #[test]
    fn the_view_is_the_document_stretchinator_reads() {
        let view = default_view(&ids(&["H", "O"]), Palette::Hoo);
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["greenRemoval"], 0.0);
        assert_eq!(json["linked"], false);
        assert_eq!(json["master"], serde_json::json!([[0.0, 0.0], [1.0, 1.0]]));
        assert_eq!(json["channels"][1]["id"], "O");
        assert_eq!(
            json["channels"][1]["color"],
            serde_json::json!([0.0, 1.0, 1.0])
        );
        assert_eq!(
            json["channels"][1]["curve"],
            serde_json::json!([[0.0, 0.0], [1.0, 1.0]])
        );
        // ... and back.
        assert_eq!(serde_json::from_value::<View>(json).unwrap(), view);

        assert_eq!(serde_json::to_value(Palette::Bicolour).unwrap(), "bicolour");
        assert_eq!(
            serde_json::from_value::<Palette>(serde_json::json!("sho")).unwrap(),
            Palette::Sho
        );
    }

    #[test]
    fn a_view_is_matched_to_its_preset_by_colour_alone() {
        let channels = ids(&["H", "O", "S"]);
        let mut view = default_view(&channels, Palette::Sho);
        // Stretches and curves are not part of a palette.
        view.channels[0].auto = false;
        view.channels[0].mid = 0.1;
        view.saturation = 1.4;
        assert_eq!(matching(&view, &channels), Some(Palette::Sho));

        // One colour moved by hand: custom.
        view.channels[2].color = [0.2, 0.3, 1.0];
        assert_eq!(matching(&view, &channels), None);

        let two = ids(&["H", "O"]);
        assert_eq!(
            matching(&default_view(&two, Palette::Hoo), &two),
            Some(Palette::Hoo)
        );
        let rgb = ids(&["R", "G", "B"]);
        assert_eq!(
            matching(&default_view(&rgb, Palette::Rgb), &rgb),
            Some(Palette::Rgb)
        );
    }

    #[test]
    fn labels_for_titles() {
        assert_eq!(Palette::Sho.label(&ids(&["H", "O", "S"])), "SHO");
        assert_eq!(Palette::Hoo.label(&ids(&["H", "O"])), "HOO");
        assert_eq!(Palette::Rgb.label(&ids(&["R", "G", "B"])), "RGB");
        assert_eq!(Palette::Bicolour.label(&ids(&["S", "H"])), "HS");
    }
}

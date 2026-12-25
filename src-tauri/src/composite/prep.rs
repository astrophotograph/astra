//! Preparing a channel before the mix.
//!
//! The filters of a set differ: O and S are far weaker and noisier than H,
//! and each has a gradient of its own (moonlight, the filter, the sky).
//! Mixed as they come, every channel's gradient becomes a colour cast and
//! the weakest channel's noise becomes colour noise. So each plane can be
//! given steps of its own first: gradient removal and denoise, in the
//! order written.
//!
//! The steps are processinator's recipe steps in their JSON form
//! (`{"op": "gradient", "order": 1}`, `{"op": "denoise", "threshold": 3}`,
//! `"enabled": false` to switch one off), kept per channel under
//! `metadata.composite.prep`:
//!
//! ```json
//! { "H": [{"op": "gradient", "order": 1, "sigma": 2.5}],
//!   "O": [{"op": "gradient", "order": 1, "sigma": 2.5},
//!         {"op": "denoise", "scales": 4, "threshold": 3.0, "mode": "hard"}] }
//! ```
//!
//! A channel that is not named is mixed as loaded. Both steps run on the
//! linear plane, before any stretch: that is where a gradient is a smooth
//! additive term and noise is closest to Gaussian, and it is what lets
//! the live editor work on prepared planes (it stretches them itself).
//! This is why they are not run through a `Recipe`, which puts denoise
//! after its stretch.

use std::collections::BTreeMap;

use processinator::{
    denoise, normalize, remove_gradient, DenoiseParams, GradientParams, Image, Step, StepOp,
};

use super::render::ChannelPlane;

/// Steps per channel id.
pub type Prep = BTreeMap<String, Vec<Step>>;

/// The most steps one channel may have.
pub const MAX_STEPS: usize = 4;

/// What a new composite's channels get: the tilt of the sky taken out,
/// nothing else.
///
/// Order 1 on purpose. A plane is the sum of sky and target, and nothing
/// in one frame tells a smooth background from an emission nebula that
/// fills the field; the higher the order, the more of the nebula the fit
/// can follow and remove. A plane can lose its tilt without losing
/// structure. Denoise is left to the owner: it is a matter of taste and
/// of how weak the channel is.
pub fn default_steps() -> Vec<Step> {
    vec![Step::new(StepOp::Gradient {
        order: 1,
        sigma: GradientParams::default().sigma_clip,
    })]
}

/// The default preparation of a set of channels.
pub fn default_prep(channels: &[String]) -> Prep {
    channels
        .iter()
        .map(|channel| (channel.clone(), default_steps()))
        .collect()
}

/// What is wrong with a preparation sent by a client, if anything.
/// `channels` are the composite's.
pub fn check(prep: &Prep, channels: &[String]) -> Result<(), String> {
    for (channel, steps) in prep {
        if !channels.contains(channel) {
            return Err(format!(
                "prep names channel {channel}, which this composite does not have"
            ));
        }
        if steps.len() > MAX_STEPS {
            return Err(format!(
                "channel {channel} has {} prep steps; at most {MAX_STEPS} are allowed",
                steps.len()
            ));
        }
        for (index, step) in steps.iter().enumerate() {
            let problem = match &step.op {
                StepOp::Gradient { order, sigma } => {
                    if !(1..=3).contains(order) {
                        Some(format!("order must be 1, 2 or 3, not {order}"))
                    } else if !(sigma.is_finite() && *sigma > 0.0) {
                        Some("sigma must be a positive number".to_string())
                    } else {
                        None
                    }
                }
                StepOp::Denoise {
                    scales, threshold, ..
                } => {
                    if !(1..=8).contains(scales) {
                        Some(format!("scales must be 1 to 8, not {scales}"))
                    } else if !(threshold.is_finite() && *threshold > 0.0) {
                        Some("threshold must be a positive number".to_string())
                    } else {
                        None
                    }
                }
                other => Some(format!(
                    "{} is not a step a channel can be prepared with (gradient, denoise)",
                    other.name()
                )),
            };
            if let Some(problem) = problem {
                return Err(format!("channel {channel}, prep step {index}: {problem}"));
            }
        }
    }
    Ok(())
}

/// The steps that actually run for `channel`.
fn enabled<'a>(prep: &'a Prep, channel: &str) -> impl Iterator<Item = &'a StepOp> {
    prep.get(channel)
        .into_iter()
        .flatten()
        .filter(|step| step.enabled)
        .map(|step| &step.op)
}

/// Whether `prep` changes any of `channels`.
pub fn does_anything(prep: &Prep, channels: &[String]) -> bool {
    channels
        .iter()
        .any(|channel| enabled(prep, channel).next().is_some())
}

/// Run a plane's steps on it, in order. The plane is linear and
/// normalised to 0..1 going in and coming out.
pub fn apply(plane: &mut ChannelPlane, prep: &Prep) {
    let mut steps = enabled(prep, &plane.channel).peekable();
    if steps.peek().is_none() {
        return;
    }
    let mut image = Image::new_mono(plane.width, plane.height, std::mem::take(&mut plane.data));
    for op in steps {
        match op {
            StepOp::Gradient { order, sigma } => {
                remove_gradient(
                    &mut image,
                    &GradientParams {
                        order: *order,
                        sigma_clip: *sigma,
                        ..Default::default()
                    },
                );
                // Removing the gradient shifts the range; give the plane
                // its full span back, as it had when loaded.
                normalize(&mut image, (0, 0, 0, 0), false);
            }
            StepOp::Denoise {
                scales,
                threshold,
                mode,
            } => {
                image = denoise(
                    &image,
                    &DenoiseParams {
                        n_scales: *scales,
                        threshold: *threshold,
                        mode: *mode,
                    },
                );
                // The wavelet reconstruction can overshoot at hard edges.
                for v in image.channels_mut()[0].iter_mut() {
                    *v = v.clamp(0.0, 1.0);
                }
            }
            // `check` lets nothing else in; a stored document that has
            // something else is skipped rather than trusted.
            _ => {}
        }
    }
    plane.data = image.into_channels().swap_remove(0);
}

/// `prep` for a new channel set: entries of channels that are gone are
/// dropped, and a channel that is new gets the default steps.
pub fn carried_over(prep: &Prep, channels: &[String]) -> Prep {
    channels
        .iter()
        .map(|channel| {
            (
                channel.clone(),
                prep.get(channel).cloned().unwrap_or_else(default_steps),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 256;
    const H: usize = 192;

    fn noise(seed: u64) -> impl FnMut() -> f64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        }
    }

    /// Sky that brightens to the right by `tilt` across the frame, noise
    /// of `sigma`-ish amplitude, and a few stars.
    fn plane(channel: &str, tilt: f64, amplitude: f64) -> ChannelPlane {
        let mut n = noise(11);
        let mut data: Vec<f64> = (0..W * H)
            .map(|i| 0.2 + tilt * (i % W) as f64 / W as f64 + amplitude * n())
            .collect();
        for (cx, cy) in [(40usize, 50usize), (128, 96), (200, 150), (220, 30)] {
            for dy in -4i64..=4 {
                for dx in -4i64..=4 {
                    let r2 = (dx * dx + dy * dy) as f64;
                    let at = (cy as i64 + dy) as usize * W + (cx as i64 + dx) as usize;
                    data[at] += 0.6 * (-r2 / 4.0).exp();
                }
            }
        }
        ChannelPlane {
            channel: channel.to_string(),
            width: W,
            height: H,
            data,
        }
    }

    /// Median of the left and right fifths of the frame.
    fn sides(plane: &ChannelPlane) -> (f64, f64) {
        let median = |columns: std::ops::Range<usize>| {
            let mut values: Vec<f64> = (0..H)
                .flat_map(|y| columns.clone().map(move |x| (x, y)))
                .map(|(x, y)| plane.data[y * W + x])
                .collect();
            values.sort_by(|a, b| a.total_cmp(b));
            values[values.len() / 2]
        };
        (median(0..W / 5), median(W - W / 5..W))
    }

    /// Scatter of the sky: median absolute deviation over the frame.
    fn scatter(plane: &ChannelPlane) -> f64 {
        let mut values = plane.data.clone();
        values.sort_by(|a, b| a.total_cmp(b));
        let median = values[values.len() / 2];
        let mut deviations: Vec<f64> = values.iter().map(|v| (v - median).abs()).collect();
        deviations.sort_by(|a, b| a.total_cmp(b));
        deviations[deviations.len() / 2]
    }

    fn steps(json: serde_json::Value) -> Vec<Step> {
        serde_json::from_value(json).unwrap()
    }

    fn prep_of(channel: &str, json: serde_json::Value) -> Prep {
        Prep::from([(channel.to_string(), steps(json))])
    }

    #[test]
    fn gradient_removal_flattens_the_channel_it_is_set_on() {
        let tilted = plane("O", 0.3, 0.01);
        let (left, right) = sides(&tilted);
        assert!(right - left > 0.2, "as made: {left} {right}");

        let mut prepared = tilted.clone();
        apply(&mut prepared, &default_prep(&["O".to_string()]));
        let (left, right) = sides(&prepared);
        assert!((right - left).abs() < 0.02, "flattened: {left} {right}");
        // Still a normalised plane with its stars
        let max = prepared.data.iter().cloned().fold(0.0, f64::max);
        assert!(prepared.data.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(max > 0.9, "{max}");

        // A channel that is not named is left exactly as loaded
        let mut other = plane("H", 0.3, 0.01);
        let before = other.clone();
        apply(&mut other, &default_prep(&["O".to_string()]));
        assert_eq!(other, before);
    }

    #[test]
    fn denoise_quiets_the_sky_and_keeps_the_stars() {
        let noisy = plane("O", 0.0, 0.08);
        let mut prepared = noisy.clone();
        apply(
            &mut prepared,
            &prep_of("O", serde_json::json!([{ "op": "denoise" }])),
        );
        assert!(
            scatter(&prepared) < scatter(&noisy) * 0.5,
            "{} -> {}",
            scatter(&noisy),
            scatter(&prepared)
        );
        let star = |p: &ChannelPlane| p.data[96 * W + 128];
        assert!(
            star(&prepared) > star(&noisy) * 0.8,
            "the star is still there"
        );
    }

    #[test]
    fn steps_run_in_order_and_a_disabled_step_does_not_run() {
        let tilted = plane("S", 0.3, 0.05);
        let mut both = tilted.clone();
        apply(
            &mut both,
            &prep_of(
                "S",
                serde_json::json!([{ "op": "gradient", "order": 1 }, { "op": "denoise" }]),
            ),
        );
        let (left, right) = sides(&both);
        assert!((right - left).abs() < 0.03, "{left} {right}");

        let mut off = tilted.clone();
        let prep = prep_of(
            "S",
            serde_json::json!([
                { "op": "gradient", "order": 1, "enabled": false },
                { "op": "denoise", "enabled": false }
            ]),
        );
        assert!(!does_anything(&prep, &["S".to_string()]));
        apply(&mut off, &prep);
        assert_eq!(off, tilted);
        assert!(does_anything(
            &default_prep(&["S".to_string()]),
            &["S".to_string()]
        ));
    }

    #[test]
    fn the_steps_round_trip_as_recipe_steps() {
        let prep = default_prep(&["H".to_string(), "O".to_string()]);
        let json = serde_json::to_value(&prep).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "H": [{ "op": "gradient", "order": 1, "sigma": 2.5 }],
                "O": [{ "op": "gradient", "order": 1, "sigma": 2.5 }]
            })
        );
        assert_eq!(serde_json::from_value::<Prep>(json).unwrap(), prep);
    }

    #[test]
    fn check_names_what_is_wrong() {
        let channels = ["H".to_string(), "O".to_string()];
        let check_json =
            |channel: &str, json: serde_json::Value| check(&prep_of(channel, json), &channels);
        assert_eq!(check(&default_prep(&channels), &channels), Ok(()));
        assert_eq!(check(&Prep::new(), &channels), Ok(()));
        assert_eq!(
            check_json(
                "O",
                serde_json::json!([{ "op": "denoise", "scales": 3, "threshold": 2.5 }])
            ),
            Ok(())
        );

        let message = |r: Result<(), String>| r.unwrap_err();
        assert!(message(check_json("S", serde_json::json!([]))).contains("channel S"));
        assert!(message(check_json(
            "H",
            serde_json::json!([{ "op": "gradient", "order": 4 }])
        ))
        .contains("order must be 1, 2 or 3"));
        assert!(message(check_json(
            "H",
            serde_json::json!([{ "op": "gradient", "sigma": 0.0 }])
        ))
        .contains("sigma"));
        assert!(message(check_json(
            "H",
            serde_json::json!([{ "op": "denoise", "scales": 9 }])
        ))
        .contains("scales must be 1 to 8"));
        assert!(message(check_json(
            "H",
            serde_json::json!([{ "op": "denoise", "threshold": -1.0 }])
        ))
        .contains("threshold"));
        // A step of the picture, not of a plane
        let wrong = message(check_json(
            "H",
            serde_json::json!([{ "op": "saturation", "amount": 1.5 }]),
        ));
        assert!(
            wrong.contains("saturation") && wrong.contains("prep step 0"),
            "{wrong}"
        );
        let many = serde_json::json!([
            { "op": "denoise" }, { "op": "denoise" }, { "op": "denoise" },
            { "op": "denoise" }, { "op": "denoise" }
        ]);
        assert!(message(check_json("H", many)).contains("at most 4"));
    }

    #[test]
    fn a_new_channel_set_keeps_what_was_set_and_defaults_the_rest() {
        let mut prep = default_prep(&["H".to_string(), "O".to_string()]);
        prep.insert(
            "O".to_string(),
            steps(serde_json::json!([{ "op": "denoise" }])),
        );
        let carried = carried_over(&prep, &["S".to_string(), "O".to_string()]);
        assert_eq!(carried.keys().collect::<Vec<_>>(), ["O", "S"]);
        assert_eq!(carried["O"], prep["O"]);
        assert_eq!(carried["S"], default_steps());
    }
}

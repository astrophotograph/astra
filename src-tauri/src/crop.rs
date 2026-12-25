//! The owner's crop of an image: the rectangle of its frame that is the
//! picture.
//!
//! Stacks come with ragged or dark borders (frames that did not all cover
//! the same sky) that the automatic edge detection does not always find
//! and that drag every statistic a stretch is solved from. The owner can
//! say which rectangle counts. It is kept on the image
//! (`images.crop_rect`), not in the file: the FITS is never changed, and
//! the rectangle can be widened again or removed.
//!
//! The rectangle is in pixels of the image's own frame, origin top left:
//! the file's frame for a FITS image, the composite's frame (after its
//! automatic crop, `composite::align::common_area`) for a composite.

use serde::{Deserialize, Serialize};

use crate::composite::grouping::header_number;
use crate::db::models::Image;

/// The shortest side a crop may have. Nothing can be solved from less,
/// and a slip of the pointer should not make a picture of a few pixels.
pub const MIN_SIDE: u32 = 32;

/// A crop rectangle: top left corner and size, in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl CropRect {
    /// What a client sent, read: `Ok(None)` for no crop (`null`, or an
    /// object without a rectangle), `Err` saying what is wrong otherwise.
    /// Whether it fits the image is [`CropRect::check`]'s.
    pub fn from_request(value: &serde_json::Value) -> Result<Option<Self>, String> {
        let object = match value {
            serde_json::Value::Null => return Ok(None),
            serde_json::Value::Object(object) if object.is_empty() => return Ok(None),
            serde_json::Value::Object(object) => object,
            _ => return Err("a crop is {\"x\", \"y\", \"w\", \"h\"} or null".to_string()),
        };
        let side = |key: &str| -> Result<u32, String> {
            let value = object
                .get(key)
                .ok_or_else(|| format!("a crop needs {key}"))?;
            let number = value
                .as_i64()
                .ok_or_else(|| format!("{key} must be a whole number of pixels"))?;
            if number < 0 {
                return Err(format!("{key} cannot be negative"));
            }
            u32::try_from(number).map_err(|_| format!("{key} is too large"))
        };
        Ok(Some(Self {
            x: side("x")?,
            y: side("y")?,
            w: side("w")?,
            h: side("h")?,
        }))
    }

    /// The stored rectangle of `image`. Text that is not a rectangle
    /// reads as none: a crop is never worth failing a render for.
    pub fn of(image: &Image) -> Option<Self> {
        serde_json::from_str(image.crop_rect.as_deref()?).ok()
    }

    /// As stored in `images.crop_rect`.
    pub fn to_stored(self) -> String {
        format!(
            "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}",
            self.x, self.y, self.w, self.h
        )
    }

    /// What is wrong with this rectangle on a frame of `frame` pixels
    /// (width, height), if anything.
    pub fn check(self, frame: (u32, u32)) -> Result<(), String> {
        if self.w < MIN_SIDE || self.h < MIN_SIDE {
            return Err(format!(
                "a crop must be at least {MIN_SIDE} pixels a side, not {} x {}",
                self.w, self.h
            ));
        }
        let fits = |start: u32, size: u32, whole: u32| {
            start.checked_add(size).is_some_and(|end| end <= whole)
        };
        if !fits(self.x, self.w, frame.0) || !fits(self.y, self.h, frame.1) {
            return Err(format!(
                "a crop of {} x {} at ({}, {}) does not lie inside the {} x {} frame",
                self.w, self.h, self.x, self.y, frame.0, frame.1
            ));
        }
        Ok(())
    }

    /// Whether this is all of a `frame`: not a crop at all.
    pub fn is_whole(self, frame: (u32, u32)) -> bool {
        self.x == 0 && self.y == 0 && (self.w, self.h) == frame
    }
}

/// The size of an image's frame (width, height), as its metadata has it:
/// `NAXIS1` and `NAXIS2`, which an upload copies from the FITS header and
/// a composite takes from its components (or from its automatic crop).
pub fn frame_of(image: &Image) -> Option<(u32, u32)> {
    let metadata: serde_json::Value = serde_json::from_str(image.metadata.as_deref()?).ok()?;
    let side = |keys: &[&str]| {
        header_number(&metadata, keys)
            .filter(|v| v.is_finite() && *v >= 1.0 && *v <= f64::from(u32::MAX))
            .map(|v| v as u32)
    };
    Some((side(&["NAXIS1", "naxis1"])?, side(&["NAXIS2", "naxis2"])?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, w: u32, h: u32) -> CropRect {
        CropRect { x, y, w, h }
    }

    #[test]
    fn a_request_is_a_rectangle_or_nothing() {
        let read = |text: &str| CropRect::from_request(&serde_json::from_str(text).unwrap());
        assert_eq!(read("null"), Ok(None));
        assert_eq!(read("{}"), Ok(None));
        assert_eq!(
            read(r#"{"x":58,"y":0,"w":6166,"h":4158}"#),
            Ok(Some(rect(58, 0, 6166, 4158)))
        );
        // Other keys are not its business
        assert_eq!(
            read(r#"{"x":1,"y":2,"w":64,"h":64,"note":"left edge"}"#),
            Ok(Some(rect(1, 2, 64, 64)))
        );
        for (text, part) in [
            (r#"{"x":-1,"y":0,"w":64,"h":64}"#, "x cannot be negative"),
            (r#"{"x":0,"y":-5,"w":64,"h":64}"#, "y cannot be negative"),
            (r#"{"x":0,"y":0,"w":64}"#, "needs h"),
            (
                r#"{"x":0.5,"y":0,"w":64,"h":64}"#,
                "x must be a whole number",
            ),
            (
                r#"{"x":"0","y":0,"w":64,"h":64}"#,
                "x must be a whole number",
            ),
            (r#"{"x":0,"y":0,"w":99999999999,"h":64}"#, "w is too large"),
            ("[0,0,64,64]", "or null"),
            ("\"none\"", "or null"),
        ] {
            let error = read(text).unwrap_err();
            assert!(error.contains(part), "{text}: {error}");
        }
    }

    #[test]
    fn a_rectangle_must_lie_inside_the_frame_and_have_some_size() {
        let frame = (6224, 4168);
        assert_eq!(rect(58, 0, 6166, 4158).check(frame), Ok(()));
        assert_eq!(rect(0, 0, 6224, 4168).check(frame), Ok(()));
        assert_eq!(rect(6192, 4136, 32, 32).check(frame), Ok(()));
        for (bad, part) in [
            (rect(0, 0, 31, 4168), "at least 32"),
            (rect(0, 0, 6224, 0), "at least 32"),
            (rect(59, 0, 6166, 4158), "does not lie inside"),
            (rect(0, 11, 6224, 4158), "does not lie inside"),
            (rect(7000, 0, 64, 64), "does not lie inside"),
            (rect(u32::MAX, 0, 64, 64), "does not lie inside"),
        ] {
            let error = bad.check(frame).unwrap_err();
            assert!(error.contains(part), "{bad:?}: {error}");
        }
        assert!(rect(0, 0, 6224, 4168).is_whole(frame));
        assert!(!rect(0, 0, 6224, 4167).is_whole(frame));
        assert!(!rect(1, 0, 6223, 4168).is_whole(frame));
    }

    #[test]
    fn it_is_stored_as_json_and_read_back() {
        let crop = rect(58, 0, 6166, 4158);
        assert_eq!(crop.to_stored(), r#"{"x":58,"y":0,"w":6166,"h":4158}"#);
        assert_eq!(
            serde_json::from_str::<CropRect>(&crop.to_stored()).unwrap(),
            crop
        );
    }
}

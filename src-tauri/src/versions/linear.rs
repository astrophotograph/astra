//! The linear half of a refined pass, kept so a refined version can be
//! given another stretch without the GPU machine doing its part again.
//!
//! What is kept is the calibrated, sharpened float FITS the service
//! answered with, bit for bit, in a small container:
//!
//! ```text
//! "ALIN"            magic
//! u8                container version (1)
//! u8                codec (1: bytes of each number grouped, then zstd)
//! u8                bytes per number in the data unit (4 for 32-bit float)
//! u8                0
//! u64 LE            length of the FITS header blocks
//! u64 LE            length of the data unit as fetched
//! header blocks     as fetched
//! data unit         through the codec
//! ```
//!
//! Float data hardly compresses as it stands (1.2x). Grouping the bytes of
//! each number first (all first bytes, then all second bytes...) puts the
//! near-constant exponent bytes together: 1.35x to 1.5x on the service's
//! files, losing nothing. The number width is in the container so a
//! 16-bit form can be read by the same code if disk ever matters.

const MAGIC: &[u8; 4] = b"ALIN";
const VERSION: u8 = 1;
const CODEC_SHUFFLE_ZSTD: u8 = 1;
const PREFIX: usize = 4 + 4 + 8 + 8;
const BLOCK: usize = 2880;
const CARD: usize = 80;
/// Fast and within a few percent of the higher levels on shuffled floats.
const LEVEL: i32 = 3;

/// The content type the packed file is stored under.
pub const CONTENT_TYPE: &str = "application/x-astra-linear";

/// Where a FITS file's primary header ends, and the width in bytes of the
/// numbers after it. `None` for bytes that are not a FITS file.
fn header_of(fits: &[u8]) -> Option<(usize, usize)> {
    if !fits.starts_with(b"SIMPLE") {
        return None;
    }
    let mut width = None;
    for (index, card) in fits.chunks_exact(CARD).enumerate() {
        if card.starts_with(b"BITPIX  =") {
            let value = std::str::from_utf8(&card[9..]).ok()?;
            let value = value.split('/').next()?.trim().parse::<i32>().ok()?;
            width = Some((value.unsigned_abs() / 8).max(1) as usize);
        }
        if card.starts_with(b"END") && card[3..].iter().all(|b| *b == b' ') {
            let end = ((index + 1) * CARD).div_ceil(BLOCK) * BLOCK;
            return (end <= fits.len()).then_some((end, width?));
        }
    }
    None
}

/// All first bytes of each `width`-byte number, then all second bytes, and
/// so on; what is left over when the length is no multiple stays last.
fn shuffle(data: &[u8], width: usize) -> Vec<u8> {
    let count = data.len() / width;
    let mut out = vec![0u8; data.len()];
    for (byte, plane) in out[..count * width]
        .chunks_exact_mut(count.max(1))
        .enumerate()
    {
        for (i, slot) in plane.iter_mut().enumerate() {
            *slot = data[i * width + byte];
        }
    }
    out[count * width..].copy_from_slice(&data[count * width..]);
    out
}

fn unshuffle(shuffled: &[u8], width: usize) -> Vec<u8> {
    let count = shuffled.len() / width;
    let mut out = vec![0u8; shuffled.len()];
    for (byte, plane) in shuffled[..count * width]
        .chunks_exact(count.max(1))
        .enumerate()
    {
        for (i, value) in plane.iter().enumerate() {
            out[i * width + byte] = *value;
        }
    }
    out[count * width..].copy_from_slice(&shuffled[count * width..]);
    out
}

/// A FITS file as the container above.
pub fn pack(fits: &[u8]) -> Result<Vec<u8>, String> {
    let (header, width) = header_of(fits).ok_or("the linear file is not a FITS file")?;
    let data = &fits[header..];
    let shuffled = shuffle(data, width);
    let packed =
        zstd::bulk::compress(&shuffled, LEVEL).map_err(|e| format!("pack the linear file: {e}"))?;
    let mut out = Vec::with_capacity(PREFIX + header + packed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&[VERSION, CODEC_SHUFFLE_ZSTD, width as u8, 0]);
    out.extend_from_slice(&(header as u64).to_le_bytes());
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    out.extend_from_slice(&fits[..header]);
    out.extend_from_slice(&packed);
    Ok(out)
}

/// The FITS file a container was made from, bit for bit.
pub fn unpack(packed: &[u8]) -> Result<Vec<u8>, String> {
    if packed.len() < PREFIX || &packed[..4] != MAGIC {
        return Err("not a kept linear file".to_string());
    }
    let (version, codec, width) = (packed[4], packed[5], packed[6] as usize);
    if version != VERSION || codec != CODEC_SHUFFLE_ZSTD || width == 0 {
        return Err(format!(
            "a kept linear file of a form this build does not read (version {version}, codec {codec})"
        ));
    }
    let number = |at: usize| {
        u64::from_le_bytes(packed[at..at + 8].try_into().expect("eight bytes")) as usize
    };
    let (header, length) = (number(8), number(16));
    let body = packed
        .get(PREFIX..)
        .filter(|rest| rest.len() >= header)
        .ok_or("the kept linear file is cut short")?;
    let shuffled = zstd::bulk::decompress(&body[header..], length)
        .map_err(|e| format!("the kept linear file is cut short or damaged: {e}"))?;
    if shuffled.len() != length {
        return Err("the kept linear file is cut short".to_string());
    }
    let mut out = Vec::with_capacity(header + length);
    out.extend_from_slice(&body[..header]);
    out.extend_from_slice(&unshuffle(&shuffled, width));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A float FITS file of that shape: one header block, the data unit
    /// padded to a whole block.
    pub(crate) fn fits(width: usize, height: usize) -> Vec<u8> {
        let mut header = String::new();
        for card in [
            "SIMPLE  =                    T".to_string(),
            "BITPIX  =                  -32 / 32-bit float".to_string(),
            "NAXIS   =                    3".to_string(),
            format!("NAXIS1  = {width:>20}"),
            format!("NAXIS2  = {height:>20}"),
            "NAXIS3  =                    3".to_string(),
            "END".to_string(),
        ] {
            header.push_str(&format!("{card:<80}"));
        }
        let mut out = format!("{header:<2880}").into_bytes();
        for i in 0..width * height * 3 {
            let value = 0.001 + (i % 977) as f32 * 1.0e-5 + (i as f32).sin() * 1.0e-6;
            out.extend_from_slice(&value.to_be_bytes());
        }
        out.resize(out.len().div_ceil(BLOCK) * BLOCK, 0);
        out
    }

    #[test]
    fn a_packed_file_comes_back_bit_for_bit_and_smaller() {
        let original = fits(120, 90);
        let packed = pack(&original).unwrap();
        assert!(
            packed.len() < original.len(),
            "{} against {}",
            packed.len(),
            original.len()
        );
        assert_eq!(unpack(&packed).unwrap(), original);
    }

    #[test]
    fn a_length_that_is_no_multiple_of_the_number_width_survives() {
        let mut original = fits(7, 5);
        original.extend_from_slice(&[1, 2, 3]);
        assert_eq!(unpack(&pack(&original).unwrap()).unwrap(), original);
    }

    #[test]
    fn what_is_not_a_kept_file_is_refused_with_a_reason() {
        assert!(pack(b"not a FITS file").unwrap_err().contains("not a FITS"));
        let packed = pack(&fits(40, 30)).unwrap();

        let mut wrong = packed.clone();
        wrong[0] = b'X';
        assert!(unpack(&wrong).unwrap_err().contains("not a kept linear"));

        let cut = &packed[..packed.len() - 40];
        assert!(unpack(cut).unwrap_err().contains("cut short"));
        assert!(unpack(&packed[..10]).unwrap_err().contains("not a kept"));

        let mut newer = packed;
        newer[4] = 9;
        assert!(unpack(&newer).unwrap_err().contains("does not read"));
    }
}

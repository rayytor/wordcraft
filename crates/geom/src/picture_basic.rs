//! The small stand-in for `picture` that a program gets with the `image-basic` feature alone: PNG
//! and JPEG only, decoded by the `image` crate, without the suite's own codecs and what they bring
//! (WebP, TIFF, OpenEXR, DDS, JPEG XL…). The names and rules are those of `picture.rs`, as far as
//! layout and rendering use them; any other format is [`Refusal::NotAPicture`].

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// Why a picture isn't decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not a raster picture this build decodes.
    NotAPicture,
    /// A kind of picture that is never decoded, because its decoder can't be held to a budget.
    Unsupported(&'static str),
    /// Decoding would exceed the memory budget or size arithmetic overflowed.
    TooLarge { width: u32, height: u32 },
    /// The header or data is damaged, or the decoder rejects the input.
    Broken(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotAPicture => f.write_str("not a supported picture (PNG or JPEG)"),
            Refusal::Unsupported(what) => f.write_str(what),
            Refusal::TooLarge { width, height } => write!(f, "the picture is too large ({width} × {height} pixels)"),
            Refusal::Broken(why) => write!(f, "the picture is damaged ({why})"),
        }
    }
}

impl std::error::Error for Refusal {}

fn broken(e: impl std::fmt::Display) -> Refusal {
    Refusal::Broken(e.to_string())
}

/// What a picture's header says: its format, its size and the memory decoding it takes.
#[derive(Clone, Debug)]
pub struct Probe<'a> {
    bytes: &'a [u8],
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    peak: u64,
    alpha: bool,
}

/// Read a picture's header: PNG or JPEG.
///
/// # Errors
///
/// Returns `Refusal::NotAPicture` for any other format, `Refusal::TooLarge` on size arithmetic
/// overflow and `Refusal::Broken` for a header that can't be read.
pub fn probe(bytes: &[u8]) -> Result<Probe<'_>, Refusal> {
    let format = image::guess_format(bytes).map_err(|_| Refusal::NotAPicture)?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err(Refusal::NotAPicture);
    }
    let decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().map_err(broken)?;
    let ((width, height), color) = (decoder.dimensions(), decoder.color_type());
    if width == 0 || height == 0 {
        return Err(Refusal::Broken("it has no pixels".into()));
    }
    let peak = peak_bytes(width, height, color, format).ok_or(Refusal::TooLarge { width, height })?;
    Ok(Probe { bytes, format, width, height, peak, alpha: color.has_alpha() })
}

/// Bytes decoding holds at its peak: the decoder's output (beside a progressive JPEG's
/// coefficients, two bytes a sample in whole blocks), then the output beside its RGBA8 conversion,
/// then that beside a premultiplied copy. None on overflow.
fn peak_bytes(width: u32, height: u32, color: image::ColorType, format: ImageFormat) -> Option<u64> {
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    let native = u64::from(color.bytes_per_pixel());
    let held = if format == ImageFormat::Jpeg {
        (u64::from(width) + 15).checked_mul(u64::from(height) + 15)?.checked_mul(2 * u64::from(color.channel_count().max(4)))?
    } else {
        0
    };
    let decoding = pixels.checked_mul(native)?.checked_add(held)?;
    let converting = pixels.checked_mul(native + 4)?;
    Some(decoding.max(converting).max(pixels.checked_mul(8)?))
}

impl Probe<'_> {
    /// Bytes decoding takes at its peak.
    pub fn peak_bytes(&self) -> u64 {
        self.peak
    }

    /// Whether the picture has transparency, from its header.
    pub fn has_alpha(&self) -> bool {
        self.alpha
    }

    /// Whether decoding fits `budget` bytes.
    pub fn fits(&self, budget: u64) -> bool {
        self.peak <= budget
    }

    /// Decode, refused before anything is allocated when the peak would pass `budget` bytes.
    ///
    /// # Errors
    ///
    /// Returns `Refusal::TooLarge` when the picture does not fit `budget`, and `Refusal::Broken`
    /// when the decoder refuses it.
    pub fn decode(&self, budget: u64) -> Result<DynamicImage, Refusal> {
        if !self.fits(budget) {
            return Err(Refusal::TooLarge { width: self.width, height: self.height });
        }
        let mut limits = Limits::default();
        limits.max_image_width = Some(self.width);
        limits.max_image_height = Some(self.height);
        limits.max_alloc = Some(budget);
        let mut reader = ImageReader::with_format(Cursor::new(self.bytes), self.format);
        reader.limits(limits);
        reader.decode().map_err(broken)
    }
}

/// [`probe`], then [`Probe::decode`] within `budget` bytes.
///
/// # Errors
///
/// Returns the probing or decoding `Refusal`.
pub fn decode(bytes: &[u8], budget: u64) -> Result<DynamicImage, Refusal> {
    probe(bytes)?.decode(budget)
}

/// Read `(width, height)` from a picture's header without decoding pixels.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    probe(bytes).ok().map(|p| (p.width, p.height))
}

/// Encode `img` as PNG.
///
/// # Errors
///
/// The encoder's message.
pub fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, String> {
    encode_format(img, ImageFormat::Png)
}

/// Encode `img` in `format` (PNG or JPEG).
///
/// # Errors
///
/// The encoder's message.
pub fn encode_format(img: &DynamicImage, format: ImageFormat) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, format).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Encode tightly-packed RGB8 pixels as JPEG at `quality` (1..=100).
///
/// # Errors
///
/// The encoder's message.
pub fn encode_jpeg(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
        .encode(rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Why a picture can't be drawn, as strict export reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawFailure {
    /// A picture format we know, but it doesn't decode (damaged, truncated, too large).
    Undecodable,
    /// Bytes that are not a picture format we draw.
    UnsupportedFormat,
}

impl DrawFailure {
    /// The words reports use.
    pub fn label(self) -> &'static str {
        match self {
            DrawFailure::Undecodable => "undecodable",
            DrawFailure::UnsupportedFormat => "unsupported format",
        }
    }
}

impl From<&Refusal> for DrawFailure {
    fn from(r: &Refusal) -> Self {
        match r {
            Refusal::NotAPicture | Refusal::Unsupported(_) => DrawFailure::UnsupportedFormat,
            Refusal::TooLarge { .. } | Refusal::Broken(_) => DrawFailure::Undecodable,
        }
    }
}

/// Decode a picture for drawing, within `budget` bytes and at most `max_side` pixels a side.
///
/// # Errors
///
/// Returns the probing or decoding `Refusal`, and `Refusal::Broken` for a side past `max_side`.
pub fn decode_for_drawing(bytes: &[u8], budget: u64, max_side: u32) -> Result<DynamicImage, Refusal> {
    let p = probe(bytes)?;
    if p.width > max_side || p.height > max_side {
        return Err(Refusal::Broken("it has no pixels or a side past the limit".into()));
    }
    p.decode(budget)
}

/// Largest page-background picture the page raster draws, in pixels (hostile files).
pub const MAX_BACKGROUND_PIXELS: u64 = 64 * 1024 * 1024;

/// The pixel size of a page-background picture the page raster draws, or None when it leaves the
/// background out.
pub fn background_size(bytes: &[u8]) -> Option<(u32, u32)> {
    dimensions(bytes).filter(|&(w, h)| u64::from(w) * u64::from(h) <= MAX_BACKGROUND_PIXELS)
}

/// Whether a picture decodes for drawing.
///
/// # Errors
///
/// Why it doesn't.
pub fn check_for_drawing(bytes: &[u8], max_side: u32) -> Result<(), DrawFailure> {
    decode_for_drawing(bytes, crate::MAX_DECODED_BYTES, max_side).map(|_| ()).map_err(|r| DrawFailure::from(&r))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(format: ImageFormat, img: impl Into<DynamicImage>) -> Vec<u8> {
        encode_format(&img.into(), format).unwrap()
    }

    #[test]
    fn png_and_jpeg_are_read_and_a_budget_is_kept() {
        let clear = picture(ImageFormat::Png, image::RgbaImage::from_pixel(4, 3, image::Rgba([9, 8, 7, 100])));
        let p = probe(&clear).unwrap();
        assert_eq!((p.format, p.width, p.height, p.has_alpha()), (ImageFormat::Png, 4, 3, true));
        assert_eq!(decode_for_drawing(&clear, 1 << 20, 100).unwrap().to_rgba8().get_pixel(1, 1).0, [9, 8, 7, 100]);
        assert_eq!(p.decode(10), Err(Refusal::TooLarge { width: 4, height: 3 }));

        let photo = picture(ImageFormat::Jpeg, image::RgbImage::from_pixel(20, 10, image::Rgb([200, 0, 0])));
        assert_eq!(dimensions(&photo), Some((20, 10)));
        assert!(!probe(&photo).unwrap().has_alpha());
        assert_eq!(check_for_drawing(&photo, 10), Err(DrawFailure::Undecodable));
        assert_eq!(check_for_drawing(&photo, 100), Ok(()));
    }

    #[test]
    fn other_formats_and_damaged_files_are_refused() {
        assert_eq!(probe(b"GIF89a\x01\0\x01\0\0\0\0").unwrap_err(), Refusal::NotAPicture);
        assert_eq!(probe(b"plain text").unwrap_err(), Refusal::NotAPicture);
        assert_eq!(check_for_drawing(b"\x89PNG\r\n\x1a\nxx", 100), Err(DrawFailure::Undecodable));
    }
}

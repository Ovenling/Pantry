//! Translate packed Windows bitmaps to Pantry's PNG fallback. The DIBV5
//! masks and top-down BGRA layout match the Rolling Pin clipboard format.
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, codecs::bmp::BmpDecoder};
use pantry_core::MAX_IMAGE_BYTES;
use pantry_transfer::MAX_PIXELS;
use std::io::Cursor;

pub const HEADER: usize = 124;
pub const MAX_DIB: usize = MAX_PIXELS as usize * 4 + 4096;

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DIB as u64);
    limits.max_image_width = Some(65535);
    limits.max_image_height = Some(65535);
    limits
}

fn check(decoder: &impl ImageDecoder) -> Result<(), String> {
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > MAX_PIXELS
        || decoder.total_bytes() > MAX_DIB as u64
    {
        return Err("Empty or oversized Windows bitmap.".into());
    }
    Ok(())
}

pub fn to_png(mut bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    // The image BMP decoder expects external masks even for V4/V5 headers.
    // Retain the common 56-byte prefix immediately before the pixel array.
    let start = if matches!(bytes.get(..4), Some([108 | 124, 0, 0, 0]))
        && bytes.len() >= usize::from(bytes[0])
        && bytes[16..20] == 3u32.to_le_bytes()
    {
        let start = usize::from(bytes[0]) - 56;
        bytes.copy_within(..56, start);
        bytes[start] = 56;
        start
    } else {
        0
    };
    let mut decoder = BmpDecoder::new_without_file_header(Cursor::new(&bytes[start..]))
        .map_err(|e| e.to_string())?;
    check(&decoder)?;
    decoder.set_limits(limits()).map_err(|e| e.to_string())?;
    let image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    if png.get_ref().len() > MAX_IMAGE_BYTES {
        return Err("Windows bitmap exceeds Pantry's image limit.".into());
    }
    Ok(png.into_inner())
}

pub fn from_png(png: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    reader.limits(limits());
    let decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    check(&decoder)?;
    let rgba = DynamicImage::from_decoder(decoder)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let pixels = rgba.as_raw();
    let mut result = vec![0; HEADER + pixels.len()];
    for (offset, value) in [
        (0, HEADER as u32),
        (4, rgba.width()),
        (8, rgba.height().wrapping_neg()),
        (12, (32 << 16) | 1),
        (16, 3),
        (20, pixels.len() as u32),
        (40, 0x00ff_0000),
        (44, 0x0000_ff00),
        (48, 0x0000_00ff),
        (52, 0xff00_0000),
        (56, 0x7352_4742),
        (108, 4),
    ] {
        result[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (dst, src) in result[HEADER..]
        .chunks_exact_mut(4)
        .zip(pixels.chunks_exact(4))
    {
        dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v5_round_trip_keeps_rows_colors_and_alpha() {
        let image = image::RgbaImage::from_raw(1, 2, vec![240, 7, 0, 128, 5, 0, 255, 40]).unwrap();
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let dib = from_png(bytes.get_ref()).unwrap();
        assert_eq!(&dib[HEADER..], &[0, 7, 240, 128, 255, 0, 5, 40]);
        let png = to_png(dib).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().into_rgba8(), image);
    }

    #[test]
    fn bottom_up_24_bit_rows_are_padded() {
        let mut dib = vec![0; 48];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 2;
        dib[12] = 1;
        dib[14] = 24;
        dib[40..].copy_from_slice(&[255, 0, 0, 0, 0, 0, 255, 0]);
        let png = to_png(dib).unwrap();
        assert_eq!(
            image::load_from_memory(&png).unwrap().into_rgba8().as_raw(),
            &[255, 0, 0, 255, 0, 0, 255, 255]
        );
    }
}

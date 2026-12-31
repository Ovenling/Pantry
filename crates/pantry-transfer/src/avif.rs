use crate::{MAX_IMAGE_BYTES, MAX_IMAGE_DIMENSION, MAX_PIXELS, TransferError};
use image::{DynamicImage, RgbaImage, metadata::Orientation};
use std::{
    ffi::{c_int, c_void},
    ptr::NonNull,
};

#[repr(C)]
#[derive(Default)]
struct ImageInfo {
    width: u32,
    height: u32,
    crop_x: u32,
    crop_y: u32,
    crop_width: u32,
    crop_height: u32,
    rotation: u8,
    mirror: u8,
}

unsafe extern "C" {
    fn pantry_avif_matches(bytes: *const u8, size: usize) -> c_int;
    fn pantry_avif_open(
        bytes: *const u8,
        size: usize,
        max_pixels: u32,
        max_dimension: u32,
        info: *mut ImageInfo,
    ) -> *mut c_void;
    fn pantry_avif_rgba(decoder: *const c_void, pixels: *mut u8, size: usize) -> c_int;
    fn avifDecoderDestroy(decoder: *mut c_void);
}

struct Decoder(NonNull<c_void>);

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: The handle is owned by this guard and is destroyed once.
        unsafe { avifDecoderDestroy(self.0.as_ptr()) };
    }
}

pub fn is_avif(bytes: &[u8]) -> bool {
    // SAFETY: The probe reads only the supplied slice during the call.
    unsafe { pantry_avif_matches(bytes.as_ptr(), bytes.len()) != 0 }
}

pub fn decode_avif(bytes: &[u8]) -> Result<DynamicImage, TransferError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(TransferError::TooLarge);
    }
    let mut info = ImageInfo::default();
    // SAFETY: The decoder borrows bytes until its guard drops within this
    // function. The shim writes one ImageInfo on success.
    let decoder = unsafe {
        pantry_avif_open(
            bytes.as_ptr(),
            bytes.len(),
            MAX_PIXELS as u32,
            MAX_IMAGE_DIMENSION,
            &mut info,
        )
    };
    let decoder = Decoder(NonNull::new(decoder).ok_or(TransferError::InvalidImage)?);
    let pixels = u64::from(info.width) * u64::from(info.height);
    if pixels == 0 || pixels > MAX_PIXELS {
        return Err(TransferError::TooLarge);
    }
    let mut rgba = vec![0; pixels as usize * 4];
    // SAFETY: The decoder is live and the shim checks the writable slice
    // length against the decoded dimensions before writing RGBA pixels.
    if unsafe { pantry_avif_rgba(decoder.0.as_ptr(), rgba.as_mut_ptr(), rgba.len()) } == 0 {
        return Err(TransferError::InvalidImage);
    }
    drop(decoder);
    let rgba =
        RgbaImage::from_raw(info.width, info.height, rgba).ok_or(TransferError::InvalidImage)?;
    let mut image = DynamicImage::ImageRgba8(rgba);
    if (info.width, info.height) != (info.crop_width, info.crop_height) {
        image = image.crop_imm(info.crop_x, info.crop_y, info.crop_width, info.crop_height);
    }
    // The container specifies crop, counterclockwise rotation, then mirroring.
    let orientation = match (info.rotation, info.mirror) {
        (0, 0) => Orientation::NoTransforms,
        (1, 0) => Orientation::Rotate270,
        (2, 0) => Orientation::Rotate180,
        (3, 0) => Orientation::Rotate90,
        (0, 1) | (2, 2) => Orientation::FlipVertical,
        (0, 2) | (2, 1) => Orientation::FlipHorizontal,
        (1, 1) | (3, 2) => Orientation::Rotate90FlipH,
        (1, 2) | (3, 1) => Orientation::Rotate270FlipH,
        _ => return Err(TransferError::InvalidImage),
    };
    image.apply_orientation(orientation);
    Ok(image)
}

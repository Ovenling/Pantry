//! Decode an oriented still image without unpacking container metadata.
use super::{MAX_IMAGE_ALLOC, MAX_IMAGE_DIMENSION, MAX_PIXELS, TransferError};
use image::{DynamicImage, ImageBuffer, Luma, LumaA, Pixel, Rgb, Rgba};
use jxl_bitstream::container::{ContainerParser, ParseEvent};
use jxl_oxide::{
    AllocTracker, EnumColourEncoding, FrameBufferSample, ImageStream, InitializeResult, JxlImage,
    RenderingIntent, color::ColourEncoding,
};
use pantry_core::MAX_IMAGE_BYTES;
use std::borrow::Cow;

const BARE_SIGNATURE: &[u8] = b"\xFF\x0A";
const CONTAINER_SIGNATURE: &[u8] = b"\0\0\0\x0CJXL \x0D\x0A\x87\x0A";
const INPUT_CHUNK_SIZE: usize = 4096;

pub fn is_jpeg_xl(bytes: &[u8]) -> bool {
    bytes.starts_with(BARE_SIGNATURE) || bytes.starts_with(CONTAINER_SIGNATURE)
}

fn codestream(bytes: &[u8]) -> Result<Cow<'_, [u8]>, TransferError> {
    if bytes.starts_with(BARE_SIGNATURE) {
        return Ok(Cow::Borrowed(bytes));
    }
    if !bytes.starts_with(CONTAINER_SIGNATURE) {
        return Err(TransferError::InvalidImage);
    }
    // Only pass image data to the decoder. Compressed metadata boxes can be
    // much larger than the original file once expanded.
    let mut parser = ContainerParser::new();
    let mut stream = Cow::Borrowed(&[][..]);
    for event in parser.feed_bytes(bytes) {
        if let ParseEvent::Codestream(part) = event.map_err(|_| TransferError::InvalidImage)? {
            if stream.is_empty() {
                stream = Cow::Borrowed(part);
            } else {
                stream.to_mut().extend_from_slice(part);
            }
        }
    }
    if !stream.starts_with(BARE_SIGNATURE) {
        return Err(TransferError::InvalidImage);
    }
    Ok(stream)
}

/// Decode the first displayed frame for still previews and PNG compatibility.
pub fn decode_jpeg_xl(bytes: &[u8]) -> Result<DynamicImage, TransferError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(TransferError::TooLarge);
    }
    let codestream = codestream(bytes)?;
    let tracker = AllocTracker::with_limit(MAX_IMAGE_ALLOC);
    let mut header = JxlImage::builder()
        .alloc_tracker(tracker.clone())
        .build_uninit();
    let mut consumed = 0;
    let mut end = INPUT_CHUNK_SIZE.min(codestream.len());
    let mut decoder = loop {
        consumed += header
            .feed_bytes(&codestream[consumed..end])
            .map_err(|_| TransferError::InvalidImage)?;
        match header.try_init().map_err(|_| TransferError::InvalidImage)? {
            InitializeResult::Initialized(decoder) => break decoder,
            InitializeResult::NeedMoreData(_) if end == codestream.len() => {
                return Err(TransferError::InvalidImage);
            }
            InitializeResult::NeedMoreData(next) => {
                header = next;
                // Header parsing restarts on each attempt, including any ICC data.
                end = (end * 2).min(codestream.len());
            }
        }
    };
    let (width, height) = (decoder.width(), decoder.height());
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0
        || pixels > MAX_PIXELS
        || width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
    {
        return Err(TransferError::TooLarge);
    }

    let intent = match &decoder.image_header().metadata.colour_encoding {
        ColourEncoding::Enum(encoding) => encoding.rendering_intent,
        ColourEncoding::IccProfile(_) => RenderingIntent::Relative,
    };
    let encoding = if decoder.pixel_format().is_grayscale() {
        EnumColourEncoding::gray_srgb(intent)
    } else {
        EnumColourEncoding::srgb(intent)
    };
    decoder.request_color_encoding(encoding);
    let metadata = &decoder.image_header().metadata;
    let wide = metadata.bit_depth.bits_per_sample() > 8
        || metadata
            .ec_info
            .iter()
            .any(|channel| channel.is_alpha() && channel.bit_depth.bits_per_sample() > 8);
    let channels = decoder.pixel_format().channels();
    let output_bytes = pixels as usize * channels * if wide { 2 } else { 1 };
    tracker
        .shrink_limit(output_bytes)
        .map_err(|_| TransferError::TooLarge)?;

    let mut chunks = codestream[consumed..].chunks(INPUT_CHUNK_SIZE);
    while decoder.num_loaded_keyframes() == 0 {
        let chunk = chunks.next().ok_or(TransferError::InvalidImage)?;
        decoder
            .feed_bytes(chunk)
            .map_err(|_| TransferError::InvalidImage)?;
    }
    let render = decoder
        .render_frame(0)
        .map_err(|_| TransferError::InvalidImage)?;
    // The stream applies the codestream orientation, including mirrored axes.
    let stream = render.stream();
    if stream.width() != width
        || stream.height() != height
        || stream.channels() as usize != channels
    {
        return Err(TransferError::InvalidImage);
    }
    match (wide, channels) {
        (false, 1) => read_pixels::<Luma<u8>>(stream),
        (false, 2) => read_pixels::<LumaA<u8>>(stream),
        (false, 3) => read_pixels::<Rgb<u8>>(stream),
        (false, 4) => read_pixels::<Rgba<u8>>(stream),
        (true, 1) => read_pixels::<Luma<u16>>(stream),
        (true, 2) => read_pixels::<LumaA<u16>>(stream),
        (true, 3) => read_pixels::<Rgb<u16>>(stream),
        (true, 4) => read_pixels::<Rgba<u16>>(stream),
        _ => Err(TransferError::InvalidImage),
    }
}

fn read_pixels<P: Pixel>(mut stream: ImageStream<'_>) -> Result<DynamicImage, TransferError>
where
    P::Subpixel: FrameBufferSample,
    DynamicImage: From<ImageBuffer<P, Vec<P::Subpixel>>>,
{
    let (width, height) = (stream.width(), stream.height());
    let samples = width as usize * height as usize * stream.channels() as usize;
    let mut pixels = vec![P::Subpixel::default(); samples];
    if stream.write_to_buffer(&mut pixels) != samples {
        return Err(TransferError::InvalidImage);
    }
    ImageBuffer::from_raw(width, height, pixels)
        .map(DynamicImage::from)
        .ok_or(TransferError::InvalidImage)
}

//! Waveform and embedded album art previews, prepared on the thumbnail worker.
use image::{DynamicImage, Rgba, RgbaImage, imageops::FilterType};
use lofty::file::TaggedFileExt;
use pantry_core::Content;
use std::{
    fs::File,
    path::Path,
    time::{Duration, Instant},
};
use symphonia::core::{
    audio::sample::Sample,
    codecs::audio::AudioDecoderOptions,
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

pub(crate) fn content_is_audio(content: &Content) -> bool {
    matches!(content, Content::Reference { path, directory: false } if is_audio(path))
}

pub(crate) fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "aiff" | "wma"
            )
        })
}

pub(crate) fn thumbnail(
    path: &Path,
    compact: bool,
    edge: u32,
    audio_width: u32,
) -> Option<(egui::ColorImage, bool)> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 * 1024 {
        return None;
    }
    let wave = decode_peaks(path)?;
    let cover = album_cover(path);
    let has_cover = cover.is_some();
    let rendered = if compact {
        row(&wave, cover.as_ref(), audio_width)
    } else {
        square(&wave, cover.as_ref(), edge)
    };
    Some((
        egui::ColorImage::from_rgba_unmultiplied(
            [rendered.width() as usize, rendered.height() as usize],
            rendered.as_raw(),
        ),
        has_cover,
    ))
}

fn album_cover(path: &Path) -> Option<DynamicImage> {
    let tagged = lofty::read_from_path(path).ok()?;
    let bytes = tagged
        .tags()
        .iter()
        .flat_map(|tag| tag.pictures())
        .map(|picture| picture.data())
        .find(|bytes| bytes.len() <= 32 * 1024 * 1024)?;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 32 * 1024 * 1024 {
        return None;
    }
    image::load_from_memory(bytes)
        .ok()
        .map(|image| image.thumbnail(512, 512))
}

fn decode_peaks(path: &Path) -> Option<Vec<f32>> {
    let file = Box::new(File::open(path).ok()?);
    let mss = MediaSourceStream::new(file, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(
            track.codec_params.as_ref()?.audio()?,
            &AudioDecoderOptions::default(),
        )
        .ok()?;
    // Bounded running envelope. When full, merge pairs and double the stride.
    // This covers the entire decoded track without retaining PCM in memory.
    let mut peaks = Vec::<f32>::with_capacity(4096);
    let mut stride = 512usize;
    let mut frames_in_bucket = 0usize;
    let mut peak = 0.0f32;
    let mut samples = Vec::<f32>::new();
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        let Some(packet) = format.next_packet().ok()? else {
            break;
        };
        if packet.track_id != track_id {
            continue;
        }
        let buffer = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            Err(Error::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let channels = buffer.spec().channels().count().max(1);
        samples.resize(buffer.samples_interleaved(), f32::MID);
        buffer.copy_to_slice_interleaved(&mut samples);
        for frame in samples.chunks(channels) {
            peak = peak.max(frame.iter().map(|s| s.abs()).fold(0.0, f32::max));
            frames_in_bucket += 1;
            if frames_in_bucket == stride {
                peaks.push(peak.min(1.0));
                peak = 0.0;
                frames_in_bucket = 0;
                if peaks.len() == 4096 {
                    peaks = peaks.chunks(2).map(|pair| pair[0].max(pair[1])).collect();
                    stride *= 2;
                }
            }
        }
    }
    if frames_in_bucket > 0 {
        peaks.push(peak.min(1.0));
    }
    (!peaks.is_empty()).then_some(peaks)
}

fn square(wave: &[f32], cover: Option<&DynamicImage>, edge: u32) -> RgbaImage {
    let edge = edge.clamp(64, 512);
    let mut result = if let Some(cover) = cover {
        cover
            .resize_to_fill(edge, edge, FilterType::Lanczos3)
            .to_rgba8()
    } else {
        RgbaImage::from_pixel(edge, edge, Rgba([35, 39, 46, 255]))
    };
    if cover.is_some() {
        // Keep the album art visible while giving the bars a quiet backdrop.
        for y in edge * 198 / 512..edge * 314 / 512 {
            for x in 0..edge {
                let pixel = result.get_pixel_mut(x, y);
                for channel in &mut pixel.0[..3] {
                    *channel = ((*channel as u16 * 3) / 5) as u8;
                }
            }
        }
    }
    let count = ((edge / 11).clamp(12, 47) * 2 / 3) as usize;
    draw_bars(
        &mut result,
        wave,
        count,
        (
            edge * 20 / 512,
            edge / 2,
            edge * 472 / 512,
            edge * 100 / 512,
        ),
    );
    result
}

fn row(wave: &[f32], cover: Option<&DynamicImage>, width: u32) -> RgbaImage {
    // Two physical pixels per logical pixel keeps the thin waveform legible.
    let width = width.clamp(320, 640);
    let mut result = RgbaImage::new(width, 84);
    let wave_x = if cover.is_some() { 84 } else { 0 };
    let bar_left = wave_x + 12;
    let bar_right = width.saturating_sub(12).max(bar_left + 1);
    let count = (((bar_right - bar_left) / 9).clamp(16, 64) * 2 / 3) as usize;
    draw_bars(&mut result, wave, count, (bar_left, 24, bar_right, 33));
    if let Some(cover) = cover {
        let art = cover
            .resize_to_fill(84, 84, FilterType::Lanczos3)
            .to_rgba8();
        image::imageops::overlay(&mut result, &art, 0, 0);
    }
    result
}

fn draw_bars(canvas: &mut RgbaImage, wave: &[f32], count: usize, area: (u32, u32, u32, u32)) {
    let (left, center_y, right, max_height) = area;
    let amplitudes = amplitudes(wave, count);
    let pitch = (right - left) as f32 / count as f32;
    let width = (pitch * 0.48).round().max(2.0) as u32;
    for (index, amplitude) in amplitudes.into_iter().enumerate() {
        let x = left + (index as f32 * pitch + (pitch - width as f32) * 0.5).round() as u32;
        let height = (4.0 + amplitude * (max_height - 4) as f32).round() as u32;
        let top = center_y.saturating_sub(height / 2);
        let bottom = (top + height).min(canvas.height());
        for y in top..bottom {
            for px in x..(x + width).min(canvas.width()) {
                // One-pixel end caps keep narrow bars rounded at small sizes.
                if (y == top || y + 1 == bottom) && (px == x || px + 1 == x + width) {
                    continue;
                }
                canvas.put_pixel(px, y, Rgba([136, 216, 240, 255]));
            }
        }
    }
}

fn amplitudes(wave: &[f32], count: usize) -> Vec<f32> {
    (0..count)
        .map(|bar| {
            let start = bar * wave.len() / count;
            let end = ((bar + 1) * wave.len() / count).max(start + 1);
            wave[start.min(wave.len() - 1)..end.min(wave.len())]
                .iter()
                .copied()
                .fold(0.0, f32::max)
                .powf(0.8)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_wav_into_bars_without_a_helper_process() {
        let path = std::env::temp_dir().join(format!("pantry-audio-{}.wav", uuid::Uuid::new_v4()));
        let samples: Vec<i16> = (0..8000)
            .map(|i| if i < 4000 { 2000 } else { 20000 })
            .collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + samples.len() as u32 * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
        for sample in samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(&path, wav).unwrap();
        let peaks = decode_peaks(&path).unwrap();
        assert!(peaks.len() > 10);
        assert!(peaks[0] < peaks[peaks.len() - 1] / 2.0);
        let (preview, cover) = thumbnail(&path, true, 128, 320).unwrap();
        assert_eq!(preview.size, [320, 84]);
        assert!(!cover);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn album_art_occupies_the_left_of_rows_and_bars_overlay_squares() {
        let peaks = [0.1, 0.7, 0.3, 0.9];
        let cover =
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(32, 32, Rgba([240, 20, 20, 255])));
        let row = row(&peaks, Some(&cover), 320);
        assert_eq!(row.get_pixel(0, 40).0, [240, 20, 20, 255]);
        assert_eq!(row.get_pixel(100, 70).0[3], 0);
        let square = square(&peaks, Some(&cover), 128);
        assert_eq!(square.dimensions(), (128, 128));
        assert!(square.pixels().any(|pixel| pixel.0[..3] == [136, 216, 240]));
    }
}

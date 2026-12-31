use super::{MAX_MANIFEST_BYTES, read_bounded, temporary_name, write_new};
use pantry_core::ImageFormat;
use std::{collections::HashSet, fs, path::Path, sync::Arc};

// Disposable, private per-shelf cache. Bump the version when decoder limits
// or validation rules change. Never rely on IDs, lengths or mtimes alone.
const IMAGE_CHECKS: &str = "image-checks-v1";

pub(super) struct ImageChecks {
    previous: HashSet<[u8; 32]>,
    current: HashSet<[u8; 32]>,
    pending: Vec<(ImageFormat, Arc<[u8]>)>,
}

impl ImageChecks {
    pub(super) fn read(directory: &Path) -> Self {
        let bytes =
            read_bounded(&directory.join(IMAGE_CHECKS), MAX_MANIFEST_BYTES).unwrap_or_default();
        Self {
            previous: bytes.as_chunks::<32>().0.iter().copied().collect(),
            current: HashSet::new(),
            pending: Vec::new(),
        }
    }

    pub(super) fn queue(&mut self, format: ImageFormat, data: Vec<u8>) -> Arc<[u8]> {
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        digest.update(format.extension().as_bytes());
        digest.update(&data);
        let key: [u8; 32] = digest.finish().as_ref().try_into().unwrap();
        let bytes: Arc<[u8]> = data.into();
        if self.current.insert(key) && !self.previous.contains(&key) {
            self.pending.push((format, bytes.clone()));
        }
        bytes
    }

    fn validate(&self) -> Result<(), String> {
        let check = |(format, bytes): &(ImageFormat, Arc<[u8]>)| {
            crate::linked_image::validate_format(bytes, *format)
                .map_err(|e| format!("Invalid stored {} image: {e}", format.extension()))
        };
        if self.pending.len() < 2 {
            return self.pending.iter().try_for_each(check);
        }
        // Avoid concurrent full-size allocations for large or complex images.
        // Only parallelize ordinary JPEGs and PNGs up to four megapixels.
        let mut small = Vec::new();
        for job in &self.pending {
            if matches!(job.0, ImageFormat::Png | ImageFormat::Jpeg)
                && image::ImageReader::new(std::io::Cursor::new(&job.1))
                    .with_guessed_format()
                    .ok()
                    .and_then(|reader| reader.into_dimensions().ok())
                    .is_some_and(|(w, h)| u64::from(w) * u64::from(h) <= 4 * 1024 * 1024)
            {
                small.push(job);
            } else {
                check(job)?;
            }
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
            .min(small.len());
        if workers < 2 {
            return small.into_iter().try_for_each(check);
        }
        let jobs = std::sync::Mutex::new(small.into_iter());
        let run = || loop {
            let Some(job) = jobs.lock().unwrap().next() else {
                return Ok::<(), String>(());
            };
            check(job)?;
        };
        std::thread::scope(|scope| {
            let handles: Vec<_> = (1..workers)
                .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, run).ok())
                .collect();
            run()?;
            for handle in handles {
                handle
                    .join()
                    .map_err(|_| "Image validation worker failed.")??;
            }
            Ok(())
        })
    }

    pub(super) fn finish(self, directory: &Path) -> Result<(), String> {
        self.validate()?;
        if self.previous == self.current {
            return Ok(());
        }
        let bytes: Vec<u8> = self.current.into_iter().flatten().collect();
        let temporary = directory.join(temporary_name());
        if write_new(&temporary, &bytes).is_ok() {
            let _ = fs::rename(temporary, directory.join(IMAGE_CHECKS));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tests::Directory;

    #[test]
    fn only_successfully_checked_bytes_and_formats_are_reused() {
        let root = Directory::new();
        let bytes = include_bytes!("../../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let mut checks = ImageChecks::read(&root.0);
        checks.queue(ImageFormat::Jxl, bytes.to_vec());
        checks.queue(ImageFormat::Jxl, bytes.to_vec());
        assert_eq!(checks.pending.len(), 1);
        checks.finish(&root.0).unwrap();

        let mut checks = ImageChecks::read(&root.0);
        checks.queue(ImageFormat::Jxl, bytes.to_vec());
        assert!(checks.pending.is_empty());
        checks.queue(ImageFormat::Jpeg, bytes.to_vec());
        assert_eq!(checks.pending.len(), 1);
        assert!(checks.finish(&root.0).is_err());

        let mut checks = ImageChecks::read(&root.0);
        checks.queue(ImageFormat::Jpeg, bytes.to_vec());
        assert_eq!(checks.pending.len(), 1);
        fs::write(root.0.join(IMAGE_CHECKS), b"broken").unwrap();
        let mut checks = ImageChecks::read(&root.0);
        checks.queue(ImageFormat::Jxl, bytes.to_vec());
        assert_eq!(checks.pending.len(), 1);
        checks.finish(&root.0).unwrap();
    }
}

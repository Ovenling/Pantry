//! Shelf-owned decoded thumbnails. Neither history nor native offers own these.
use crate::preview;
use pantry_core::{Content, Item};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread::JoinHandle,
    time::SystemTime,
};
use uuid::Uuid;

struct Entry {
    id: Uuid,
    edge: u32,
    compact: bool,
    audio_width: u32,
    source: Option<SourceStamp>,
    revision: u64,
    image: Option<Arc<egui::ColorImage>>,
    audio_cover: bool,
    expires: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceStamp {
    Immutable,
    File(Option<FileStamp>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified: Option<SystemTime>,
    readonly: bool,
    // Catch atomic replacement (even with preserved size/mtime), in-place
    // writes with restored mtime, and permission changes. Never include atime.
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
impl SourceStamp {
    /// Worker-only: no filesystem access in request/get or while hidden.
    fn read(item: &Item) -> Self {
        let Content::Reference { path, directory } = &item.content else {
            return Self::Immutable;
        };
        if std::env::var_os("PANTRY_PREVIEW_STATS").is_some() {
            eprintln!("pantry: Preview source check: {}.", item.id);
        }
        Self::File(
            std::fs::metadata(path)
                .ok()
                .filter(|m| if *directory { m.is_dir() } else { m.is_file() })
                .map(|m| {
                    #[cfg(unix)]
                    use std::os::unix::fs::MetadataExt;
                    FileStamp {
                        length: m.len(),
                        modified: m.modified().ok(),
                        readonly: m.permissions().readonly(),
                        #[cfg(unix)]
                        identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
                    }
                }),
        )
    }
}

pub struct Prepared {
    pub revision: u64,
    pub image: Option<Arc<egui::ColorImage>>,
    pub audio_cover: bool,
    pub unavailable: bool,
}
impl Entry {
    fn bytes(&self) -> usize {
        self.image
            .as_ref()
            .map_or(0, |image| image.pixels.len() * 4)
    }
}
#[derive(Default)]
struct Cache {
    entries: VecDeque<Entry>,
    bytes: usize,
}
impl Cache {
    #[cfg(test)]
    fn position(&self, id: Uuid, edge: u32, compact: bool) -> Option<usize> {
        self.position_variant(id, edge, compact, 0)
    }
    fn position_variant(
        &self,
        id: Uuid,
        edge: u32,
        compact: bool,
        audio_width: u32,
    ) -> Option<usize> {
        self.entries.iter().position(|e| {
            e.id == id
                && e.edge == edge
                && e.compact == compact
                && e.audio_width == audio_width
                && e.expires.is_none_or(|until| SystemTime::now() < until)
        })
    }
    #[cfg(test)]
    fn get(&mut self, id: Uuid, edge: u32, compact: bool) -> Option<Prepared> {
        self.get_variant(id, edge, compact, 0)
    }
    fn get_variant(
        &mut self,
        id: Uuid,
        edge: u32,
        compact: bool,
        audio_width: u32,
    ) -> Option<Prepared> {
        let index = self.position_variant(id, edge, compact, audio_width)?;
        let entry = self.entries.remove(index).unwrap();
        let result = Prepared {
            revision: entry.revision,
            image: entry.image.clone(),
            audio_cover: entry.audio_cover,
            unavailable: entry.source == Some(SourceStamp::File(None)),
        };
        self.entries.push_back(entry);
        Some(result)
    }
    fn insert(&mut self, entry: Entry) {
        // A changed source invalidates every old layout and density.
        self.entries.retain(|cached| {
            cached.id != entry.id
                || (cached.source == entry.source
                    && (cached.edge != entry.edge
                        || cached.compact != entry.compact
                        || cached.audio_width != entry.audio_width))
        });
        self.entries.push_back(entry);
        self.bytes = self.entries.iter().map(Entry::bytes).sum();
        if std::env::var_os("PANTRY_PREVIEW_STATS").is_some() {
            eprintln!(
                "pantry: Preview cache: {} bytes, {} entries.",
                self.bytes,
                self.entries.len()
            );
        }
    }
    // Give small thumbnails a separate LRU so a high-DPI visit cannot flush
    // every normal-density preview. The active viewport may exceed its pool.
    fn trim(
        &mut self,
        budget: usize,
        visible: &[Uuid],
        edge: u32,
        compact: bool,
        audio_width: u32,
    ) {
        if self.bytes <= budget {
            return;
        }
        for small in [true, false] {
            let in_pool = |entry: &Entry| (entry.bytes() <= 128 * 128 * 4) == small;
            let mut used: usize = self
                .entries
                .iter()
                .filter(|e| in_pool(e))
                .map(Entry::bytes)
                .sum();
            self.entries.retain(|entry| {
                if used <= budget
                    || !in_pool(entry)
                    || entry.bytes() == 0
                    || (entry.edge == edge
                        && entry.compact == compact
                        && (entry.audio_width == 0 || entry.audio_width == audio_width)
                        && visible.contains(&entry.id))
                {
                    return true;
                }
                used -= entry.bytes();
                self.bytes -= entry.bytes();
                false
            });
        }
    }

    fn retain(&mut self, live: &HashSet<Uuid>) {
        self.entries.retain(|entry| live.contains(&entry.id));
        self.bytes = self.entries.iter().map(Entry::bytes).sum();
    }
}
#[derive(Default)]
struct State {
    quick_look: Option<(Content, mpsc::Sender<preview::QuickLook>)>,
    live: HashSet<Uuid>,
    wanted: Vec<Item>,
    visible: Vec<Uuid>,
    pending: Vec<Uuid>,
    edge: u32,
    generation: u64,
    compact: bool,
    audio_width: u32,
    revision: u64,
    stop: bool,
    cache: Cache,
}
impl State {
    fn trim_previews(&mut self) {
        self.cache.trim(
            64 * 1024 * 1024,
            &self.visible,
            self.edge,
            self.compact,
            self.audio_width,
        );
    }

    fn audio_width_for(&self, item: &Item) -> u32 {
        if self.compact && crate::audio::content_is_audio(&item.content) {
            self.audio_width
        } else {
            0
        }
    }
    fn current(&self, generation: u64) -> bool {
        !self.stop && self.generation == generation
    }
    fn validated(&mut self, generation: u64, id: Uuid) -> bool {
        if !self.current(generation) || !self.live.contains(&id) {
            return false;
        }
        self.pending.retain(|pending| *pending != id);
        true
    }
    fn publish(&mut self, generation: u64, mut entry: Entry) -> bool {
        // A scroll, hide, removal or density change can supersede a decode.
        // Discard that result instead of displacing the new viewport's pixels.
        if !self.validated(generation, entry.id) {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        entry.revision = self.revision;
        self.cache.insert(entry);
        self.trim_previews();
        true
    }
}
pub struct Loader {
    state: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}
pub struct Mode {
    pub compact: bool,
    pub audio_width: u32,
}
impl Loader {
    pub fn start(repaint: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let shared = state.clone();
        let worker = std::thread::Builder::new()
            .name("pantry-previews".into())
            .spawn(move || {
                let (mutex, wake) = &*shared;
                'worker: loop {
                    let (item, edge, generation, compact, audio_width, cached_source) = {
                        let mut state = mutex.lock().unwrap();
                        loop {
                            if state.stop {
                                return;
                            }
                            if let Some((content, reply)) = state.quick_look.take() {
                                drop(state);
                                let result = preview::quick_look(&content);
                                if reply.send(result).is_ok() {
                                    repaint();
                                }
                                pantry_platform::release_unused_memory();
                                continue 'worker;
                            }
                            if let Some(item) = state
                                .wanted
                                .iter()
                                .find(|item| state.pending.contains(&item.id))
                            {
                                let audio_width = state.audio_width_for(item);
                                let source = state
                                    .cache
                                    .position_variant(
                                        item.id,
                                        state.edge,
                                        state.compact,
                                        audio_width,
                                    )
                                    .and_then(|i| state.cache.entries[i].source.clone());
                                break (
                                    item.clone(),
                                    state.edge,
                                    state.generation,
                                    state.compact,
                                    audio_width,
                                    source,
                                );
                            }
                            state = wake.wait(state).unwrap();
                        }
                    };
                    // One bounded decoder at a time, outside the model/save/UI
                    // locks. Pending work is a replaceable viewport, not a queue.
                    let mut image = None;
                    let mut audio_cover = false;
                    let mut stable_source = None;
                    // Retry a file that changes during preparation once. An
                    // unstable result is absent and rechecked on the next visit,
                    // never a busy loop against a continuously changing file.
                    for _ in 0..2 {
                        if !mutex.lock().unwrap().current(generation) {
                            continue 'worker;
                        }
                        let before = SourceStamp::read(&item);
                        if cached_source.as_ref() == Some(&before) {
                            let validated = mutex.lock().unwrap().validated(generation, item.id);
                            if validated {
                                repaint();
                            }
                            continue 'worker;
                        }
                        let candidate = if before == SourceStamp::File(None) {
                            None
                        } else {
                            crate::preview::thumbnail_with_info(
                                &item.content,
                                compact,
                                edge,
                                audio_width,
                            )
                            .map(|(image, cover)| {
                                audio_cover = cover;
                                let edge =
                                    if compact && crate::audio::content_is_audio(&item.content) {
                                        edge.max(audio_width)
                                    } else {
                                        edge
                                    };
                                Arc::new(pantry_ui::filter_preview(image, edge))
                            })
                        };
                        if !mutex.lock().unwrap().current(generation) {
                            continue 'worker;
                        }
                        if before == SourceStamp::read(&item) {
                            image = candidate;
                            stable_source = Some(before);
                            break;
                        }
                    }
                    let expires = if matches!(&item.content, Content::Link(_)) {
                        Some(
                            SystemTime::now()
                                + if image.is_some() {
                                    crate::favicon::MONTH
                                } else {
                                    crate::favicon::MISSING_RETRY
                                },
                        )
                    } else {
                        None
                    };
                    let (published, batch_done) = {
                        let mut state = mutex.lock().unwrap();
                        let published = state.publish(
                            generation,
                            Entry {
                                id: item.id,
                                edge,
                                compact,
                                audio_width,
                                image,
                                audio_cover,
                                expires,
                                source: stable_source,
                                revision: 0,
                            },
                        );
                        (published, published && state.pending.is_empty())
                    };
                    if published {
                        if batch_done {
                            // Decoders, SVG rendering and resampling may leave
                            // temporary allocations behind. Keep the decoded
                            // thumbnails, then return free pages to the OS.
                            pantry_platform::release_unused_memory();
                        }
                        repaint();
                    }
                }
            })
            .map_err(|e| format!("Cannot start the preview worker: {e}"))?;
        Ok(Self {
            state,
            worker: Some(worker),
        })
    }

    pub fn request_quick_look(&self, content: Content) -> mpsc::Receiver<preview::QuickLook> {
        let (reply, response) = mpsc::channel();
        self.state.0.lock().unwrap().quick_look = Some((content, reply));
        self.state.1.notify_one();
        response
    }

    pub fn cancel_quick_look(&self) {
        self.state.0.lock().unwrap().quick_look = None;
    }

    /// `visible` is the prefix before nearby prefetch entries. A prefetched item
    /// must be rechecked when it enters view even if the overall ID list matches.
    #[cfg(test)]
    pub fn request(&self, ids: &[Uuid], visible: usize, items: &[Item], edge: u32) {
        self.request_with_mode(
            ids,
            visible,
            items,
            edge,
            Mode {
                compact: false,
                audio_width: 0,
            },
        );
    }
    pub fn request_with_mode(
        &self,
        ids: &[Uuid],
        visible: usize,
        items: &[Item],
        edge: u32,
        mode: Mode,
    ) {
        let Mode {
            compact,
            audio_width,
        } = mode;
        assert!(visible <= ids.len());
        let (mutex, wake) = &*self.state;
        let mut state = mutex.lock().unwrap();
        let live: HashSet<_> = items.iter().map(|item| item.id).collect();
        if state.live != live {
            state.cache.retain(&live);
            state.pending.retain(|id| live.contains(id));
            state.visible.retain(|id| live.contains(id));
            state.wanted.retain(|item| live.contains(&item.id));
            state.live = live;
            state.generation = state.generation.wrapping_add(1);
        }
        let changed_mode = state.compact != compact;
        if changed_mode {
            // The compact layout has a different audio preview. Invalidate
            // pending work so it cannot publish the previous layout's variant.
            state.compact = compact;
            state.pending.clear();
            state.generation = state.generation.wrapping_add(1);
        }
        let wanted: Vec<_> = ids
            .iter()
            .filter_map(|id| items.iter().find(|i| i.id == *id))
            .collect();
        let variant_for = |item: &Item| {
            if compact && crate::audio::content_is_audio(&item.content) {
                audio_width
            } else {
                0
            }
        };
        if !changed_mode
            && state.edge == edge
            && state.audio_width == audio_width
            && state.visible == ids[..visible]
            && state
                .wanted
                .iter()
                .map(|i| i.id)
                .eq(wanted.iter().map(|i| i.id))
            // An evicted prefetch must not trigger a decode/repaint loop.
            // A viewport change schedules nearby items again.
            && wanted.iter().take(visible).all(|item| {
                state
                    .cache
                    .position_variant(item.id, edge, compact, variant_for(item))
                    .is_some()
            })
        {
            return;
        }
        state.pending = wanted
            .iter()
            .filter(|item| {
                state.pending.contains(&item.id)
                    || state
                        .cache
                        .position_variant(item.id, edge, compact, variant_for(item))
                        .is_none()
                    || !state.wanted.iter().any(|old| old.id == item.id)
                    || (ids[..visible].contains(&item.id) && !state.visible.contains(&item.id))
            })
            .map(|item| item.id)
            .collect();
        state.generation = state.generation.wrapping_add(1);
        state.visible = ids[..visible].to_vec();
        state.edge = edge;
        state.audio_width = audio_width;
        state.wanted = wanted.into_iter().cloned().collect();
        // A missing file is cached too, so idle frames never repeatedly open it.
        for id in ids {
            let variant = state
                .wanted
                .iter()
                .find(|item| item.id == *id)
                .map_or(0, variant_for);
            state.cache.get_variant(*id, edge, compact, variant);
        }
        state.trim_previews();
        wake.notify_one();
    }
    pub fn get(&self, id: Uuid, edge: u32) -> Option<Prepared> {
        let mut state = self.state.0.lock().unwrap();
        // Warm textures are restored only after this visit's metadata check.
        if state.pending.contains(&id) {
            return None;
        }
        let compact = state.compact;
        let variant = state
            .wanted
            .iter()
            .find(|item| item.id == id)
            .map_or(0, |item| state.audio_width_for(item));
        state.cache.get_variant(id, edge, compact, variant)
    }
    pub fn hide(&self) {
        let (mutex, wake) = &*self.state;
        let mut state = mutex.lock().unwrap();
        state.pending.clear();
        state.visible.clear();
        state.trim_previews();
        state.wanted.clear();
        state.generation = state.generation.wrapping_add(1);
        wake.notify_one();
    }
}
impl Drop for Loader {
    fn drop(&mut self) {
        self.state.0.lock().unwrap().stop = true;
        self.state.1.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, sync::mpsc, time::Duration};

    struct FileFixture(PathBuf);
    impl FileFixture {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("pantry-preview-{}", Uuid::new_v4())))
        }
        fn item(&self) -> Item {
            Item::new(Content::Reference {
                path: self.0.clone(),
                directory: false,
            })
        }
        fn write(&self, color: [u8; 3]) {
            use image::ImageEncoder;
            let mut bytes = Vec::new();
            image::codecs::png::PngEncoder::new_with_quality(
                &mut bytes,
                image::codecs::png::CompressionType::Uncompressed,
                image::codecs::png::FilterType::NoFilter,
            )
            .write_image(
                image::RgbImage::from_pixel(96, 64, image::Rgb(color)).as_raw(),
                96,
                64,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
            std::fs::write(&self.0, bytes).unwrap();
        }
    }
    impl Drop for FileFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn loader() -> (Loader, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        (
            Loader::start(Arc::new(move || {
                let _ = tx.send(());
            }))
            .unwrap(),
            rx,
        )
    }
    fn prepared(loader: &Loader, rx: &mpsc::Receiver<()>, item: &Item) -> Prepared {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(preview) = loader.get(item.id, 128) {
                return preview;
            }
            rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .unwrap();
        }
    }
    fn visit(loader: &Loader, rx: &mpsc::Receiver<()>, item: &Item) -> Prepared {
        loader.hide();
        loader.request(&[item.id], 1, std::slice::from_ref(item), 128);
        prepared(loader, rx, item)
    }

    #[test]
    fn unchanged_references_reuse_pixels_and_do_no_work_on_repeated_frames_or_hidden_changes() {
        let file = FileFixture::new();
        file.write([20, 180, 40]);
        let item = file.item();
        let (loader, rx) = loader();
        let first = visit(&loader, &rx, &item);
        let again = visit(&loader, &rx, &item);
        assert_eq!(first.revision, again.revision);
        assert!(Arc::ptr_eq(
            first.image.as_ref().unwrap(),
            again.image.as_ref().unwrap()
        ));
        rx.try_iter().for_each(drop);
        for _ in 0..20 {
            loader.request(&[item.id], 1, std::slice::from_ref(&item), 128);
        }
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        loader.hide();
        file.write([30, 50, 220]);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        assert!(loader.state.0.lock().unwrap().pending.is_empty());
        let changed = visit(&loader, &rx, &item);
        assert_ne!(changed.revision, first.revision);
        assert_eq!(
            changed.image.unwrap().pixels[0],
            egui::Color32::from_rgb(30, 50, 220)
        );
    }

    #[test]
    fn prefetched_files_revalidate_on_visibility_entry_even_when_demand_ids_are_identical() {
        let file = FileFixture::new();
        file.write([230, 20, 30]);
        let item = file.item();
        let (loader, rx) = loader();
        loader.request(&[item.id], 0, std::slice::from_ref(&item), 128);
        let first = prepared(&loader, &rx, &item);
        file.write([20, 180, 40]);
        loader.request(&[item.id], 1, std::slice::from_ref(&item), 128);
        let changed = prepared(&loader, &rx, &item);
        assert_ne!(changed.revision, first.revision);
        assert_eq!(
            changed.image.unwrap().pixels[0],
            egui::Color32::from_rgb(20, 180, 40)
        );
    }

    #[test]
    fn missing_deleted_unsupported_and_restored_files_replace_previews() {
        let file = FileFixture::new();
        let item = file.item();
        let (loader, rx) = loader();
        let missing = visit(&loader, &rx, &item);
        assert!(missing.image.is_none());
        assert!(missing.unavailable);
        file.write([230, 20, 30]);
        let restored = visit(&loader, &rx, &item);
        assert!(restored.image.is_some());
        assert!(!restored.unavailable);
        assert_ne!(missing.revision, restored.revision);
        std::fs::remove_file(&file.0).unwrap();
        let deleted = visit(&loader, &rx, &item);
        assert!(deleted.image.is_none());
        assert!(deleted.unavailable);
        assert_ne!(deleted.revision, restored.revision);
        std::fs::write(&file.0, b"not an image").unwrap();
        let icon = visit(&loader, &rx, &item);
        assert!(
            !icon.unavailable,
            "an unsupported existing file is available"
        );
        assert!(
            icon.image.is_some(),
            "unsupported content uses its file-type icon"
        );
        file.write([30, 50, 220]);
        let restored = visit(&loader, &rx, &item);
        assert_eq!(
            restored.image.unwrap().pixels[0],
            egui::Color32::from_rgb(30, 50, 220)
        );
        assert_eq!(loader.state.0.lock().unwrap().cache.entries.len(), 1);
        assert!(
            matches!(&item.content,Content::Reference { path, directory: false } if path == &file.0)
        );
    }

    #[test]
    fn missing_folders_are_rechecked_on_reopen_and_restore_their_preview() {
        let directory =
            std::env::temp_dir().join(format!("pantry-preview-folder-{}", Uuid::new_v4()));
        let item = Item::new(Content::Reference {
            path: directory.clone(),
            directory: true,
        });
        let (loader, rx) = loader();
        let missing = visit(&loader, &rx, &item);
        assert!(missing.unavailable);
        assert!(missing.image.is_none());
        std::fs::create_dir(&directory).unwrap();
        let restored = visit(&loader, &rx, &item);
        assert!(!restored.unavailable);
        assert!(restored.image.is_some());
        assert_ne!(restored.revision, missing.revision);
        assert_eq!(visit(&loader, &rx, &item).revision, restored.revision);
        std::fs::remove_dir(&directory).unwrap();
        assert!(visit(&loader, &rx, &item).unavailable);
        std::fs::write(&directory, b"a file cannot replace a folder").unwrap();
        assert!(visit(&loader, &rx, &item).unavailable);
        std::fs::remove_file(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn same_size_and_mtime_replacements_and_rewrites_invalidate_the_unix_cache() {
        let file = FileFixture::new();
        file.write([230, 20, 30]);
        let item = file.item();
        let (loader, rx) = loader();
        let first = visit(&loader, &rx, &item);
        let metadata = std::fs::metadata(&file.0).unwrap();
        let replacement = FileFixture::new();
        replacement.write([20, 180, 40]);
        assert_eq!(
            std::fs::metadata(&replacement.0).unwrap().len(),
            metadata.len()
        );
        std::fs::File::options()
            .write(true)
            .open(&replacement.0)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(metadata.modified().unwrap()))
            .unwrap();
        std::fs::rename(&replacement.0, &file.0).unwrap();
        let changed = visit(&loader, &rx, &item);
        assert_ne!(changed.revision, first.revision);
        assert_eq!(
            changed.image.unwrap().pixels[0],
            egui::Color32::from_rgb(20, 180, 40)
        );
        file.write([30, 50, 220]);
        std::fs::File::options()
            .write(true)
            .open(&file.0)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(metadata.modified().unwrap()))
            .unwrap();
        let rewritten = visit(&loader, &rx, &item);
        assert_ne!(rewritten.revision, changed.revision);
        assert_eq!(
            rewritten.image.unwrap().pixels[0],
            egui::Color32::from_rgb(30, 50, 220)
        );
    }
    fn entry(id: Uuid, pixels: usize) -> Entry {
        Entry {
            id,
            edge: 512,
            compact: false,
            audio_width: 0,
            source: Some(SourceStamp::Immutable),
            revision: 0,
            audio_cover: false,
            expires: None,
            image: Some(Arc::new(egui::ColorImage::filled(
                [pixels, 1],
                egui::Color32::RED,
            ))),
        }
    }
    #[test]
    fn trimming_protects_visible_items_and_recent_small_previews() {
        let mut cache = Cache::default();
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        for id in ids {
            cache.insert(entry(id, 4));
        }
        cache.get(ids[1], 512, false).unwrap();
        cache.trim(32, &ids[..1], 512, false, 0);
        assert_eq!(cache.bytes, 32);
        assert!(cache.get(ids[2], 512, false).is_none());
        cache.trim(0, &ids[..1], 512, false, 0);
        assert_eq!(cache.bytes, 16);
        cache.trim(0, &[], 512, false, 0);
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn thumbnails_remain_cached_until_their_item_is_removed() {
        let mut cache = Cache::default();
        let ids: Vec<_> = (0..3).map(|_| Uuid::new_v4()).collect();
        let first = entry(ids[0], 64);
        let weak = Arc::downgrade(first.image.as_ref().unwrap());
        cache.insert(first);
        cache.insert(entry(ids[1], 64));
        cache.get(ids[1], 512, false);
        cache.insert(entry(ids[2], 64));
        assert!(weak.upgrade().is_some());
        assert!(cache.get(ids[0], 512, false).is_some());
        let mut replacement = entry(ids[1], 1);
        replacement.edge = 256;
        cache.insert(replacement);
        assert_eq!(cache.bytes, 64 * 4 * 3 + 4);
        assert!(cache.position(ids[1], 512, false).is_some());
        assert!(cache.position(ids[1], 256, false).is_some());
        cache.retain(&HashSet::from([ids[1], ids[2]]));
        assert!(weak.upgrade().is_none());
        assert_eq!(cache.entries.len(), 3);
    }
    #[test]
    fn audio_square_and_row_previews_keep_separate_cached_images_and_cover_state() {
        let id = Uuid::new_v4();
        let mut cache = Cache::default();
        let mut square = entry(id, 512);
        square.audio_cover = true;
        cache.insert(square);
        let mut row = entry(id, 320);
        row.compact = true;
        cache.insert(row);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.get(id, 512, false).unwrap().audio_cover);
        assert!(!cache.get(id, 512, true).unwrap().audio_cover);
        cache.retain(&HashSet::new());
        assert_eq!(cache.bytes, 0);
    }
    #[test]
    fn audio_row_widths_remain_cached_until_the_item_is_removed() {
        let id = Uuid::new_v4();
        let mut cache = Cache::default();
        for width in [320, 384, 448, 512, 576, 640] {
            let mut variant = entry(id, width as usize);
            variant.compact = true;
            variant.audio_width = width;
            cache.insert(variant);
        }
        assert_eq!(cache.entries.len(), 6);
        for width in [320, 384, 448, 512, 576, 640] {
            assert!(cache.get_variant(id, 512, true, width).is_some());
        }
        cache.retain(&HashSet::new());
        assert!(cache.entries.is_empty());
    }
    #[test]
    fn expired_domain_icons_are_reloaded_without_evicting_other_items() {
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut cache = Cache::default();
        let mut icon = entry(id, 64);
        icon.expires = Some(SystemTime::UNIX_EPOCH);
        cache.insert(icon);
        cache.insert(entry(other, 64));
        assert!(cache.get(id, 512, false).is_none());
        assert!(cache.get(other, 512, false).is_some());
    }
    #[test]
    fn negative_cache_keeps_all_items_and_rejects_superseded_results() {
        let mut state = State::default();
        for _ in 0..384 {
            state.cache.insert(Entry {
                id: Uuid::new_v4(),
                edge: 512,
                compact: false,
                audio_width: 0,
                source: Some(SourceStamp::Immutable),
                revision: 0,
                image: None,
                audio_cover: false,
                expires: None,
            });
        }
        assert_eq!(state.cache.entries.len(), 384);
        assert_eq!(state.cache.bytes, 0);
        state.generation = 2;
        let id = Uuid::new_v4();
        state.live.insert(id);
        state.pending = vec![id];
        assert!(!state.publish(1, entry(id, 4)));
        assert_eq!(
            state.pending,
            vec![id],
            "an old job must not consume the new visit's validation"
        );
        state.stop = true;
        assert!(!state.publish(2, entry(Uuid::new_v4(), 4)));
        assert_eq!(state.cache.bytes, 0);
    }
    #[test]
    fn images_stay_cached_after_hide_and_other_insertions() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(768, 512, image::Rgba([37, 181, 211, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let original = bytes.into_inner();
        let item = Item::new(pantry_core::Content::Png(original.clone().into()));
        let (tx, rx) = std::sync::mpsc::channel();
        let loader = Loader::start(Arc::new(move || {
            let _ = tx.send(());
        }))
        .unwrap();
        let load = || {
            loader.request(&[item.id], 1, std::slice::from_ref(&item), 128);
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            loader.get(item.id, 128).unwrap().image.unwrap()
        };
        let first = load();
        assert_eq!(first.size, [128, 128]);
        let weak = Arc::downgrade(&first);
        drop(first);
        loader.hide();
        assert!(loader.state.0.lock().unwrap().wanted.is_empty());
        assert!(weak.upgrade().is_some(), "a hide keeps the thumbnail");
        loader
            .state
            .0
            .lock()
            .unwrap()
            .cache
            .insert(entry(Uuid::new_v4(), 256));
        assert!(weak.upgrade().is_some());
        let restored = load();
        assert!(Arc::ptr_eq(&restored, &weak.upgrade().unwrap()));
        assert_eq!(restored.size, [128, 128]);
        assert_eq!(restored.pixels[0], egui::Color32::from_rgb(37, 181, 211));
        let pantry_core::Content::Png(source) = &item.content else {
            unreachable!()
        };
        assert_eq!(source.as_ref(), original);
        drop(restored);
        loader.request(&[], 0, &[], 128);
        assert!(weak.upgrade().is_none());
        assert!(loader.state.0.lock().unwrap().cache.entries.is_empty());
    }
}

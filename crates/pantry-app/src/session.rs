//! Ordered import/save/history worker. The renderer observes committed revisions only.
use crate::{
    notifications::{Notifier, Problem},
    placement::Placement,
    resident::{BrowserCompletion, BrowserImport},
    storage::Store,
};
use base64::Engine;
use pantry_browser::Code;
use pantry_core::{
    Content, FileExtension, GroupColor, InsertionAnchor, Item, MAX_IMPORT_ITEMS, history::History,
};
use pantry_platform::Incoming;
use pantry_transfer::Offer;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};
use uuid::Uuid;

pub enum Import {
    /// Exact contents from another shelf in this daemon, including missing references.
    Contents(Vec<Content>),
    Paths(Vec<PathBuf>),
    Bytes {
        mime: String,
        bytes: Vec<u8>,
    },
    Native(Incoming),
    Text(String),
    PlainText(String),
}
type ReloadCompletion = (
    mpsc::Sender<Result<(), String>>,
    Arc<dyn Fn() + Send + Sync>,
);
pub enum Command {
    Import(Import),
    ImportAt(Import, InsertionAnchor),
    Remove(Uuid),
    RemoveMany(Vec<Uuid>),
    RemoveTransferred(Vec<Item>),
    Relink {
        id: Uuid,
        path: PathBuf,
    },
    SetFileExtension {
        id: Uuid,
        extension: Option<FileExtension>,
    },
    UseDownloadedImage {
        id: Uuid,
        image: Content,
    },
    UseAsLink(Uuid),
    Reorder(Uuid, usize),
    ReorderMany(Vec<Uuid>, usize),
    SetGroupColor(Vec<Uuid>, Option<GroupColor>),
    Undo,
    Redo,
    Placement,
    Theme(pantry_ui::Theme),
    View,
    SetView(crate::resident::ViewPatch),
    Reload(crate::config::GlobalConfig, Option<ReloadCompletion>),
    Stop,
}
impl Command {
    pub fn is_import(&self) -> bool {
        matches!(self, Self::Import(_) | Self::ImportAt(..))
    }
}
struct Request {
    command: Command,
    completion: Option<Completion>,
    counted: bool,
}
enum Completion {
    Local(ReloadCompletion),
    Browser(BrowserCompletion),
}
impl Request {
    fn background(command: Command) -> Self {
        Self {
            command,
            completion: None,
            counted: false,
        }
    }
}
#[derive(Clone)]
pub struct Asset {
    pub offer: Arc<Offer>,
}
pub struct Snapshot {
    pub items: Vec<Item>,
    pub assets: HashMap<Uuid, Asset>,
    pub selected: Option<Uuid>,
    pub can_undo: bool,
    pub can_redo: bool,
}
#[derive(Default)]
pub struct Mailbox {
    pub snapshot: Option<Snapshot>,
    pub replaced: Option<(Uuid, Uuid)>,
    pub notices: VecDeque<(String, bool)>,
}

enum ImageDownload {
    Replace(Uuid),
    Import(BrowserCompletion),
}

#[derive(Clone)]
pub struct Client {
    notifications: Notifier,
    requests: mpsc::SyncSender<Request>,
    mailbox: Arc<Mutex<Mailbox>>,
    pending: Arc<AtomicUsize>,
    downloading_image: Arc<Mutex<Option<ImageDownload>>>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    placement: Arc<Mutex<PlacementCache>>,
    theme: Arc<Mutex<pantry_ui::Theme>>,
    view: Arc<Mutex<ViewCache>>,
    behavior: Arc<Mutex<pantry_ui::BehaviorSettings>>,
}
#[derive(Default)]
struct PlacementCache {
    current: Option<Placement>,
    written: Option<Placement>,
    dirty: bool,
}
struct ViewCache {
    current: pantry_ui::ViewSettings,
    written: pantry_ui::ViewSettings,
    dirty: bool,
    pending: crate::resident::ViewPatch,
}
impl ViewCache {
    fn adopt_written(&mut self, written: pantry_ui::ViewSettings) {
        self.written = written;
        // A view gesture can enqueue a delta while the worker is in storage.
        self.current = self.pending.apply(written).unwrap_or(written);
    }
}
impl Client {
    pub fn theme(&self) -> pantry_ui::Theme {
        *self.theme.lock().unwrap()
    }
    pub fn placement(&self) -> Option<Placement> {
        self.placement.lock().unwrap().current.clone()
    }
    pub fn view(&self) -> pantry_ui::ViewSettings {
        self.view.lock().unwrap().current
    }
    pub fn behavior(&self) -> pantry_ui::BehaviorSettings {
        *self.behavior.lock().unwrap()
    }
    #[cfg(test)]
    pub fn remember_view(&self, settings: pantry_ui::ViewSettings) {
        self.remember_view_change(self.view(), settings);
    }
    pub fn remember_view_change(
        &self,
        previous: pantry_ui::ViewSettings,
        next: pantry_ui::ViewSettings,
    ) {
        let patch = crate::resident::ViewPatch {
            mode: (previous.mode != next.mode).then_some(next.mode),
            grouping: (previous.grouping != next.grouping).then_some(next.grouping),
            color_group_order: (previous.group_order.colors != next.group_order.colors)
                .then_some(next.group_order.colors),
            uncolored_group_index: (previous.group_order.uncolored_index
                != next.group_order.uncolored_index)
                .then_some(next.group_order.uncolored_index),
            type_group_order: (previous.group_order.types != next.group_order.types)
                .then_some(next.group_order.types),
            square_size: (previous.square_size != next.square_size).then_some(next.square_size),
            row_width: (previous.row_width != next.row_width).then_some(next.row_width),
            hide_shelf_name: (previous.hide_shelf_name != next.hide_shelf_name)
                .then_some(next.hide_shelf_name),
            show_close_button: (previous.show_close_button != next.show_close_button)
                .then_some(next.show_close_button),
            close_button_position: (previous.close_button_position != next.close_button_position)
                .then_some(next.close_button_position),
        };
        if patch.mode.is_none()
            && patch.grouping.is_none()
            && patch.color_group_order.is_none()
            && patch.uncolored_group_index.is_none()
            && patch.type_group_order.is_none()
            && patch.square_size.is_none()
            && patch.row_width.is_none()
            && patch.hide_shelf_name.is_none()
            && patch.show_close_button.is_none()
            && patch.close_button_position.is_none()
        {
            return;
        }
        let mut cache = self.view.lock().unwrap();
        let Ok(current) = patch.apply(cache.current) else {
            return;
        };
        cache.current = current;
        if let Some(value) = patch.mode {
            cache.pending.mode = Some(value);
        }
        if let Some(value) = patch.grouping {
            cache.pending.grouping = Some(value);
        }
        if let Some(order) = patch.color_group_order {
            cache.pending.color_group_order = Some(order);
        }
        if let Some(index) = patch.uncolored_group_index {
            cache.pending.uncolored_group_index = Some(index);
        }
        if let Some(order) = patch.type_group_order {
            cache.pending.type_group_order = Some(order);
        }
        if let Some(value) = patch.square_size {
            cache.pending.square_size = Some(value);
        }
        if let Some(value) = patch.row_width {
            cache.pending.row_width = Some(value);
        }
        if let Some(value) = patch.hide_shelf_name {
            cache.pending.hide_shelf_name = Some(value);
        }
        if let Some(value) = patch.show_close_button {
            cache.pending.show_close_button = Some(value);
        }
        if let Some(value) = patch.close_button_position {
            cache.pending.close_button_position = Some(value);
        }
        if !cache.dirty {
            cache.dirty = true;
            let _ = self.requests.try_send(Request::background(Command::View));
        }
    }
    pub fn remember(&self, placement: Placement) {
        let mut cache = self.placement.lock().unwrap();
        if cache.current.as_ref() == Some(&placement) && cache.written.as_ref() == Some(&placement)
        {
            return;
        }
        cache.current = Some(placement);
        if !cache.dirty {
            cache.dirty = true;
            // A full queue already guarantees a worker wake. Coalesce moves into
            // one latest value; never displace or delay an accepted content edit.
            let _ = self
                .requests
                .try_send(Request::background(Command::Placement));
        }
    }
    pub fn submit(&self, command: Command) -> Result<(), String> {
        self.queue(command, None).map_err(|(_, message)| message)
    }
    /// Acknowledges saved edits after their committed snapshot is available.
    /// The private queue envelope prevents recursive confirmation commands.
    pub fn submit_confirmed(
        &self,
        command: Command,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<mpsc::Receiver<Result<(), String>>, String> {
        if matches!(command, Command::Placement | Command::View | Command::Stop) {
            return Err("This worker control command does not support save confirmation.".into());
        }
        let (tx, rx) = mpsc::channel();
        self.queue(command, Some(Completion::Local((tx, wake))))
            .map_err(|(_, message)| message)?;
        Ok(rx)
    }
    fn queue(
        &self,
        command: Command,
        completion: Option<Completion>,
    ) -> Result<(), (Code, String)> {
        self.pending.fetch_add(1, Ordering::Relaxed);
        if let Err(error) = self.requests.try_send(Request {
            command,
            completion,
            counted: true,
        }) {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            return Err(match error {
                mpsc::TrySendError::Full(_) => (
                    Code::Busy,
                    "Eight changes are already queued; try again.".into(),
                ),
                mpsc::TrySendError::Disconnected(_) => (
                    Code::Unavailable,
                    "The save worker is unavailable; no change was made.".into(),
                ),
            });
        }
        Ok(())
    }
    pub fn reload(
        &self,
        defaults: crate::config::GlobalConfig,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<mpsc::Receiver<Result<(), String>>, String> {
        self.submit_confirmed(Command::Reload(defaults, None), wake)
    }
    pub fn busy(&self) -> bool {
        self.pending.load(Ordering::Relaxed) != 0
            || self.downloading_image.lock().unwrap().is_some()
    }
    pub fn downloading_image(&self) -> Option<Uuid> {
        match self.downloading_image.lock().unwrap().as_ref() {
            Some(ImageDownload::Replace(id)) => Some(*id),
            _ => None,
        }
    }
    pub fn download_image(
        &self,
        id: Uuid,
        source: Arc<str>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), String> {
        self.start_image_download(
            ImageDownload::Replace(id),
            move || crate::linked_image::download(source),
            wake,
        )
        .map_err(|(_, message)| message)
    }

    fn start_image_download(
        &self,
        target: ImageDownload,
        load: impl FnOnce() -> Result<Content, String> + Send + 'static,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), (Code, String)> {
        let replacement = match &target {
            ImageDownload::Replace(id) => Some(*id),
            ImageDownload::Import(_) => None,
        };
        {
            let mut downloading = self.downloading_image.lock().unwrap();
            if downloading.is_some() {
                return Err((
                    Code::Busy,
                    "An image is already downloading on this shelf.".into(),
                ));
            }
            *downloading = Some(target);
        }
        let client = self.clone();
        let worker = std::thread::Builder::new()
            .name("pantry-image-download".into())
            .spawn(move || {
                let image = load();
                let report = |message| {
                    notice(
                        &client.mailbox,
                        &client.notifications,
                        message,
                        Some(Problem::DownloadImage),
                    )
                };
                match replacement {
                    Some(id) => {
                        let result = image.and_then(|image| {
                            client.submit_confirmed(
                                Command::UseDownloadedImage { id, image },
                                wake.clone(),
                            )
                        });
                        match result {
                            Ok(completion) => {
                                // The save worker publishes even when the shelf is hidden.
                                let _ = completion.recv();
                            }
                            Err(message) => report(message),
                        }
                        *client.downloading_image.lock().unwrap() = None;
                    }
                    None => {
                        // Serialize admission with shelf shutdown. Once queued, the normal
                        // save worker drains this import before it stops.
                        let mut downloading = client.downloading_image.lock().unwrap();
                        let Some(ImageDownload::Import(completion)) = downloading.as_ref() else {
                            return;
                        };
                        let result = image
                            .map_err(|message| (Code::ImageFailed, message))
                            .and_then(|image| {
                                client.queue_browser_import(
                                    Import::Contents(vec![image]),
                                    completion.clone(),
                                )
                            });
                        if let Err((code, message)) = result {
                            eprintln!("pantry: {message}");
                            completion.finish(Err(code));
                        }
                        *downloading = None;
                    }
                }
                wake();
            });
        if let Err(error) = worker {
            *self.downloading_image.lock().unwrap() = None;
            return Err((
                Code::Unavailable,
                format!("Could not start the image download: {error}"),
            ));
        }
        Ok(())
    }
    pub fn take(&self) -> Mailbox {
        std::mem::take(&mut *self.mailbox.lock().unwrap())
    }
    pub fn import_request(&self, request: crate::resident::Request) {
        if request.operation == crate::resident::Operation::BrowserImport {
            if let Some(import) = request.browser_import {
                self.import_browser_item(import);
            }
            return;
        }
        if let Some(theme) = request.theme
            && let Err(error) = self.submit(Command::Theme(theme))
        {
            self.notifications.report(Problem::Save, error);
        }
        if let Some(view) = request.view
            && let Err(error) = self.submit(Command::SetView(view))
        {
            self.notifications.report(Problem::Save, error);
        }
        let image = request.image_png.and_then(|encoded| {
            match base64::engine::general_purpose::STANDARD.decode(encoded) {
                Ok(bytes) => Some(Import::Bytes {
                    mime: pantry_transfer::MIME_PNG.into(),
                    bytes,
                }),
                Err(error) => {
                    self.notifications
                        .report(Problem::Import, format!("Invalid PNG import data: {error}"));
                    None
                }
            }
        });
        let imports = (!request.paths.is_empty())
            .then_some(Import::Paths(request.paths))
            .into_iter()
            .chain(request.text.into_iter().map(Import::Text))
            .chain(image);
        for import in imports {
            if let Err(error) = self.submit(Command::Import(import)) {
                self.notifications.report(Problem::Import, error);
            }
        }
    }

    fn queue_browser_import(
        &self,
        import: Import,
        completion: BrowserCompletion,
    ) -> Result<(), (Code, String)> {
        if completion.expired() {
            return Err((
                Code::Cancelled,
                "Browser import expired before saving.".into(),
            ));
        }
        self.queue(
            Command::Import(import),
            Some(Completion::Browser(completion)),
        )
    }

    fn import_browser_item(&self, import: BrowserImport) {
        use pantry_browser::Item;
        let BrowserImport {
            item, completion, ..
        } = import;
        let Some(completion) = completion else {
            return;
        };
        if completion.expired() {
            completion.finish(Err(Code::Cancelled));
            return;
        }
        let result = crate::browser_request::validate(&item)
            .map_err(|code| (code, "The browser sent invalid content.".into()))
            .and_then(|()| match item {
                Item::Text { text } => {
                    self.queue_browser_import(Import::PlainText(text), completion.clone())
                }
                Item::Link { url } => {
                    self.queue_browser_import(Import::Text(url), completion.clone())
                }
                Item::ImageUrl { url } => self.start_image_download(
                    ImageDownload::Import(completion.clone()),
                    move || crate::linked_image::download(url.into()),
                    self.repaint.clone(),
                ),
                Item::ImageBytes { url, bytes, .. } => self.start_image_download(
                    ImageDownload::Import(completion.clone()),
                    move || crate::browser_image::from_browser(url, &bytes),
                    self.repaint.clone(),
                ),
            });
        if let Err((code, message)) = result {
            eprintln!("pantry: {message}");
            completion.finish(Err(code));
        }
    }
}
pub struct Session {
    pub client: Client,
    worker: Option<JoinHandle<()>>,
}
impl Session {
    pub fn start(
        store: Store,
        history: History,
        repaint: Arc<dyn Fn() + Send + Sync>,
        notifications: Notifier,
        defaults: crate::config::GlobalConfig,
    ) -> Result<Self, String> {
        let theme = match store.load_theme_or(defaults.theme) {
            Ok(theme) => theme,
            Err(error) => {
                notifications.report(Problem::Storage, format!("Saved theme ignored: {error}"));
                defaults.theme
            }
        };
        let view = match store.resolved_view(defaults.view) {
            Ok(view) => view,
            Err(error) => {
                notifications.report(Problem::Storage, format!("Saved view ignored: {error}"));
                defaults.view
            }
        };
        let placement = match store.load_placement() {
            Ok(placement) => placement,
            Err(error) => {
                notifications.report(
                    Problem::Storage,
                    format!("Saved window placement ignored: {error}"),
                );
                None
            }
        };
        let avoid_duplicates = match store.resolve_avoid_duplicates(defaults.avoid_duplicates) {
            Ok(avoid_duplicates) => avoid_duplicates,
            Err(error) => {
                notifications.report(
                    Problem::Storage,
                    format!("Saved import settings ignored: {error}"),
                );
                defaults.avoid_duplicates
            }
        };
        let (requests, rx) = mpsc::sync_channel(8);
        let client = Client {
            notifications: notifications.clone(),
            requests,
            mailbox: Arc::default(),
            pending: Arc::new(AtomicUsize::new(1)),
            downloading_image: Arc::default(),
            repaint: repaint.clone(),
            theme: Arc::new(Mutex::new(theme)),
            behavior: Arc::new(Mutex::new(defaults.behavior)),
            view: Arc::new(Mutex::new(ViewCache {
                current: view,
                written: view,
                dirty: false,
                pending: Default::default(),
            })),
            placement: Arc::new(Mutex::new(PlacementCache {
                current: placement.clone(),
                written: placement,
                dirty: false,
            })),
        };
        let mailbox = client.mailbox.clone();
        let pending = client.pending.clone();
        let placement = client.placement.clone();
        let theme = client.theme.clone();
        let view = client.view.clone();
        let behavior = client.behavior.clone();
        let worker = std::thread::Builder::new()
            .name("pantry-save".into())
            .spawn(move || {
                let notice = |message, problem| notice(&mailbox, &notifications, message, problem);
                let browser_notifier = Notifier::default();
                let mut state = State {
                    history,
                    store,
                    assets: HashMap::new(),
                    avoid_duplicates,
                };
                let restored = state.history.items().len();
                // Missing source files keep their references; only their optional preview is absent.
                for item in state.history.items() {
                    match prepare_asset(item) {
                        Ok(asset) => {
                            state.assets.insert(item.id, asset);
                        }
                        Err(error) => notice(
                            format!("Restored item cannot be offered: {error}"),
                            Some(Problem::Storage),
                        ),
                    }
                }
                mailbox.lock().unwrap().snapshot = Some(state.snapshot(None));
                notice(format!("Restored {restored} saved item(s)."), None);
                pending.fetch_sub(1, Ordering::Relaxed);
                repaint();
                while let Ok(Request {
                    command,
                    completion,
                    counted,
                }) = rx.recv()
                {
                    if matches!(command, Command::Stop) {
                        finish_request(&pending, counted, completion, Ok(()));
                        break;
                    }
                    if matches!(command, Command::Placement) {
                        flush_placement(&state.store, &placement, &notifications);
                        finish_request(&pending, counted, completion, Ok(()));
                        continue;
                    }
                    if matches!(command, Command::View) {
                        flush_view(&state.store, &view, &notifications);
                        finish_request(&pending, counted, completion, Ok(()));
                        continue;
                    }
                    if let Command::Reload(defaults, reload_completion) = &command {
                        flush_view(&state.store, &view, &notifications);
                        let result = state
                            .store
                            .resolve_settings(*defaults)
                            .and_then(|(next_theme, next_view)| {
                                state
                                    .store
                                    .resolve_avoid_duplicates(defaults.avoid_duplicates)
                                    .map(|avoid_duplicates| {
                                        (next_theme, next_view, avoid_duplicates)
                                    })
                            })
                            .map(|(next_theme, next_view, avoid_duplicates)| {
                                *theme.lock().unwrap() = next_theme;
                                view.lock().unwrap().adopt_written(next_view);
                                *behavior.lock().unwrap() = defaults.behavior;
                                state.avoid_duplicates = avoid_duplicates;
                            });
                        if let Err(error) = &result {
                            notice(
                                format!("Saved settings apply when the shelf next starts: {error}"),
                                Some(Problem::Storage),
                            );
                        }
                        if let Some((completion, wake)) = reload_completion {
                            let _ = completion.send(result.clone());
                            wake();
                        }
                        finish_request(&pending, counted, completion, result.map_err(Into::into));
                        repaint();
                        continue;
                    }
                    if let Command::Theme(next) = command {
                        let result = state.store.save_theme(next);
                        match &result {
                            Ok(()) => {
                                *theme.lock().unwrap() = next;
                                notice(format!("Theme saved: {}.", next.name()), None);
                            }
                            Err(error) => {
                                notice(format!("Theme not saved: {error}"), Some(Problem::Save))
                            }
                        }
                        finish_request(&pending, counted, completion, result.map_err(Into::into));
                        repaint();
                        continue;
                    }
                    if let Command::SetView(patch) = command {
                        flush_view(&state.store, &view, &notifications);
                        let result =
                            save_view_patch(&view, patch, |patch| state.store.patch_view(patch));
                        match &result {
                            Ok(()) => notice("Shelf view saved.".into(), None),
                            Err(error) => notice(
                                format!("Shelf view not saved: {error}"),
                                Some(Problem::Save),
                            ),
                        }
                        finish_request(&pending, counted, completion, result.map_err(Into::into));
                        repaint();
                        continue;
                    }
                    if let Some(Completion::Browser(browser)) = &completion
                        && !browser.begin_save()
                    {
                        browser.finish(Err(Code::Cancelled));
                        finish_request(&pending, counted, None, Ok(()));
                    } else {
                        let importing = command.is_import();
                        let replacement_target = match &command {
                            Command::UseDownloadedImage { id, .. } | Command::UseAsLink(id) => {
                                Some(*id)
                            }
                            _ => None,
                        };
                        let change = if completion.is_some() {
                            state.change_confirmed(command)
                        } else {
                            state.change(command)
                        };
                        // The browser already presents confirmed import failures.
                        let notifier = if matches!(&completion, Some(Completion::Browser(_))) {
                            &browser_notifier
                        } else {
                            &notifications
                        };
                        let result = publish_change(
                            &state,
                            &mailbox,
                            notifier,
                            change,
                            importing,
                            replacement_target,
                        );
                        finish_request(&pending, counted, completion, result);
                    }
                    flush_placement(&state.store, &placement, &notifications);
                    flush_view(&state.store, &view, &notifications);
                    repaint();
                }
                flush_placement(&state.store, &placement, &notifications);
                flush_view(&state.store, &view, &notifications);
                // All accepted requests precede Stop. Their manifests are already committed.
                // Native offers retain their own Arc bytes and never read these disk objects.
                if let Err(error) = state.store.collect(state.history.items().iter()) {
                    notifications.report(
                        Problem::Storage,
                        format!("Exit cleanup deferred until next startup: {error}"),
                    );
                }
            })
            .map_err(|e| format!("Cannot start the save worker: {e}"))?;
        Ok(Self {
            client,
            worker: Some(worker),
        })
    }
}
fn finish_request(
    pending: &AtomicUsize,
    counted: bool,
    completion: Option<Completion>,
    result: Result<(), ChangeError>,
) {
    if counted {
        pending.fetch_sub(1, Ordering::Relaxed);
    }
    match completion {
        Some(Completion::Local((completion, wake))) => {
            let _ = completion.send(result.map_err(|error| error.message));
            wake();
        }
        Some(Completion::Browser(completion)) => {
            completion.finish(result.map_err(|error| match error.problem {
                Problem::Import | Problem::Save => Code::SaveFailed,
                Problem::Storage => Code::UncertainResult,
                _ => Code::Unavailable,
            }))
        }
        None => {}
    }
}
fn save_view_patch(
    cache: &Mutex<ViewCache>,
    patch: crate::resident::ViewPatch,
    save: impl FnOnce(crate::resident::ViewPatch) -> Result<(), String>,
) -> Result<(), String> {
    let next = patch.apply(cache.lock().unwrap().written)?;
    save(patch)?;
    cache.lock().unwrap().adopt_written(next);
    Ok(())
}

fn flush_view(store: &Store, cache: &Mutex<ViewCache>, notifications: &Notifier) {
    let patch = {
        let mut cache = cache.lock().unwrap();
        if !std::mem::take(&mut cache.dirty) {
            return;
        }
        std::mem::take(&mut cache.pending)
    };
    if let Err(error) = save_view_patch(cache, patch, |patch| store.patch_view(patch)) {
        notifications.report(
            Problem::Save,
            format!("Shelf view could not be saved: {error}"),
        );
    }
}

fn flush_placement(store: &Store, cache: &Mutex<PlacementCache>, notifications: &Notifier) {
    let placement = {
        let mut cache = cache.lock().unwrap();
        if !std::mem::take(&mut cache.dirty) {
            return;
        }
        cache.current.clone()
    };
    if let Some(placement) = placement {
        match store.save_placement(&placement) {
            Ok(()) => {
                cache.lock().unwrap().written = Some(placement);
                eprintln!("pantry: Window position saved.");
            }
            Err(error) => notifications.report(
                Problem::Storage,
                format!(
                    "Window position could not be saved: {error}. Jar contents are unaffected."
                ),
            ),
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let mut downloading = self.client.downloading_image.lock().unwrap();
        if let Some(ImageDownload::Import(completion)) = downloading.as_ref() {
            completion.finish(Err(Code::Cancelled));
            *downloading = None;
        }
        drop(downloading);
        // Flush even when hidden, without relying on another egui frame. A bounded
        // mailbox never blocks the worker while the window/renderer is absent.
        let _ = self
            .client
            .requests
            .send(Request::background(Command::Stop));
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            self.client.notifications.report(
                Problem::Storage,
                "Save worker stopped unexpectedly; the last committed pantry remains on disk.",
            );
        }
    }
}
fn notice(
    mailbox: &Mutex<Mailbox>,
    notifications: &Notifier,
    message: String,
    problem: Option<Problem>,
) {
    if let Some(problem) = problem {
        notifications.report(problem, &message);
    } else {
        eprintln!("pantry: {message}");
    }
    let mut mailbox = mailbox.lock().unwrap();
    if mailbox.notices.len() == 16 {
        mailbox.notices.pop_front();
    }
    mailbox.notices.push_back((message, problem.is_some()));
}

struct State {
    history: History,
    store: Store,
    assets: HashMap<Uuid, Asset>,
    avoid_duplicates: bool,
}
#[derive(Debug)]
struct ChangeError {
    problem: Problem,
    message: String,
}
impl From<String> for ChangeError {
    fn from(message: String) -> Self {
        Self {
            problem: Problem::Import,
            message,
        }
    }
}
type ChangeResult = Result<Option<(Option<Uuid>, String, Option<String>)>, ChangeError>;
fn publish_change(
    state: &State,
    mailbox: &Mutex<Mailbox>,
    notifications: &Notifier,
    change: ChangeResult,
    importing: bool,
    replacement_target: Option<Uuid>,
) -> Result<(), ChangeError> {
    let notice = |message, problem| notice(mailbox, notifications, message, problem);
    match change {
        Ok(Some((selected, message, warning))) => {
            let replaced = replacement_target.zip(selected);
            let snapshot = state.snapshot(selected.filter(|_| replaced.is_none()));
            let mut reply = mailbox.lock().unwrap();
            if replaced.is_some() {
                // Map the current selection onto the replacement in the view.
                // Keep this mapping even if a later edit coalesces the snapshot.
                reply.replaced = replaced;
            }
            reply.snapshot = Some(snapshot);
            drop(reply);
            notice(message, None);
            if let Some(warning) = warning {
                notice(
                    format!("{warning} Check the destination shelf before retrying."),
                    Some(Problem::Storage),
                );
                // A transfer must not remove its source when the destination's
                // commit durability is uncertain, even though it is visible now.
                return Err(ChangeError {
                    problem: Problem::Storage,
                    message: format!(
                        "The change may already be saved, but confirmation failed: {warning}"
                    ),
                });
            }
            Ok(())
        }
        Ok(None) => {
            notice("Nothing to change.".into(), None);
            Ok(())
        }
        Err(error) => {
            notice(
                if importing {
                    format!("Import failed: {}. Jars unchanged.", error.message)
                } else {
                    format!("Change not saved; jars unchanged: {}", error.message)
                },
                Some(error.problem),
            );
            Err(error)
        }
    }
}
impl State {
    fn snapshot(&self, selected: Option<Uuid>) -> Snapshot {
        Snapshot {
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            items: self.history.items().to_vec(),
            assets: self
                .history
                .items()
                .iter()
                .filter_map(|i| self.assets.get(&i.id).map(|a| (i.id, a.clone())))
                .collect(),
            selected,
        }
    }
    fn change_confirmed(&mut self, command: Command) -> ChangeResult {
        let importing = command.is_import();
        let before = self.history.items().len();
        let change = self.change(command)?;
        if !importing || self.history.items().len() != before {
            return Ok(change);
        }
        // Even an existing duplicate must be durable before a cross-shelf move
        // can remove its source. Saving the unchanged history preserves Undo/Redo.
        let warning = self
            .store
            .save(&self.history)
            .map_err(|message| ChangeError {
                problem: Problem::Save,
                message,
            })?;
        let (selected, message, _) = change.unwrap_or((None, "Shelf contents saved.".into(), None));
        Ok(Some((selected, message, warning)))
    }
    fn change(&mut self, command: Command) -> ChangeResult {
        let mut next = self.history.clone();
        let mut additions = Vec::new();
        let importing = command.is_import();
        let position = match &command {
            Command::ImportAt(_, anchor) => anchor.resolve(next.items()),
            _ => next.items().len(),
        };
        let (changed, mut selected, message) = match command {
            Command::Import(input) | Command::ImportAt(input, _) => {
                let prepared = prepare(input)?;
                let mut items: Vec<Item> = Vec::with_capacity(prepared.len());
                let mut existing = None;
                for item in prepared {
                    let duplicate = self
                        .avoid_duplicates
                        .then(|| {
                            next.items()
                                .iter()
                                .chain(&items)
                                .find(|candidate| candidate.content == item.content)
                        })
                        .flatten();
                    if let Some(duplicate) = duplicate {
                        existing.get_or_insert(duplicate.id);
                    } else {
                        items.push(item);
                    }
                }
                let selected = items.first().map(|i| i.id).or(existing);
                let count = items.len();
                for item in &items {
                    additions.push((item.id, prepare_asset(item)?));
                }
                (
                    next.insert_at(position, items).map_err(|e| e.to_string())?,
                    selected,
                    if count == 0 {
                        "Matching item already on this shelf.".into()
                    } else {
                        format!("Added {count} item(s) and saved.")
                    },
                )
            }
            Command::Remove(id) => (
                next.remove(id),
                None,
                "Removed from the shelf and saved. Original files are kept.".into(),
            ),
            Command::Reorder(id, to) => {
                (next.reorder(id, to), Some(id), "Item order saved.".into())
            }
            Command::RemoveMany(ids) => (
                next.remove_many(&ids),
                None,
                "Selected items removed and saved. Original files are kept.".into(),
            ),
            Command::RemoveTransferred(items) => {
                if items.iter().any(|expected| {
                    !next.items().iter().any(|item| {
                        item.id == expected.id
                            && item.content == expected.content
                            && item.group_color == expected.group_color
                    })
                }) {
                    return Err("Source items changed before the move finished; the source shelf was kept unchanged.".to_owned().into());
                }
                let ids: Vec<_> = items.iter().map(|item| item.id).collect();
                (
                    next.remove_many(&ids),
                    None,
                    "Moved items removed from this shelf and saved. Original files are kept."
                        .into(),
                )
            }
            Command::Relink { id, path } => {
                let original = next
                    .items()
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| "The item is no longer on this shelf.".to_owned())?;
                let Content::Reference { directory, .. } = &original.content else {
                    return Err("Only file and folder references can be located again."
                        .to_owned()
                        .into());
                };
                let replacement =
                    pantry_transfer::reference(&path).map_err(|error| error.to_string())?;
                if !matches!(&replacement, Content::Reference { directory: next_directory, .. } if next_directory == directory)
                {
                    return Err(if *directory {
                        "Choose a folder to replace this folder reference."
                    } else {
                        "Choose a file to replace this file reference."
                    }
                    .to_owned()
                    .into());
                }
                let selected = replace_item(&mut next, &mut additions, id, replacement)?;
                (
                    selected.is_some(),
                    selected,
                    "Replacement location saved. Original files are kept.".into(),
                )
            }
            Command::SetFileExtension { id, extension } => {
                let original = next
                    .items()
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| "The item is no longer on this shelf.".to_owned())?;
                let message = if extension.is_some() {
                    "File extension saved."
                } else {
                    "Text transfer restored."
                };
                let replacement = original
                    .content
                    .with_file_extension(extension)
                    .map_err(|error| error.to_string())?;
                if original.content == replacement {
                    return Ok(None);
                }
                let selected = replace_item(&mut next, &mut additions, id, replacement)?;
                (selected.is_some(), selected, message.into())
            }
            Command::UseDownloadedImage { id, image } => {
                let Content::LinkedImage { source, .. } = &image else {
                    return Ok(None);
                };
                if !next.items().iter().any(|item| {
                    item.id == id && matches!(&item.content, Content::Link(link) if link == source)
                }) {
                    return Ok(None);
                }
                let selected =
                    replace_item(&mut next, &mut additions, id, image).map_err(|message| {
                        ChangeError {
                            problem: Problem::DownloadImage,
                            message,
                        }
                    })?;
                (
                    selected.is_some(),
                    selected,
                    "Downloaded image saved.".into(),
                )
            }
            Command::UseAsLink(id) => {
                let Some(Content::LinkedImage { source, .. }) = next
                    .items()
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| &item.content)
                else {
                    return Ok(None);
                };
                let link = Content::Link(source.clone());
                let selected = replace_item(&mut next, &mut additions, id, link)?;
                (
                    selected.is_some(),
                    selected,
                    "Original link restored.".into(),
                )
            }
            Command::ReorderMany(ids, to) => (
                next.reorder_many(&ids, to),
                None,
                "Selected item order saved.".into(),
            ),
            Command::SetGroupColor(ids, color) => (
                next.set_group_color(&ids, color),
                None,
                if color.is_some() {
                    "Group color saved.".into()
                } else {
                    "Group color cleared.".into()
                },
            ),
            Command::Undo => (next.undo(), None, "Undo saved.".into()),
            Command::Redo => (next.redo(), None, "Redo saved.".into()),
            Command::Stop
            | Command::Placement
            | Command::Theme(_)
            | Command::View
            | Command::SetView(_)
            | Command::Reload(_, _) => {
                return Ok(None);
            }
        };
        if !changed {
            // Duplicate-only imports still select their existing match, while
            // leaving the manifest and both history stacks untouched.
            return Ok(if importing {
                selected.map(|selected| (Some(selected), message, None))
            } else {
                None
            });
        }
        if selected.is_none() {
            let old: HashSet<_> = self.history.items().iter().map(|i| i.id).collect();
            selected = next
                .items()
                .iter()
                .find(|i| !old.contains(&i.id))
                .map(|i| i.id);
        }
        let warning = match self.store.save(&next) {
            Ok(warning) => warning,
            Err(error) => {
                // Failed attempts may have staged objects, but cannot have changed
                // the old manifest. Keep everything reachable by the old history.
                let _ = self.store.collect(self.history.retained());
                return Err(ChangeError {
                    problem: Problem::Save,
                    message: error,
                });
            }
        };
        self.history = next;
        self.assets.extend(additions);
        let retained: HashSet<_> = self.history.retained().map(|i| i.id).collect();
        self.assets.retain(|id, _| retained.contains(id));
        Ok(Some((selected, message, warning)))
    }
}

fn replace_item(
    history: &mut History,
    additions: &mut Vec<(Uuid, Asset)>,
    id: Uuid,
    content: Content,
) -> Result<Option<Uuid>, String> {
    let selected = history
        .replace(id, content)
        .map_err(|error| error.to_string())?;
    if let Some(id) = selected {
        let item = history.items().iter().find(|item| item.id == id).unwrap();
        additions.push((id, prepare_asset(item)?));
    }
    Ok(selected)
}

fn prepare(input: Import) -> Result<Vec<Item>, String> {
    let contents = match input {
        Import::Contents(contents) => contents,
        Import::Paths(paths) => {
            if paths.len() > MAX_IMPORT_ITEMS {
                return Err(format!("Import at most {MAX_IMPORT_ITEMS} paths at once."));
            }
            paths
                .into_iter()
                .map(|path| pantry_transfer::reference(&path).map_err(|e| e.to_string()))
                .collect::<Result<Vec<_>, _>>()?
        }
        Import::Bytes { mime, bytes } => {
            pantry_transfer::decode(&mime, &bytes).map_err(|e| e.to_string())?
        }
        Import::Native(incoming) => prepare_native(incoming)?,
        Import::Text(text) => vec![Content::text(text).map_err(|e| e.to_string())?],
        Import::PlainText(text) => vec![Content::plain_text(text).map_err(|e| e.to_string())?],
    };
    if contents.len() > MAX_IMPORT_ITEMS {
        return Err(format!("Import at most {MAX_IMPORT_ITEMS} items at once."));
    }
    Ok(contents.into_iter().map(Item::new).collect())
}

fn prepare_native(Incoming(representations): Incoming) -> Result<Vec<Content>, String> {
    let mut last_error = "The offer has no supported content.".to_owned();
    let mut named_file: Option<(&str, &[u8])> = None;
    let has_png = representations
        .iter()
        .any(|(mime, bytes)| mime == pantry_transfer::MIME_PNG && !bytes.is_empty());
    for (mime, bytes) in &representations {
        if mime == pantry_transfer::MIME_URI
            && let Some((mime, bytes)) = named_file.take()
            && let Some(image) = crate::browser_image::fallback_png(mime, bytes)
        {
            return Ok(image);
        }
        match crate::browser_image::decode(mime, bytes, !has_png) {
            Ok(contents) => return Ok(contents),
            Err(error) => last_error = error,
        }
        if has_png && crate::browser_image::is_named_file(mime) {
            named_file = Some((mime, bytes));
        }
    }
    named_file
        .and_then(|(mime, bytes)| crate::browser_image::fallback_png(mime, bytes))
        .ok_or(last_error)
}
fn prepare_asset(item: &Item) -> Result<Asset, String> {
    Ok(Asset {
        offer: Arc::new(Offer::from_content(&item.content).map_err(|e| e.to_string())?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tests::Directory;

    #[test]
    fn browser_paste_imports_the_original_or_the_offered_png_once() {
        let original = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let png = pantry_transfer::jpeg_xl_to_png(original, pantry_core::MAX_IMAGE_BYTES).unwrap();
        let offer = |src: &str| {
            Incoming(vec![
                (
                    "text/html".into(),
                    format!(r#"<img src="{src}">"#).into_bytes(),
                ),
                (pantry_transfer::MIME_PNG.into(), png.to_vec()),
            ])
        };
        let inline = base64::engine::general_purpose::STANDARD.encode(original);
        assert_eq!(
            prepare_native(offer(&format!("data:image/jxl;base64,{inline}"))).unwrap(),
            [Content::Jxl(original.as_slice().into())]
        );
        assert_eq!(
            prepare_native(offer("data:image/gif;base64,R0lGODlh")).unwrap(),
            [Content::Png(png)]
        );
    }

    fn state(root: &Directory, name: &str, avoid_duplicates: bool) -> State {
        let (store, history) = Store::open(&root.0, name).unwrap();
        State {
            history,
            store,
            assets: HashMap::new(),
            avoid_duplicates,
        }
    }
    fn note(text: &str) -> Content {
        Content::text(text).unwrap()
    }
    fn confirmed(client: &Client, command: Command) -> Result<(), String> {
        client
            .submit_confirmed(command, Arc::new(|| {}))
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
    }
    fn wait_idle(client: &Client) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while client.busy() {
            assert!(
                std::time::Instant::now() < deadline,
                "save worker did not become idle"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn downloaded_image_survives_reopen_and_restores_exact_source_link() {
        use std::io::{BufRead, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(3, 2, image::Rgba([30, 80, 120, 190]))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let bytes = encoded.into_inner();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let original = format!(
            "  http://{}/photo?q=1#fragment\n",
            listener.local_addr().unwrap()
        );
        let response_body = bytes.clone();
        let (release_response, response_ready) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = std::io::BufReader::new(&stream);
            loop {
                let mut line = String::new();
                assert!(request.read_line(&mut line).unwrap() != 0);
                if line == "\r\n" {
                    break;
                }
            }
            response_ready.recv_timeout(Duration::from_secs(5)).unwrap();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            )
            .unwrap();
            stream.write_all(&response_body).unwrap();
        });

        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "image-link").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            Default::default(),
        )
        .unwrap();
        let client = &session.client;
        let link = note(&original);
        confirmed(
            client,
            Command::Import(Import::Contents(vec![
                note("before"),
                link.clone(),
                note("after"),
            ])),
        )
        .unwrap();
        let snapshot = client.take().snapshot.unwrap();
        let id = snapshot.items[1].id;
        let Content::Link(source) = link.clone() else {
            unreachable!()
        };
        client.download_image(id, source, Arc::new(|| {})).unwrap();
        assert_eq!(client.downloading_image(), Some(id));
        // The shelf save worker can still process edits while HTTP is waiting.
        confirmed(client, Command::Reorder(id, 1)).unwrap();
        release_response.send(()).unwrap();
        wait_idle(client);
        let result = client.take();
        let snapshot = result
            .snapshot
            .unwrap_or_else(|| panic!("{:?}", result.notices));
        server.join().unwrap();
        let image = snapshot.items[1].clone();
        assert_eq!(snapshot.items[0].title, "before");
        assert_eq!(snapshot.items[2].title, "after");
        assert_eq!(snapshot.selected, None);
        assert_eq!(result.replaced, Some((id, image.id)));
        assert_eq!(image.content.kind(), pantry_core::ItemKind::Image);
        let offer = &snapshot.assets[&image.id].offer;
        assert_eq!(
            offer.bytes_for(pantry_transfer::MIME_PNG).unwrap().as_ref(),
            bytes
        );
        assert!(offer.bytes_for(pantry_transfer::MIME_TEXT).is_none());
        confirmed(client, Command::Undo).unwrap();
        assert_eq!(client.take().snapshot.unwrap().items[1].content, link);
        confirmed(client, Command::Redo).unwrap();
        drop(session);

        let (store, history) = Store::open(&root.0, "image-link").unwrap();
        assert_eq!(history.items()[1].content, image.content);
        let mut state = State {
            store,
            history,
            assets: HashMap::new(),
            avoid_duplicates: false,
        };
        state.change(Command::UseAsLink(image.id)).unwrap();
        assert_eq!(state.history.items()[1].content, link);
        assert!(
            state
                .change(Command::UseDownloadedImage {
                    id,
                    image: image.content.clone()
                })
                .unwrap()
                .is_none()
        );
        state.change(Command::Undo).unwrap();
        assert_eq!(state.history.items()[1].content, image.content);
    }

    #[test]
    fn content_import_preserves_exact_kinds_and_missing_references_with_fresh_ids() {
        let root = Directory::new();
        let mut state = state(&root, "contents", false);
        let original = Item::new(Content::plain_text("https://example.org/").unwrap());
        let missing = Content::Reference {
            path: root.0.join("missing"),
            directory: true,
        };
        state
            .change(Command::Import(Import::Contents(vec![
                original.content.clone(),
                missing.clone(),
            ])))
            .unwrap();
        assert_eq!(state.history.items().len(), 2);
        assert_ne!(state.history.items()[0].id, original.id);
        assert_eq!(state.history.items()[0].content, original.content);
        assert_eq!(state.history.items()[1].content, missing);
        assert_eq!(state.assets.len(), 2);
        state.change(Command::Undo).unwrap();
        assert!(state.history.items().is_empty());
        assert!(state.change(Command::Undo).unwrap().is_none());
        state.change(Command::Redo).unwrap();
        assert_eq!(state.history.items()[1].content, missing);
        assert!(prepare(Import::Contents(vec![note("a"); MAX_IMPORT_ITEMS + 1])).is_err());
    }

    #[test]
    fn group_color_assignment_saves_without_replacing_items_or_resetting_selection() {
        let root = Directory::new();
        let mut state = state(&root, "grouped", false);
        state
            .change(Command::Import(Import::Contents(vec![
                note("one"),
                note("two"),
                note("three"),
            ])))
            .unwrap();
        let original = state.history.items().to_vec();
        let ids = [original[2].id, original[0].id];
        let offer = state.assets[&ids[0]].offer.clone();
        let (selected, _, _) = state
            .change(Command::SetGroupColor(
                ids.to_vec(),
                Some(GroupColor::Violet),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(selected, None);
        assert!(Arc::ptr_eq(&state.assets[&ids[0]].offer, &offer));
        assert_eq!(
            state.history.items()[0].group_color,
            Some(GroupColor::Violet)
        );
        assert_eq!(state.history.items()[1].group_color, None);
        assert_eq!(
            state.history.items()[2].group_color,
            Some(GroupColor::Violet)
        );
        assert!(
            state
                .change(Command::RemoveTransferred(original.clone()))
                .is_err()
        );
        assert_eq!(state.history.items().len(), 3);

        state.change(Command::Undo).unwrap();
        assert!(
            state
                .history
                .items()
                .iter()
                .all(|item| item.group_color.is_none())
        );
        state.change(Command::Redo).unwrap();
        drop(state);

        let (_store, restored) = Store::open(&root.0, "grouped").unwrap();
        assert_eq!(restored.items().len(), original.len());
        for (item, previous) in restored.items().iter().zip(&original) {
            assert_eq!(item.id, previous.id);
            assert_eq!(item.content, previous.content);
            assert_eq!(
                item.group_color,
                ids.contains(&item.id).then_some(GroupColor::Violet)
            );
        }
    }

    #[test]
    fn positioned_import_resolves_against_the_worker_order_and_filters_duplicates() {
        let root = Directory::new();
        let mut state = state(&root, "positioned-import", true);
        state
            .change(Command::Import(Import::Contents(vec![
                note("left"),
                note("right"),
                note("tail"),
            ])))
            .unwrap();
        let items = state.history.items();
        let (left, right) = (items[0].id, items[1].id);
        let anchor = InsertionAnchor::at(items, 1);
        state.change(Command::Remove(right)).unwrap();
        state.change(Command::Reorder(left, 1)).unwrap();

        state
            .change(Command::ImportAt(
                Import::Contents(vec![note("tail"), note("first"), note("second")]),
                anchor,
            ))
            .unwrap();
        let titles = |state: &State| {
            state
                .history
                .items()
                .iter()
                .map(|item| item.title.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(&state), ["tail", "left", "first", "second"]);
        state.change(Command::Undo).unwrap();
        assert_eq!(titles(&state), ["tail", "left"]);
        state.change(Command::Redo).unwrap();
        assert_eq!(titles(&state), ["tail", "left", "first", "second"]);
    }

    #[test]
    fn duplicate_setting_off_keeps_existing_and_batch_duplicates() {
        let root = Directory::new();
        let mut state = state(&root, "duplicates-off", false);
        state
            .change(Command::Import(Import::Text("same".into())))
            .unwrap();
        state
            .change(Command::Import(Import::Contents(vec![
                note("same"),
                note("same"),
            ])))
            .unwrap();
        assert_eq!(state.history.items().len(), 3);
        assert_eq!(
            state
                .history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<HashSet<_>>()
                .len(),
            3
        );
        state.change(Command::Undo).unwrap();
        assert_eq!(state.history.items().len(), 1);
    }

    #[test]
    fn duplicate_filter_preserves_order_and_kind_with_one_atomic_batch() {
        let root = Directory::new();
        let mut state = state(&root, "duplicates-on", false);
        state
            .change(Command::Import(Import::Contents(vec![
                note("existing"),
                note("existing"),
            ])))
            .unwrap();
        let existing = state
            .history
            .items()
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>();
        state.avoid_duplicates = true;
        let url = "https://example.org/";
        state
            .change(Command::Import(Import::Contents(vec![
                note("existing"),
                note("new"),
                note("new"),
                note(url),
                Content::plain_text(url).unwrap(),
                note("tail"),
            ])))
            .unwrap();
        assert_eq!(
            state
                .history
                .items()
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            ["existing", "existing", "new", url, url, "tail"]
        );
        assert_eq!(state.history.items()[0].id, existing[0]);
        assert_eq!(state.history.items()[1].id, existing[1]);
        assert!(matches!(state.history.items()[3].content, Content::Link(_)));
        assert!(matches!(state.history.items()[4].content, Content::Text(_)));
        state.change(Command::Undo).unwrap();
        assert_eq!(state.history.items().len(), 2);
        state.change(Command::Redo).unwrap();
        assert_eq!(state.history.items().len(), 6);
    }

    #[test]
    fn duplicate_only_import_selects_existing_without_saving_or_clearing_redo() {
        let root = Directory::new();
        let mut state = state(&root, "duplicate-noop", true);
        state
            .change(Command::Import(Import::Text("existing".into())))
            .unwrap();
        let id = state.history.items()[0].id;
        state
            .change(Command::Import(Import::Text("later".into())))
            .unwrap();
        state.change(Command::Undo).unwrap();
        let manifest = root.0.join("ing.ovenl.pantry/duplicate-noop/manifest.json");
        // A duplicate-only import has no new content commit to fail.
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        let change = state
            .change(Command::Import(Import::Text("existing".into())))
            .unwrap()
            .unwrap();
        assert_eq!(change.0, Some(id));
        assert_eq!(state.history.items().len(), 1);
        assert!(state.history.can_redo());
        std::fs::remove_dir(&manifest).unwrap();
        state.change(Command::Undo).unwrap();
        assert!(state.history.items().is_empty());
    }

    #[test]
    fn missing_or_unchanged_reorder_does_not_publish_a_selection() {
        let root = Directory::new();
        let mut state = state(&root, "reorder-noop", false);
        state
            .change(Command::Import(Import::Text("keep".into())))
            .unwrap();
        let id = state.history.items()[0].id;
        assert!(
            state
                .change(Command::Reorder(Uuid::new_v4(), 0))
                .unwrap()
                .is_none()
        );
        assert!(state.change(Command::Reorder(id, 0)).unwrap().is_none());
    }

    #[test]
    fn save_warning_keeps_committed_snapshot_but_does_not_confirm_a_durable_save() {
        let root = Directory::new();
        let mut state = state(&root, "save-warning", false);
        let mut change = state
            .change(Command::Import(Import::Text("saved".into())))
            .unwrap()
            .unwrap();
        // The storage boundary reports a post-commit sync/cleanup warning.
        change.2 = Some("Saved, but disk durability could not be confirmed.".into());
        let mailbox = Mutex::new(Mailbox::default());
        let error = publish_change(
            &state,
            &mailbox,
            &Notifier::default(),
            Ok(Some(change)),
            true,
            None,
        )
        .unwrap_err();
        assert_eq!(error.problem, Problem::Storage);
        assert!(error.message.contains("may already be saved"));
        assert!(error.message.contains("durability"));
        assert!(
            mailbox
                .lock()
                .unwrap()
                .notices
                .iter()
                .any(|(message, error)| {
                    *error && message.contains("Check the destination shelf before retrying")
                })
        );
        assert_eq!(
            mailbox.lock().unwrap().snapshot.as_ref().unwrap().items[0].title,
            "saved"
        );
        assert!(state.history.can_undo());
    }

    #[test]
    fn every_import_route_uses_the_same_duplicate_filter() {
        let root = Directory::new();
        let mut state = state(&root, "import-routes", true);
        let path = root.0.join("file");
        std::fs::write(&path, b"source").unwrap();
        let inputs = [
            Import::Text("note".into()),
            Import::PlainText("note".into()),
            Import::Bytes {
                mime: pantry_transfer::MIME_TEXT.into(),
                bytes: b"note".to_vec(),
            },
            Import::Contents(vec![note("note")]),
            Import::Paths(vec![path.clone(), path.clone()]),
            Import::Contents(vec![Content::Reference {
                path,
                directory: false,
            }]),
        ];
        for input in inputs {
            state.change(Command::Import(input)).unwrap();
        }
        assert_eq!(state.history.items().len(), 2);
        state.change(Command::Undo).unwrap();
        assert_eq!(state.history.items().len(), 1);
        state.change(Command::Undo).unwrap();
        assert!(state.history.items().is_empty());
    }

    #[test]
    fn failed_unique_batch_does_not_publish_partial_items_or_assets() {
        let root = Directory::new();
        let mut state = state(&root, "batch-failure", true);
        state
            .change(Command::Import(Import::Text("keep".into())))
            .unwrap();
        let id = state.history.items()[0].id;
        let manifest = root.0.join("ing.ovenl.pantry/batch-failure/manifest.json");
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        assert!(
            state
                .change(Command::Import(Import::Contents(vec![
                    note("keep"),
                    note("new"),
                    note("new"),
                    note("tail")
                ])))
                .is_err()
        );
        assert_eq!(state.history.items().len(), 1);
        assert_eq!(state.history.items()[0].id, id);
        assert_eq!(state.assets.keys().copied().collect::<Vec<_>>(), [id]);
        std::fs::remove_dir(&manifest).unwrap();
        state.change(Command::Undo).unwrap();
        assert!(state.history.items().is_empty());
    }

    #[test]
    fn relink_replaces_a_reference_in_place_and_keeps_original_sources() {
        let root = Directory::new();
        let mut state = state(&root, "relink", false);
        let previous = root.0.join("missing");
        let replacement = root.0.join("found");
        std::fs::write(&replacement, b"source stays untouched").unwrap();
        state
            .change(Command::Import(Import::Contents(vec![
                note("before"),
                Content::Reference {
                    path: previous.clone(),
                    directory: false,
                },
                note("after"),
            ])))
            .unwrap();
        let old = state.history.items()[1].clone();
        let change = state
            .change(Command::Relink {
                id: old.id,
                path: replacement.clone(),
            })
            .unwrap()
            .unwrap();
        let repaired = state.history.items()[1].clone();
        assert_ne!(repaired.id, old.id);
        assert_eq!(change.0, Some(repaired.id));
        assert_eq!(
            repaired.content,
            Content::Reference {
                path: replacement.clone(),
                directory: false
            }
        );
        assert_eq!(state.history.items()[0].title, "before");
        assert_eq!(state.history.items()[2].title, "after");
        assert!(state.assets.contains_key(&old.id));
        assert!(state.assets.contains_key(&repaired.id));
        state.change(Command::Undo).unwrap();
        assert_eq!(state.history.items()[1].id, old.id);
        state.change(Command::Redo).unwrap();
        assert_eq!(state.history.items()[1].id, repaired.id);
        assert_eq!(
            std::fs::read(replacement).unwrap(),
            b"source stays untouched"
        );
        assert!(!previous.exists());
    }

    #[test]
    fn relink_rejects_missing_items_nonreferences_missing_paths_and_type_mismatches() {
        let root = Directory::new();
        let mut state = state(&root, "relink-validation", false);
        let file = root.0.join("file");
        let folder = root.0.join("folder");
        std::fs::write(&file, b"keep").unwrap();
        std::fs::create_dir(&folder).unwrap();
        state
            .change(Command::Import(Import::Contents(vec![
                note("note"),
                Content::Reference {
                    path: root.0.join("missing-folder"),
                    directory: true,
                },
                Content::Reference {
                    path: root.0.join("missing-file"),
                    directory: false,
                },
            ])))
            .unwrap();
        let ids = state
            .history
            .items()
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>();
        for (id, path) in [
            (Uuid::new_v4(), file.clone()),
            (ids[0], file.clone()),
            (ids[1], file.clone()),
            (ids[2], folder.clone()),
            (ids[2], root.0.join("absent")),
        ] {
            assert!(state.change(Command::Relink { id, path }).is_err());
            assert_eq!(
                state
                    .history
                    .items()
                    .iter()
                    .map(|item| item.id)
                    .collect::<Vec<_>>(),
                ids
            );
        }
        state
            .change(Command::Relink {
                id: ids[1],
                path: folder.clone(),
            })
            .unwrap();
        assert_eq!(
            state.history.items()[1].content,
            Content::Reference {
                path: folder,
                directory: true
            }
        );
        assert_eq!(std::fs::read(file).unwrap(), b"keep");
    }

    #[test]
    fn transferred_removal_checks_every_identity_and_content_before_removing() {
        let root = Directory::new();
        let mut state = state(&root, "transferred", false);
        state
            .change(Command::Import(Import::Contents(vec![
                note("one"),
                note("two"),
                note("three"),
            ])))
            .unwrap();
        let original = state.history.items().to_vec();
        let mut altered = original[2].clone();
        altered.content = note("changed");
        assert!(
            state
                .change(Command::RemoveTransferred(vec![
                    original[0].clone(),
                    altered
                ]))
                .is_err()
        );
        assert!(
            state
                .change(Command::RemoveTransferred(vec![
                    original[0].clone(),
                    Item::new(note("absent"))
                ]))
                .is_err()
        );
        assert_eq!(state.history.items().len(), 3);
        state
            .change(Command::RemoveTransferred(vec![
                original[0].clone(),
                original[2].clone(),
            ]))
            .unwrap();
        assert_eq!(
            state
                .history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [original[1].id]
        );
        state.change(Command::Undo).unwrap();
        assert_eq!(
            state
                .history
                .items()
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            original.iter().map(|item| item.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn confirmed_commands_acknowledge_committed_snapshots_and_noops() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "confirmed").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            Default::default(),
        )
        .unwrap();
        wait_idle(&session.client);
        session.client.take();
        let (wake_tx, wake_rx) = mpsc::channel();
        let completion = session
            .client
            .submit_confirmed(
                Command::Import(Import::Text("committed".into())),
                Arc::new(move || {
                    let _ = wake_tx.send(());
                }),
            )
            .unwrap();
        completion
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        wake_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let snapshot = session.client.take().snapshot.unwrap();
        assert_eq!(snapshot.items[0].title, "committed");
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.0.join("ing.ovenl.pantry/confirmed/manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["items"][0]["id"], snapshot.items[0].id.to_string());
        assert!(!session.client.busy());
        confirmed(&session.client, Command::Remove(Uuid::new_v4())).unwrap();
        assert!(session.client.take().snapshot.is_none());
        let client = session.client.clone();
        drop(session);
        assert!(
            client
                .submit_confirmed(Command::Undo, Arc::new(|| {}))
                .is_err()
        );
    }

    #[test]
    fn confirmed_save_failure_keeps_snapshot_history_and_source_entries() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "confirmed-failure").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            Default::default(),
        )
        .unwrap();
        confirmed(
            &session.client,
            Command::Import(Import::Text("keep".into())),
        )
        .unwrap();
        let old = session.client.take().snapshot.unwrap().items;
        let manifest = root
            .0
            .join("ing.ovenl.pantry/confirmed-failure/manifest.json");
        let saved = std::fs::read(&manifest).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        assert!(confirmed(&session.client, Command::RemoveTransferred(old.clone())).is_err());
        assert!(session.client.take().snapshot.is_none());
        assert!(!session.client.busy());
        std::fs::remove_dir(&manifest).unwrap();
        std::fs::write(&manifest, saved).unwrap();
        confirmed(&session.client, Command::RemoveTransferred(old)).unwrap();
        assert!(session.client.take().snapshot.unwrap().items.is_empty());
        confirmed(&session.client, Command::Undo).unwrap();
        assert_eq!(
            session.client.take().snapshot.unwrap().items[0].title,
            "keep"
        );
    }

    #[test]
    fn confirmed_duplicate_import_checks_storage_without_consuming_redo() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "confirmed-duplicate").unwrap();
        let defaults = crate::config::GlobalConfig {
            avoid_duplicates: true,
            ..Default::default()
        };
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        confirmed(
            &session.client,
            Command::Import(Import::Text("keep".into())),
        )
        .unwrap();
        let id = session.client.take().snapshot.unwrap().items[0].id;
        confirmed(
            &session.client,
            Command::Import(Import::Text("future".into())),
        )
        .unwrap();
        confirmed(&session.client, Command::Undo).unwrap();
        assert!(session.client.take().snapshot.unwrap().can_redo);
        let manifest = root
            .0
            .join("ing.ovenl.pantry/confirmed-duplicate/manifest.json");
        let saved = std::fs::read(&manifest).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        assert!(
            confirmed(
                &session.client,
                Command::Import(Import::Text("keep".into()))
            )
            .is_err()
        );
        assert!(session.client.take().snapshot.is_none());
        std::fs::remove_dir(&manifest).unwrap();
        std::fs::write(&manifest, saved).unwrap();
        confirmed(
            &session.client,
            Command::Import(Import::Text("keep".into())),
        )
        .unwrap();
        let snapshot = session.client.take().snapshot.unwrap();
        assert_eq!(snapshot.selected, Some(id));
        assert!(snapshot.can_redo);
        confirmed(&session.client, Command::Redo).unwrap();
        assert_eq!(session.client.take().snapshot.unwrap().items.len(), 2);
        confirmed(&session.client, Command::Undo).unwrap();
        confirmed(&session.client, Command::Undo).unwrap();
        assert!(session.client.take().snapshot.unwrap().items.is_empty());
    }

    #[test]
    fn duplicate_defaults_and_shelf_override_apply_at_start_and_reload() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "duplicate-settings").unwrap();
        let defaults = crate::config::GlobalConfig {
            avoid_duplicates: true,
            ..Default::default()
        };
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        confirmed(
            &session.client,
            Command::Import(Import::Contents(vec![note("same"), note("same")])),
        )
        .unwrap();
        let snapshot = session.client.take().snapshot.unwrap();
        let original_id = snapshot.items[0].id;
        assert_eq!(snapshot.items.len(), 1);
        confirmed(
            &session.client,
            Command::Import(Import::Text("same".into())),
        )
        .unwrap();
        assert_eq!(
            session.client.take().snapshot.unwrap().selected,
            Some(original_id)
        );
        crate::settings_data::update(
            &root.0.join("ing.ovenl.pantry/duplicate-settings"),
            |saved| saved.set("imports.avoid_duplicates", Some("false")),
        )
        .unwrap();
        session
            .client
            .reload(defaults, Arc::new(|| {}))
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        confirmed(
            &session.client,
            Command::Import(Import::Text("same".into())),
        )
        .unwrap();
        assert_eq!(session.client.take().snapshot.unwrap().items.len(), 2);
        drop(session);
        let (store, history) = Store::open(&root.0, "duplicate-settings").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        confirmed(
            &session.client,
            Command::Import(Import::Text("same".into())),
        )
        .unwrap();
        assert_eq!(session.client.take().snapshot.unwrap().items.len(), 3);
    }
    #[test]
    fn global_defaults_apply_only_without_per_shelf_overrides() {
        use pantry_ui::{Theme, ViewMode, ViewSettings};
        let root = Directory::new();
        let defaults = crate::config::GlobalConfig {
            theme: Theme::Darcula,
            view: ViewSettings {
                mode: ViewMode::Rows,
                square_size: 80.0,
                row_width: 320.0,
                hide_shelf_name: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let (store, history) = Store::open(&root.0, "new").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        assert_eq!(session.client.theme(), Theme::Darcula);
        assert_eq!(session.client.view(), defaults.view);
        session.client.remember_view(ViewSettings {
            mode: ViewMode::Squares,
            square_size: 144.0,
            row_width: 320.0,
            hide_shelf_name: false,
            ..Default::default()
        });
        drop(session);
        let (store, history) = Store::open(&root.0, "new").unwrap();
        store.save_theme(Theme::Nord).unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        assert_eq!(session.client.theme(), Theme::Nord);
        assert_eq!(
            session.client.view(),
            ViewSettings {
                mode: ViewMode::Squares,
                square_size: 144.0,
                row_width: 320.0,
                hide_shelf_name: false,
                ..Default::default()
            }
        );
    }
    #[test]
    fn size_gesture_does_not_save_the_constrained_mode_or_inherited_width() {
        use pantry_ui::{ViewMode, ViewSettings};
        let root = Directory::new();
        let defaults = crate::config::GlobalConfig {
            view: ViewSettings {
                mode: ViewMode::Rows,
                square_size: 112.0,
                row_width: 200.0,
                hide_shelf_name: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let (store, history) = Store::open(&root.0, "gesture").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        let presented = ViewSettings {
            mode: ViewMode::Squares,
            ..defaults.view
        };
        session.client.remember_view_change(
            presented,
            ViewSettings {
                square_size: 144.0,
                ..presented
            },
        );
        drop(session);
        let saved = crate::settings_data::load(&root.0.join("ing.ovenl.pantry/gesture")).unwrap();
        assert_eq!(saved.get("view.mode"), None);
        assert_eq!(saved.get("view.row_width"), None);
        assert_eq!(saved.get("view.square_size"), Some("144".into()));
        assert_eq!(saved.resolve(defaults).1.mode, ViewMode::Rows);
    }

    #[test]
    fn header_toggle_saves_only_the_shelf_visibility_override() {
        let root = Directory::new();
        let mut defaults = crate::config::GlobalConfig::default();
        defaults.view.hide_shelf_name = true;
        let (store, history) = Store::open(&root.0, "header").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        session.client.remember_view(pantry_ui::ViewSettings {
            hide_shelf_name: false,
            ..defaults.view
        });
        assert!(!session.client.view().hide_shelf_name);
        drop(session);

        let saved = crate::storage::shelf_overrides(&root.0, "header").unwrap();
        assert_eq!(
            saved.view,
            crate::settings_data::ViewOverrides {
                hide_shelf_name: Some(false),
                ..Default::default()
            }
        );
        let (store, _) = Store::open(&root.0, "header").unwrap();
        assert!(!store.resolved_view(defaults.view).unwrap().hide_shelf_name);
    }

    #[test]
    fn grouping_view_change_persists_only_grouping_for_the_selected_shelf() {
        use pantry_ui::{ShelfGrouping, ViewSettings};

        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "grouping").unwrap();
        let defaults = crate::config::GlobalConfig::default();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        session.client.remember_view(ViewSettings {
            grouping: ShelfGrouping::Color,
            ..defaults.view
        });
        assert_eq!(session.client.view().grouping, ShelfGrouping::Color);
        drop(session);

        let saved = crate::storage::shelf_overrides(&root.0, "grouping").unwrap();
        assert_eq!(
            saved.view,
            crate::settings_data::ViewOverrides {
                grouping: Some(ShelfGrouping::Color),
                ..Default::default()
            }
        );
        let (store, _) = Store::open(&root.0, "grouping").unwrap();
        assert_eq!(
            store.resolved_view(defaults.view).unwrap().grouping,
            ShelfGrouping::Color
        );
        let (other, _) = Store::open(&root.0, "other").unwrap();
        assert_eq!(
            other.resolved_view(defaults.view).unwrap().grouping,
            ShelfGrouping::Flat
        );
    }

    #[test]
    fn group_orders_persist_independently_from_stale_view_snapshots() {
        use pantry_ui::{GroupOrder, ViewSettings};

        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "group-order").unwrap();
        let defaults = crate::config::GlobalConfig::default();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        let presented = defaults.view;
        let mut colors = presented.group_order.colors;
        colors.rotate_right(1);
        let uncolored_index = 0;
        let mut types = presented.group_order.types;
        types.rotate_left(1);
        session.client.remember_view_change(
            presented,
            ViewSettings {
                group_order: GroupOrder {
                    colors,
                    uncolored_index,
                    ..presented.group_order
                },
                ..presented
            },
        );
        session.client.remember_view_change(
            presented,
            ViewSettings {
                group_order: GroupOrder {
                    types,
                    ..presented.group_order
                },
                ..presented
            },
        );
        let expected = GroupOrder {
            colors,
            types,
            uncolored_index,
        };
        assert_eq!(session.client.view().group_order, expected);
        drop(session);

        let saved = crate::storage::shelf_overrides(&root.0, "group-order").unwrap();
        assert_eq!(
            saved.view,
            crate::settings_data::ViewOverrides {
                color_group_order: Some(colors),
                uncolored_group_index: Some(uncolored_index),
                type_group_order: Some(types),
                ..Default::default()
            }
        );
        let (store, _) = Store::open(&root.0, "group-order").unwrap();
        assert_eq!(
            store.resolved_view(defaults.view).unwrap().group_order,
            expected
        );
        let (other, _) = Store::open(&root.0, "other").unwrap();
        assert_eq!(
            other.resolved_view(defaults.view).unwrap().group_order,
            GroupOrder::default()
        );
    }

    #[test]
    fn group_order_queued_during_explicit_view_save_remains_pending() {
        use crate::resident::ViewPatch;
        use pantry_ui::ViewSettings;

        let defaults = ViewSettings::default();
        let cache = Mutex::new(ViewCache {
            current: defaults,
            written: defaults,
            dirty: false,
            pending: ViewPatch::default(),
        });
        let explicit = ViewPatch {
            row_width: Some(240.0),
            ..Default::default()
        };
        let mut colors = defaults.group_order.colors;
        colors.rotate_right(1);
        let dragged = ViewPatch {
            color_group_order: Some(colors),
            uncolored_group_index: Some(0),
            ..Default::default()
        };
        save_view_patch(&cache, explicit, |patch| {
            assert_eq!(patch.row_width, Some(240.0));
            let mut cache = cache.lock().unwrap();
            cache.current = dragged.apply(cache.current)?;
            cache.pending = dragged;
            cache.dirty = true;
            Ok(())
        })
        .unwrap();

        let cache = cache.lock().unwrap();
        assert_eq!(cache.current.row_width, 240.0);
        assert_eq!(cache.current.group_order.colors, colors);
        assert_eq!(cache.current.group_order.uncolored_index, 0);
        assert_eq!(cache.written.row_width, 240.0);
        assert_eq!(cache.written.group_order, defaults.group_order);
        assert!(cache.dirty);
        assert_eq!(cache.pending.color_group_order, Some(colors));
        assert_eq!(cache.pending.uncolored_group_index, Some(0));
    }

    #[test]
    fn close_button_view_change_saves_only_the_edited_shelf_fields() {
        use pantry_ui::CloseButtonPosition;

        let root = Directory::new();
        let mut defaults = crate::config::GlobalConfig::default();
        defaults.view.show_close_button = false;
        let (store, history) = Store::open(&root.0, "close-button").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        let shown = pantry_ui::ViewSettings {
            show_close_button: true,
            close_button_position: CloseButtonPosition::Left,
            ..defaults.view
        };
        session.client.remember_view(shown);
        assert_eq!(session.client.view(), shown);
        drop(session);

        let saved = crate::storage::shelf_overrides(&root.0, "close-button").unwrap();
        assert_eq!(
            saved.view,
            crate::settings_data::ViewOverrides {
                show_close_button: Some(true),
                close_button_position: Some(CloseButtonPosition::Left),
                ..Default::default()
            }
        );
    }

    #[test]
    fn live_reload_reports_failure_without_overwriting_saved_bytes() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "broken-reload").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            Default::default(),
        )
        .unwrap();
        let path = crate::storage::shelf_files::preferences(
            &root.0.join("ing.ovenl.pantry/broken-reload"),
            true,
        )
        .unwrap();
        crate::storage::write_new(&path, b"{broken").unwrap();
        let completion = session
            .client
            .reload(Default::default(), Arc::new(|| {}))
            .unwrap();
        let error = completion
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert!(error.contains("broken-reload.toml"));
        assert_eq!(std::fs::read(&path).unwrap(), b"{broken");
        assert_eq!(session.client.theme(), pantry_ui::Theme::Plain);
    }

    #[test]
    fn reload_globals_changes_inherited_fields_without_persisting_them() {
        use pantry_ui::{CloseButtonPosition, Theme, ViewMode};
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "reload").unwrap();
        store
            .patch_view(crate::resident::ViewPatch {
                square_size: Some(96.0),
                ..Default::default()
            })
            .unwrap();
        let path = root.0.join("config/shelves/reload.toml");
        let before = std::fs::read(&path).unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            Default::default(),
        )
        .unwrap();
        let mut next = crate::config::GlobalConfig {
            theme: Theme::Nord,
            view: pantry_ui::ViewSettings {
                mode: ViewMode::Rows,
                row_width: 200.0,
                hide_shelf_name: true,
                show_close_button: false,
                close_button_position: CloseButtonPosition::Left,
                ..Default::default()
            },
            behavior: pantry_ui::BehaviorSettings {
                allow_rows: false,
                ..Default::default()
            },
            ..Default::default()
        };
        session.client.submit(Command::Reload(next, None)).unwrap();
        wait_idle(&session.client);
        assert_eq!(session.client.theme(), Theme::Nord);
        assert_eq!(session.client.view().mode, ViewMode::Rows);
        assert_eq!(session.client.view().square_size, 96.0);
        assert_eq!(session.client.view().row_width, 200.0);
        assert!(session.client.view().hide_shelf_name);
        assert!(!session.client.view().show_close_button);
        assert_eq!(
            session.client.view().close_button_position,
            CloseButtonPosition::Left
        );
        assert!(!session.client.behavior().allow_rows);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        next.behavior.allow_rows = true;
        session.client.submit(Command::Reload(next, None)).unwrap();
        wait_idle(&session.client);
        assert_eq!(
            session
                .client
                .behavior()
                .constrain_mode(session.client.view().mode),
            ViewMode::Rows
        );
    }

    #[test]
    fn remote_view_patch_saves_only_requested_field() {
        use pantry_ui::{ViewMode, ViewSettings};
        let root = Directory::new();
        let defaults = crate::config::GlobalConfig {
            view: ViewSettings {
                mode: ViewMode::Squares,
                square_size: 112.0,
                row_width: 320.0,
                hide_shelf_name: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let (store, history) = Store::open(&root.0, "view-control").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            defaults,
        )
        .unwrap();
        session
            .client
            .submit(Command::SetView(crate::resident::ViewPatch {
                mode: Some(ViewMode::Rows),
                ..Default::default()
            }))
            .unwrap();
        drop(session);
        let (store, _) = Store::open(&root.0, "view-control").unwrap();
        assert_eq!(
            store.resolved_view(defaults.view).unwrap(),
            ViewSettings {
                mode: ViewMode::Rows,
                square_size: 112.0,
                row_width: 320.0,
                hide_shelf_name: false,
                ..Default::default()
            }
        );
    }
    #[test]
    fn theme_commands_flush_while_hidden_without_entering_undo_history() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "themes").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            crate::config::GlobalConfig::default(),
        )
        .unwrap();
        session
            .client
            .submit(Command::Import(Import::Text("undo this jar".into())))
            .unwrap();
        session
            .client
            .submit(Command::Theme(pantry_ui::Theme::Darcula))
            .unwrap();
        session.client.submit(Command::Undo).unwrap();
        drop(session);
        let (store, history) = Store::open(&root.0, "themes").unwrap();
        assert!(history.items().is_empty());
        assert_eq!(store.load_theme().unwrap(), pantry_ui::Theme::Darcula);
    }
    #[test]
    fn position_updates_coalesce_flush_on_quit_and_do_not_consume_history() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "positions").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            crate::config::GlobalConfig::default(),
        )
        .unwrap();
        session
            .client
            .submit(Command::Import(Import::Text("undo me".into())))
            .unwrap();
        for x in 0..1000 {
            session.client.remember(Placement {
                version: 1,
                monitor: "DP-1".into(),
                center: [f64::from(x), 300.0],
            });
        }
        session.client.submit(Command::Undo).unwrap();
        drop(session);
        let (store, history) = Store::open(&root.0, "positions").unwrap();
        assert!(history.items().is_empty());
        assert_eq!(
            store.load_placement().unwrap().unwrap().center,
            [999.0, 300.0]
        );
    }
    #[test]
    fn quitting_without_a_renderer_flushes_accepted_imports_and_clears_only_history() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "hidden").unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            crate::config::GlobalConfig::default(),
        )
        .unwrap();
        session
            .client
            .submit(Command::Import(Import::Text("save while hidden".into())))
            .unwrap();
        session
            .client
            .submit(Command::Import(Import::Text("undo this".into())))
            .unwrap();
        session.client.submit(Command::Undo).unwrap();
        drop(session);
        let (_, mut loaded) = Store::open(&root.0, "hidden").unwrap();
        assert_eq!(loaded.items().len(), 1);
        assert_eq!(loaded.items()[0].title, "save while hidden");
        assert!(!loaded.undo());
        assert!(!loaded.redo());
        assert_eq!(
            std::fs::read_dir(root.0.join("ing.ovenl.pantry/hidden/objects"))
                .unwrap()
                .count(),
            1
        );
    }
    #[test]
    fn failed_save_does_not_change_visible_state_or_consume_undo() {
        let root = Directory::new();
        let (store, history) = Store::open(&root.0, "failure").unwrap();
        let mut state = State {
            history,
            store,
            assets: HashMap::new(),
            avoid_duplicates: false,
        };
        state
            .change(Command::Import(Import::Text("keep".into())))
            .unwrap();
        // Turn the commit target into a directory to fail atomic replacement.
        // No disk-full simulation or user filesystem modification is required.
        let manifest = root.0.join("ing.ovenl.pantry/failure/manifest.json");
        let saved = std::fs::read(&manifest).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        assert!(state.change(Command::Undo).is_err());
        assert_eq!(state.history.items().len(), 1);
        std::fs::remove_dir(&manifest).unwrap();
        std::fs::write(&manifest, saved).unwrap();
        assert!(state.change(Command::Undo).unwrap().is_some());
        assert!(state.history.items().is_empty());
    }
}

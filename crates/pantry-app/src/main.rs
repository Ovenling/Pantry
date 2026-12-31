#![forbid(unsafe_code)]

mod audio;
mod browser_image;
mod browser_request;
mod config;
#[cfg(target_os = "linux")]
mod desktop;
mod desktop_controls;
mod favicon;
mod file_chooser;
mod file_icons;
#[cfg(windows)]
mod gpu;
mod host;
mod item_dialogs;
mod linked_image;
mod notifications;
mod placement;
mod preview;
mod preview_cache;
mod quick_look;
mod resident;
mod rolling_pin;
mod session;
mod settings_actions;
mod settings_appearance;
mod settings_data;
mod settings_host;
mod settings_model;
mod settings_shelves;
mod settings_ui;
mod shelf_transfer;
mod software_host;
mod software_painter;
mod special_preview;
mod storage;
mod topmost;

use base64::Engine;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, parser::ValueSource};
use clap_complete::{ArgValueCandidates, CompleteEnv, CompletionCandidate};
use notifications::{Notifier, Problem};
use pantry_core::{Content, InsertionAnchor, Shelf};
use pantry_platform::{Capabilities, Event as NativeEvent, Transfers};
use pantry_transfer::{MIME_TEXT, Offer, StagedFiles};
use pantry_ui::{Action, ShelfView, ViewData};
use session::{Command, Import};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    io::{self, BufRead, IsTerminal, Read, Write},
    path::PathBuf,
    process::{Command as ProcessCommand, Stdio},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const APP_DIRECTORY: &str = "ing.ovenl.pantry";

#[derive(Parser)]
#[command(
    name = "pantry",
    version,
    about = "A persistent desktop shelf for files, text, links, and images"
)]
struct Args {
    #[arg(skip)]
    paths: Vec<PathBuf>,
    #[arg(skip)]
    text: Vec<String>,
    #[arg(skip)]
    piped_png: Option<Vec<u8>>,
    /// Name of the shelf to control.
    #[arg(long, global = true, default_value = "Main Shelf", add = ArgValueCandidates::new(shelf_candidates))]
    shelf: String,
    /// Apply a shelf-level command to every saved or running shelf.
    #[arg(long, global = true, conflicts_with = "shelf")]
    all: bool,
    /// Replace an existing resident when starting the managed service.
    #[arg(long, global = true, hide = true)]
    replace: bool,
    /// Report readiness for an on-demand daemon launch.
    #[arg(long, global = true, hide = true)]
    resident_child: bool,
    /// Run the one process that owns all shelf windows.
    #[arg(long, global = true, hide = true)]
    daemon: bool,
    /// Shelves to load hidden when the managed daemon starts.
    #[arg(long, global = true, hide = true)]
    managed_shelf: Vec<String>,
    #[arg(long, global = true, hide = true)]
    stop_daemon: bool,
    /// Save an image of Pantry's own viewport for a controlled smoke test.
    #[arg(long, global = true, hide = true)]
    screenshot: Option<PathBuf>,
    /// Exit automatically after this many seconds (test fixture).
    #[arg(long, global = true, hide = true)]
    exit_after: Option<u64>,
    #[command(subcommand)]
    command: Option<ShelfCommand>,
}

#[derive(Clone, Debug, Subcommand)]
enum ShelfCommand {
    #[command(hide = true)]
    BrowserRequest,
    /// Open Pantry Settings without showing a shelf.
    Settings,
    /// Create and show a shelf, using a unique name unless --shelf is given.
    #[command(
        long_about = "Create and show a shelf. Without --shelf, Pantry gives it a unique shelf-* name. With --shelf NAME, it opens that named shelf, including one already saved. Pass --background to start it hidden."
    )]
    New {
        /// Start the shelf hidden instead of showing its window.
        #[arg(long)]
        background: bool,
        paths: Vec<PathBuf>,
    },
    /// Add notes or files to a shelf; accept piped text and images.
    #[command(
        long_about = "Add notes or file references to a shelf. Use add text for literal notes or add files for file references. Without a subcommand, read piped UTF-8 text as one note, or pipe a PNG, JPEG, WebP, JPEG XL, AVIF, or GIF image."
    )]
    Add {
        /// Add without changing whether the shelf window is visible.
        #[arg(long, global = true)]
        background: bool,
        #[command(subcommand)]
        command: Option<AddCommand>,
    },
    /// Show the shelf.
    Show { paths: Vec<PathBuf> },
    /// Hide the shelf.
    Hide,
    /// Toggle the shelf, starting it if needed.
    Toggle { paths: Vec<PathBuf> },
    /// List saved and running shelf names.
    ListShelves,
    /// Delete matching shelves and their saved data; running shelves are stopped first.
    #[command(
        long_about = "Delete shelves and all their saved data. Choose --all or one or more patterns matching entire shelf names. ? matches one character; * matches zero or more. Quote patterns so your shell does not expand them.\n\nBy default, Pantry lists every match and requires you to type y or yes before it stops running shelves and deletes them. --accept-clear skips the preview and prompt, then reports which shelves were deleted.\n\nExamples:\n  pantry clear 'shelf-*'\n  pantry clear --all --accept-clear"
    )]
    Clear {
        /// Skip the preview and confirmation prompt; print deleted shelves afterward.
        #[arg(long)]
        accept_clear: bool,
        patterns: Vec<String>,
    },
    /// Inspect or edit global defaults or a shelf's saved settings.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Close a shelf after saving its data; the daemon stays running.
    Quit,
    /// List the built-in color themes.
    ListThemes,
}

#[derive(Clone, Debug, Subcommand)]
enum AddCommand {
    /// Add one or more text notes, each as a separate item.
    Text {
        #[arg(required = true)]
        values: Vec<String>,
    },
    /// Add file or folder references.
    Files {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}

#[derive(Clone, Debug, Subcommand)]
enum ConfigCommand {
    /// Print effective theme and view settings.
    Show {
        /// Show global defaults instead of the named shelf.
        #[arg(long)]
        global: bool,
    },
    /// Set a shelf view field, or a global renderer, animation, or allowed-mode field.
    Set {
        /// Edit the writable global config.toml instead of the named shelf.
        #[arg(long)]
        global: bool,
        #[arg(add = ArgValueCandidates::new(config_key_candidates))]
        key: String,
        #[arg(add = ArgValueCandidates::new(config_value_candidates))]
        value: String,
    },
}

impl Args {
    fn is(&self, command: ShelfCommand) -> bool {
        self.command.as_ref().is_some_and(|current| {
            std::mem::discriminant(current) == std::mem::discriminant(&command)
        })
    }
}

fn cli_command() -> clap::Command {
    let mut command = Args::command();
    command.build();
    for subcommand in command.get_subcommands_mut() {
        let (shelf, all) = match subcommand.get_name() {
            "toggle" | "show" | "hide" | "quit" | "config" => (true, true),
            "new" | "add" => (true, false),
            "clear" => (false, true),
            _ => (false, false),
        };
        show_target_help(subcommand, shelf, all);
    }
    command
}

fn show_target_help(command: &mut clap::Command, shelf: bool, all: bool) {
    *command = command.clone().mut_args(|arg| match arg.get_id().as_str() {
        "shelf" if !shelf => arg.hide(true),
        "all" if !all => arg.hide(true),
        _ => arg,
    });
    for subcommand in command.get_subcommands_mut() {
        show_target_help(subcommand, shelf, all);
    }
}

type CopyResult = Result<(Vec<Uuid>, Arc<Offer>), String>;

struct Pantry {
    name: String,
    shelf: Shelf,
    can_undo: bool,
    can_redo: bool,
    view: ShelfView,
    behavior: pantry_ui::BehaviorSettings,
    offers: HashMap<Uuid, Arc<Offer>>,
    staged_drags: Vec<Arc<StagedFiles>>,
    previews: preview_cache::Loader,
    transfers: Option<Transfers>,
    session: session::Client,
    status: String,
    error: bool,
    capabilities: Capabilities,
    input: Rc<host::InputBridge>,
    editor_pastes: HashMap<u64, (egui::Id, u64)>,
    plain_pastes: HashMap<u64, u64>,
    next_editor_paste: u64,
    next_copy: u64,
    copy_requests: VecDeque<(u64, Vec<Uuid>)>,
    copy_job: Option<std::sync::mpsc::Receiver<CopyResult>>,
    item_dialog: Option<item_dialogs::Dialog>,
    quick_look: Option<quick_look::Dialog>,
    pin_job: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    drag_pending: bool,
    next_drag: u64,
    native_drag: Option<u64>,
    pending_drops: HashMap<u64, Option<InsertionAnchor>>,
    started: Instant,
    screenshot: Option<PathBuf>,
    screenshot_requested: bool,
    screenshot_job: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    exit_after: Option<Duration>,
}

fn show_shelf_with_copy(
    view: &mut ShelfView,
    ui: &mut egui::Ui,
    data: ViewData<'_>,
    copy_requested: bool,
) -> Vec<Action> {
    let items = data.items;
    let mut actions = view.show(ui, data);
    // Navigation can share a native input pass with Copy. Resolve the shelf's
    // selection before choosing the clipboard target, as Delete already does.
    if copy_requested && let Some(action) = view.copy_action(items) {
        actions.push(action);
    }
    actions
}

impl Pantry {
    fn new(
        cc: &eframe::CreationContext<'_>,
        name: String,
        screenshot: Option<PathBuf>,
        exit_after: Option<u64>,
        input: Rc<host::InputBridge>,
    ) -> Result<Self, String> {
        let window = cc
            .winit_window()
            .ok_or("The window handle is unavailable.")?;
        Self::new_native(&cc.egui_ctx, window, name, screenshot, exit_after, input)
    }
    fn new_native(
        ctx: &egui::Context,
        window: &Arc<winit::window::Window>,
        name: String,
        screenshot: Option<PathBuf>,
        exit_after: Option<u64>,
        input: Rc<host::InputBridge>,
    ) -> Result<Self, String> {
        input.attach(window, ctx.clone());
        let repaint = input.repaint();
        let result: Result<Transfers, String> = (|| {
            let mut transfers = input.take_prepared()?;
            transfers.attach_window(window.clone(), repaint)?;
            Ok(transfers)
        })();
        let (transfers, status) = match result {
            Ok(transfers) => {
                let status = format!("{} window · Saved shelf", transfers.backend);
                (Some(transfers), status)
            }
            Err(error) => {
                input.notifications.report(Problem::Transfer, &error);
                (None, format!("Native adapter unavailable: {error}"))
            }
        };
        let session = input
            .session
            .borrow()
            .as_ref()
            .expect("save worker initialized")
            .clone();
        let mut view = ShelfView::new(session.theme());
        let behavior = session.behavior();
        view.set_behavior(behavior);
        view.set_view_settings(session.view());
        let mut app = Self {
            name,
            shelf: Shelf::default(),
            can_undo: false,
            can_redo: false,
            view,
            behavior,
            offers: HashMap::new(),
            staged_drags: Vec::new(),
            previews: preview_cache::Loader::start(input.repaint())?,
            transfers,
            session,
            status,
            error: false,
            capabilities: Capabilities::default(),
            input,
            editor_pastes: HashMap::new(),
            plain_pastes: HashMap::new(),
            next_editor_paste: 0,
            next_copy: 0,
            copy_requests: VecDeque::new(),
            copy_job: None,
            item_dialog: None,
            quick_look: None,
            pin_job: None,
            drag_pending: false,
            next_drag: 0,
            native_drag: None,
            pending_drops: HashMap::new(),
            started: Instant::now(),
            screenshot,
            screenshot_requested: false,
            screenshot_job: None,
            exit_after: exit_after.map(Duration::from_secs),
        };
        app.sync_saved(ctx);
        app.view.restore(app.shelf.items());
        Ok(app)
    }
    fn status(&mut self, message: impl Into<String>, error: bool) {
        self.status = message.into();
        self.error = error;
        // Diagnostics contain operational messages only, never payloads or clipboard contents.
        if error {
            self.input
                .notifications
                .report(Problem::Transfer, &self.status);
        } else {
            eprintln!("pantry: {}", self.status);
        }
    }
    fn observed_error(&mut self, message: impl Into<String>) {
        // The native worker has already logged and notified, including while hidden.
        self.status = message.into();
        self.error = true;
    }
    fn import(&mut self, input: Import) {
        self.change(Command::Import(input));
    }
    fn change(&mut self, command: Command) {
        let problem = if command.is_import() {
            Problem::Import
        } else {
            Problem::Save
        };
        if let Err(error) = self.session.submit(command) {
            self.input.notifications.report(problem, &error);
            self.observed_error(error);
        }
    }
    fn sync_saved(&mut self, _ctx: &egui::Context) {
        self.view
            .set_downloading_image(self.session.downloading_image());
        let reply = self.session.take();
        if let Some(snapshot) = reply.snapshot {
            self.can_undo = snapshot.can_undo;
            self.can_redo = snapshot.can_redo;
            if let Some((previous, replacement)) = reply.replaced
                && snapshot.items.iter().any(|item| item.id == replacement)
            {
                self.view.replace_selection(previous, replacement);
            }
            for item in self.shelf.items() {
                if !snapshot.assets.contains_key(&item.id) {
                    self.view.remove(item.id);
                }
            }
            let mut shelf = Shelf::default();
            shelf
                .insert(snapshot.items)
                .expect("committed snapshot fits the shelf");
            self.shelf = shelf;
            if let Some(item) = self
                .shelf
                .items()
                .iter()
                .find(|i| Some(i.id) == snapshot.selected)
            {
                self.view.select(item);
            }
            self.offers.clear();
            for (id, asset) in snapshot.assets {
                self.offers.insert(id, asset.offer);
            }
        }
        for (message, error) in reply.notices {
            // The worker already logged this, even if the window was hidden.
            self.status = message;
            self.error = error;
        }
    }
    fn selected_items(&self, ids: &[Uuid]) -> impl Iterator<Item = &pantry_core::Item> {
        let selected: HashSet<_> = ids.iter().copied().collect();
        self.shelf
            .items()
            .iter()
            .filter(move |item| selected.contains(&item.id))
    }
    fn has_native_drop(&self) -> bool {
        self.transfers
            .as_ref()
            .is_some_and(|t| matches!(t.backend, "Wayland" | "Windows"))
    }

    fn item_modal_open(&self) -> bool {
        self.item_dialog.is_some() || self.quick_look.is_some()
    }

    fn close_quick_look(&mut self) {
        if self.quick_look.take().is_some() {
            self.previews.cancel_quick_look();
        }
    }

    fn action(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::QuickLook(id) => {
                if let Some(item) = self.shelf.items().iter().find(|item| item.id == id) {
                    self.quick_look = Some(quick_look::Dialog::new(item, &self.previews));
                }
            }
            Action::CopyMany(ids) => {
                if self.copy_job.is_some() {
                    self.status("A copy is already being prepared; try again shortly.", true);
                    return;
                }
                let items: Vec<_> = self.selected_items(&ids).cloned().collect();
                let (tx, rx) = std::sync::mpsc::channel();
                let wake = self.input.task_wake();
                let spawned = std::thread::Builder::new()
                    .name("pantry-copy-selection".into())
                    .spawn(move || {
                        let ids = items.iter().map(|item| item.id).collect();
                        let contents = items
                            .into_iter()
                            .map(|item| item.content)
                            .collect::<Vec<_>>();
                        let directory = std::env::temp_dir()
                            .join(format!("ing.ovenl.pantry.copy-{}", Uuid::new_v4()));
                        let result = Offer::from_clipboard_group(&contents, &directory)
                            .map(|offer| (ids, Arc::new(offer)))
                            .map_err(|error| error.to_string());
                        let _ = tx.send(result);
                        wake();
                    });
                match spawned {
                    Ok(_) => self.copy_job = Some(rx),
                    Err(error) => {
                        self.status(format!("Could not prepare the selection: {error}"), true)
                    }
                }
            }
            Action::TransferMany { ids, move_items } => {
                let items = self.selected_items(&ids).cloned().collect::<Vec<_>>();
                if items.is_empty() {
                    return;
                }
                if items.len() > pantry_core::MAX_IMPORT_ITEMS {
                    self.status(
                        format!(
                            "Select at most {} items per shelf transfer.",
                            pantry_core::MAX_IMPORT_ITEMS
                        ),
                        true,
                    );
                    return;
                }
                self.item_dialog = Some(item_dialogs::Dialog::transfer(
                    items,
                    move_items,
                    &self.name,
                    self.input.repaint(),
                ));
            }
            Action::LocateReplacement(id) => {
                self.item_dialog = self
                    .shelf
                    .items()
                    .iter()
                    .find(|item| item.id == id)
                    .and_then(|item| item_dialogs::Dialog::locate(item, self.input.repaint()));
            }
            Action::EditFileExtension(id) => {
                self.item_dialog = self
                    .shelf
                    .items()
                    .iter()
                    .find(|item| item.id == id)
                    .and_then(|item| {
                        item_dialogs::Dialog::file_extension(item, self.input.repaint())
                    });
            }
            Action::UseAsText(id) => self.change(Command::SetFileExtension {
                id,
                extension: None,
            }),
            Action::DownloadImage(id) => {
                if let Some(Content::Link(source)) = self
                    .shelf
                    .items()
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| &item.content)
                {
                    match self
                        .session
                        .download_image(id, source.clone(), self.input.task_wake())
                    {
                        Ok(()) => {
                            self.view.set_downloading_image(Some(id));
                            ctx.request_repaint();
                        }
                        Err(error) => {
                            self.input
                                .notifications
                                .report(Problem::DownloadImage, &error);
                            self.observed_error(error);
                        }
                    }
                }
            }
            Action::UseAsLink(id) => self.change(Command::UseAsLink(id)),
            Action::Hide => self.input.hide.set(true),
            Action::PastePlain => self.paste_plain(),
            Action::Hidden if !self.input.visible.get() => self.input.faded_out.set(true),
            Action::Hidden => {}
            Action::Reorder(id, position) => self.change(Command::Reorder(id, position)),
            Action::ReorderMany(ids, position) => self.change(Command::ReorderMany(ids, position)),
            Action::SetGroupColor(ids, color) => self.change(Command::SetGroupColor(ids, color)),
            Action::RemoveMany(ids) => self.change(Command::RemoveMany(ids)),
            Action::Undo => self.change(Command::Undo),
            Action::Redo => self.change(Command::Redo),
            Action::Paste => {
                let result = self
                    .transfers
                    .as_ref()
                    .ok_or("Native adapter unavailable.".into())
                    .and_then(Transfers::paste);
                if let Err(error) = result {
                    self.status(error, true);
                }
            }
            Action::PinViaRollingPin(id) => {
                if !self.behavior.rolling_pin {
                    return;
                }
                if self.pin_job.is_some() {
                    self.status(
                        "Rolling Pin is already pinning an image; wait and retry.",
                        true,
                    );
                    return;
                }
                if let Some(item) = self.shelf.items().iter().find(|item| item.id == id) {
                    match rolling_pin::start(
                        item.content.clone(),
                        self.input.repaint(),
                        self.input.notifications.clone(),
                    ) {
                        Ok(receiver) => {
                            self.pin_job = Some(receiver);
                            self.status("Pinning image via Rolling Pin…", false);
                        }
                        Err(error) => self.status(error, true),
                    }
                }
            }
            Action::Copy(id) => {
                self.copy_job = None;
                if let Some(offer) = self.offers.get(&id).cloned() {
                    self.publish_copy(vec![id], offer, ctx);
                }
            }
            Action::DragMany(ids) => {
                let contents: Vec<_> = self
                    .selected_items(&ids)
                    .map(|item| item.content.clone())
                    .collect();
                if contents.len() < 2 {
                    return;
                }
                self.next_drag = self.next_drag.wrapping_add(1);
                let request = self.next_drag;
                let directory =
                    std::env::temp_dir().join(format!("ing.ovenl.pantry.drag-{}", Uuid::new_v4()));
                let result = pantry_transfer::Offer::from_group(&contents, &directory)
                    .map(Arc::new)
                    .map_err(|error| error.to_string())
                    .and_then(|offer| {
                        self.transfers
                            .as_ref()
                            .ok_or("Native adapter unavailable.".into())
                            .and_then(|transfer| transfer.drag(offer.clone(), request))?;
                        Ok::<_, String>(offer)
                    });
                match result {
                    Ok(offer) => {
                        if let Some(staged) = offer.staged_files() {
                            self.staged_drags.push(staged);
                        }
                        self.view.drag(ids.first().copied());
                        self.drag_pending = true;
                        self.native_drag = Some(request);
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        self.view.drag(None);
                        self.status(error, true);
                    }
                }
            }
            Action::Drag(id) => {
                if let Some(offer) = self.offers.get(&id) {
                    self.next_drag = self.next_drag.wrapping_add(1);
                    let request = self.next_drag;
                    let result = self
                        .transfers
                        .as_ref()
                        .ok_or("Native adapter unavailable.".into())
                        .and_then(|t| t.drag(offer.clone(), request));
                    match result {
                        Ok(()) => {
                            self.view.drag(Some(id));
                            self.drag_pending = true;
                            self.native_drag = Some(request);
                            ctx.request_repaint();
                        }
                        Err(error) => {
                            self.view.drag(None);
                            self.status(error, true);
                        }
                    }
                }
            }
            Action::Remove(id) => self.change(Command::Remove(id)),
            Action::DeletePantry => {
                // Reuse CLI deletion: stop this shelf, wait for its worker to
                // release storage, then remove only its private saved data.
                let result = std::env::current_exe()
                    .and_then(|exe| confirmed_deletion_command(&exe, &self.name).spawn());
                match result {
                    Ok(mut child) => {
                        let notifications = self.input.notifications.clone();
                        std::thread::spawn(move || match child.wait() {
                            Ok(status) if status.success() => {}
                            result => notifications.report(
                                Problem::Save,
                                format!("Shelf deletion failed: {result:?}"),
                            ),
                        });
                    }
                    Err(error) => {
                        let message = format!("Could not delete this shelf: {error}");
                        self.input.notifications.report(Problem::Save, &message);
                        self.observed_error(message);
                    }
                }
            }
            Action::NewPantry => {
                match std::env::current_exe().and_then(|exe| shelf_command(&exe).arg("new").spawn())
                {
                    Ok(mut child) => {
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                    }
                    Err(error) => {
                        let message = format!("Could not open another pantry: {error}");
                        self.input.notifications.report(Problem::Startup, &message);
                        self.observed_error(message);
                    }
                }
            }
        }
    }

    fn publish_copy(&mut self, ids: Vec<Uuid>, offer: Arc<Offer>, ctx: &egui::Context) {
        if self.capabilities.clipboard {
            self.next_copy = self.next_copy.wrapping_add(1);
            let request = self.next_copy;
            match self.transfers.as_ref().unwrap().copy(offer, request) {
                Ok(()) => {
                    if self.copy_requests.len() == 32 {
                        self.copy_requests.pop_front();
                    }
                    self.copy_requests.push_back((request, ids));
                }
                Err(error) => self.status(error, true),
            }
        } else if let Some(bytes) = offer.bytes_for(MIME_TEXT) {
            ctx.copy_text(String::from_utf8_lossy(&bytes).into_owned());
        } else {
            self.status(
                "File and image clipboard support is unavailable on this backend.",
                true,
            );
        }
    }

    fn poll_copy(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.copy_job.as_ref().and_then(|job| match job.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("Selection copy stopped before completion.".into()))
            }
        }) {
            self.copy_job = None;
            match result {
                Ok((ids, offer)) => self.publish_copy(ids, offer, ctx),
                Err(error) => self.status(error, true),
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.poll_copy(ctx);
        if let Some(result) = self
            .item_dialog
            .as_mut()
            .and_then(item_dialogs::Dialog::poll)
        {
            match result {
                Ok(()) => self.item_dialog = None,
                Err(error) => self.observed_error(error),
            }
        }
        let events: Vec<_> = self
            .transfers
            .as_ref()
            .map(|t| t.poll().collect())
            .unwrap_or_default();
        let drop_point = |[x, y]: [f64; 2]| {
            let zoom = ctx.zoom_factor();
            egui::pos2(x as f32 / zoom, y as f32 / zoom)
        };
        for event in events {
            match event {
                NativeEvent::Ready(capabilities) => {
                    self.capabilities = capabilities;
                    self.input.native_clipboard.set(capabilities.clipboard);
                    self.input.native_text_paste.set(capabilities.clipboard);
                    let backend = self.transfers.as_ref().map_or("Native", |t| t.backend);
                    self.status(
                        format!("{backend} native transfers ready · Saved shelf"),
                        false,
                    );
                }
                NativeEvent::Hover(position) => self.view.set_drop_hover(
                    position
                        .filter(|_| self.input.visible.get())
                        .map(drop_point),
                ),
                NativeEvent::DropStarted { id, position } => {
                    if !self.view.delete_confirmation_open() && !self.item_modal_open() {
                        let anchor = self.view.drop_anchor(drop_point(position));
                        self.pending_drops.insert(id, anchor);
                    }
                }
                NativeEvent::DropFinished { id, result } => {
                    let target = self.pending_drops.remove(&id);
                    match result {
                        Ok(incoming) if let Some(target) = target => {
                            let input = Import::Native(incoming);
                            self.change(match target {
                                Some(anchor) => Command::ImportAt(input, anchor),
                                None => Command::Import(input),
                            });
                        }
                        Err(error) => self.observed_error(error),
                        _ => {}
                    }
                }
                NativeEvent::Received(incoming) => {
                    if !self.view.delete_confirmation_open() && !self.item_modal_open() {
                        self.import(Import::Native(incoming));
                    }
                }
                NativeEvent::TextReceived { request, result } => {
                    if let Some(generation) = self.plain_pastes.remove(&request) {
                        match result {
                            Ok(text)
                                if !self.view.delete_confirmation_open()
                                    && !self.item_modal_open()
                                    && generation == self.input.paste_generation.get()
                                    && ctx.input(|i| i.focused)
                                    && !ctx.text_edit_focused() =>
                            {
                                self.import(Import::PlainText(text));
                            }
                            Ok(_) => {
                                self.status("Text paste cancelled because focus changed.", false)
                            }
                            Err(error) => self.status(error, true),
                        }
                    } else if let Some((editor, generation)) = self.editor_pastes.remove(&request) {
                        match result {
                            Ok(text)
                                if !self.view.delete_confirmation_open()
                                    && generation == self.input.paste_generation.get()
                                    && ctx.input(|i| i.focused)
                                    && ctx.text_edit_focused()
                                    && ctx.memory(|m| m.focused()) == Some(editor) =>
                            {
                                if !text.is_empty() {
                                    ctx.input_mut(|i| i.events.push(egui::Event::Paste(text)));
                                }
                            }
                            Ok(_) => {
                                self.status("Text paste cancelled because focus changed.", false)
                            }
                            Err(error) => self.status(error, true),
                        }
                    }
                }
                NativeEvent::Copied { request } => {
                    if let Some(index) = self.copy_requests.iter().position(|(r, _)| *r == request)
                    {
                        let (_, ids) = self.copy_requests.remove(index).unwrap();
                        for id in ids {
                            self.view.copied(id, ctx.input(|i| i.time));
                        }
                        ctx.request_repaint();
                    }
                }
                NativeEvent::Status(status) => {
                    self.status(status, false);
                }
                NativeEvent::OwnDrag { .. } => {}
                NativeEvent::DragStarted(request) => {
                    if self.native_drag == Some(request) {
                        ctx.stop_dragging();
                        ctx.input_mut(|input| input.pointer = Default::default());
                        self.drag_pending = false;
                        self.status("Native drag started (copy only).", false);
                    }
                }
                NativeEvent::DragReleased(request) => {
                    if self.native_drag == Some(request) {
                        self.view.native_finished();
                        self.drag_pending = false;
                        self.native_drag = None;
                    }
                }
                NativeEvent::DragEnded { request, cancelled } => {
                    if self.native_drag == Some(request) {
                        self.view.native_finished();
                        self.drag_pending = false;
                        self.native_drag = None;
                    }
                    self.status(
                        if cancelled {
                            "Drag cancelled. The item remains in Pantry."
                        } else {
                            "Native copy transfer finished."
                        },
                        false,
                    );
                }
                NativeEvent::Error(error) => {
                    if self.drag_pending {
                        self.view.drag(None);
                        self.drag_pending = false;
                    }
                    self.observed_error(error);
                }
                NativeEvent::Overflow => {
                    self.view.drag(None);
                    self.drag_pending = false;
                    self.view.set_drop_hover(None);
                    self.pending_drops.clear();
                    self.copy_requests.clear();
                    self.editor_pastes.clear();
                    self.plain_pastes.clear();
                    self.observed_error(pantry_platform::OVERFLOW_ERROR);
                }
                NativeEvent::Unavailable(error) => {
                    self.view.drag(None);
                    self.drag_pending = false;
                    self.view.set_drop_hover(None);
                    self.pending_drops.clear();
                    self.copy_requests.clear();
                    self.capabilities = Capabilities::default();
                    self.input.native_clipboard.set(false);
                    self.input.native_text_paste.set(false);
                    self.editor_pastes.clear();
                    self.plain_pastes.clear();
                    self.observed_error(error);
                }
            }
        }
        self.sync_saved(ctx);
        if let Some(receiver) = &self.pin_job {
            match receiver.try_recv() {
                Ok(result) => {
                    self.pin_job = None;
                    match result {
                        Ok(()) => self.status("Image pinned via Rolling Pin.", false),
                        Err(error) => self.observed_error(error),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pin_job = None;
                    self.status(
                        "Rolling Pin pinning stopped before reporting a result.",
                        true,
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.screenshot.is_some()
            && !self.screenshot_requested
            && self.started.elapsed() > Duration::from_secs(2)
            && !self.session.busy()
        {
            let path = self.screenshot.take().unwrap();
            let (sender, receiver) = std::sync::mpsc::channel();
            let repaint = ctx.clone();
            ctx.request_screenshot(move |image| {
                let result = image::save_buffer(
                    &path,
                    image.as_raw(),
                    image.width() as u32,
                    image.height() as u32,
                    image::ColorType::Rgba8,
                )
                .map_err(|error| error.to_string());
                let _ = sender.send(result);
                repaint.request_repaint();
            });
            self.screenshot_job = Some(receiver);
            self.screenshot_requested = true;
        }
        if let Some(result) = self
            .screenshot_job
            .as_ref()
            .and_then(|job| job.try_recv().ok())
        {
            self.screenshot_job = None;
            match result {
                Ok(()) => self.status("Viewport screenshot saved.", false),
                Err(error) => self.status(format!("Screenshot failed: {error}"), true),
            }
        }
        if self
            .exit_after
            .is_some_and(|after| self.started.elapsed() >= after)
        {
            self.input.quit.set(true);
        }
        if self.exit_after.is_some() || (self.screenshot.is_some() && !self.screenshot_requested) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

impl Pantry {
    fn logic_native(&mut self, ctx: &egui::Context) {
        let theme = self.session.theme();
        if theme != self.view.theme() {
            self.view.set_theme(theme);
            ctx.request_repaint();
        }
        let behavior = self.session.behavior();
        if behavior != self.behavior {
            self.behavior = behavior;
            self.view.set_behavior(behavior);
        }
        let mut settings = self.session.view();
        settings.mode = self.behavior.constrain_mode(settings.mode);
        if settings != self.view.view_settings() {
            self.view.set_view_settings(settings);
        }
        self.update(ctx);
    }

    fn paste_plain(&mut self) {
        if self.editor_pastes.len() + self.plain_pastes.len() >= 4 {
            self.status("Four text pastes are already running; try again.", true);
            return;
        }
        self.next_editor_paste = self.next_editor_paste.wrapping_add(1);
        let request = self.next_editor_paste;
        match self
            .transfers
            .as_ref()
            .ok_or("The native receiver is unavailable.".into())
            .and_then(|t| t.paste_text(request))
        {
            Ok(()) => {
                self.plain_pastes
                    .insert(request, self.input.paste_generation.get());
            }
            Err(error) => self.status(error, true),
        }
    }

    fn ui_native(&mut self, ui: &mut egui::Ui) {
        self.view
            .set_history_availability(self.can_undo, self.can_redo);
        let ctx = ui.ctx().clone();
        let modal_open = self.view.delete_confirmation_open() || self.item_modal_open();
        let find_editor = if !modal_open && self.input.visible.get() {
            self.view.prepare_find(&ctx)
        } else {
            None
        };
        let mut copy_requested = false;
        for shortcut in self.input.drain() {
            if modal_open && !matches!(shortcut, host::Shortcut::PasteText(_, _)) {
                continue;
            }
            // Ctrl+F and Paste can reach this frame before the native host sees
            // the editor's focus. Redirect an already queued shelf paste.
            let shortcut = match (find_editor, shortcut) {
                (Some(editor), host::Shortcut::Paste | host::Shortcut::PastePlain) => {
                    host::Shortcut::PasteText(editor, self.input.paste_generation.get())
                }
                (Some(_), host::Shortcut::Copy) => continue,
                (_, shortcut) => shortcut,
            };
            match shortcut {
                host::Shortcut::Paste => self.action(Action::Paste, &ctx),
                host::Shortcut::PastePlain => self.paste_plain(),
                host::Shortcut::PasteText(editor, generation) => {
                    if self.editor_pastes.len() + self.plain_pastes.len() >= 4 {
                        self.status("Four text pastes are already running; try again.", true);
                        continue;
                    }
                    self.next_editor_paste = self.next_editor_paste.wrapping_add(1);
                    let request = self.next_editor_paste;
                    match self
                        .transfers
                        .as_ref()
                        .ok_or("The native receiver is unavailable.".into())
                        .and_then(|t| t.paste_text(request))
                    {
                        Ok(()) => {
                            self.editor_pastes.insert(request, (editor, generation));
                        }
                        Err(error) => self.status(error, true),
                    }
                }
                host::Shortcut::Copy => {
                    copy_requested = true;
                }
            }
        }
        if !modal_open
            && find_editor.is_none()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::N))
        {
            self.action(Action::NewPantry, &ctx);
        }
        let escape_pressed = ctx.input(|i| {
            i.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
        });
        if !modal_open && escape_pressed {
            if egui::Popup::is_any_open(&ctx) {
                egui::Popup::close_all(&ctx);
                ctx.input_mut(|i| {
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                });
            } else {
                self.input.hide.set(true);
            }
        }
        let wants_text = find_editor.is_some() || ctx.text_edit_focused();
        if !modal_open && !wants_text {
            let redo = egui::Modifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            };
            if ctx.input_mut(|i| i.consume_key(redo, egui::Key::Z)) {
                self.action(Action::Redo, &ctx);
            } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Z)) {
                self.action(Action::Undo, &ctx);
            }
        }
        let events = ctx.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Paste(text) if !modal_open && !wants_text => {
                    if self.capabilities.clipboard {
                        self.action(Action::Paste, &ctx);
                    } else {
                        self.import(Import::Text(text));
                    }
                    ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
                }
                egui::Event::Copy if !modal_open && !wants_text => {
                    copy_requested = true;
                }
                _ => {}
            }
        }
        // X11 senders that ignore XdndProxy use winit's file-only fallback.
        // The proxy handles typed offers and provides precise drop coordinates.
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if !modal_open && !self.has_native_drop() {
            let paths: Vec<_> = dropped
                .into_iter()
                .map(|file| file.path().to_path_buf())
                .collect();
            if !paths.is_empty() {
                let import = Import::Paths(paths);
                if let Some(anchor) = ctx
                    .input(|i| i.pointer.latest_pos())
                    .and_then(|point| self.view.drop_anchor(point))
                {
                    self.change(Command::ImportAt(import, anchor));
                } else {
                    self.import(import);
                }
            }
        }
        let old_view = self.view.view_settings();
        let visible = self.input.visible.get() && self.input.topmost.borrow().ready();
        if visible {
            // A parked window can paint again without another attach. Its
            // previous hidden frame no longer permits parking the next hide.
            self.input.faded_out.set(false);
        } else {
            self.close_quick_look();
        }
        let actions = ui
            .add_enabled_ui(!self.item_modal_open(), |ui| {
                show_shelf_with_copy(
                    &mut self.view,
                    ui,
                    ViewData {
                        items: self.shelf.items(),
                        name: &self.name,
                        drag_ready: self.capabilities.drag,
                        visible,
                    },
                    copy_requested,
                )
            })
            .inner;
        let new_view = self.view.view_settings();
        if old_view != new_view {
            self.session.remember_view_change(old_view, new_view);
        }
        for action in actions {
            self.action(action, &ctx);
        }
        let (ids, visible, edge, audio_width) = self.view.preview_demand();
        let ids = ids.to_vec();
        self.previews.request_with_mode(
            &ids,
            visible,
            self.shelf.items(),
            edge,
            preview_cache::Mode {
                compact: self.view.view_settings().mode == pantry_ui::ViewMode::Rows,
                audio_width,
            },
        );
        for id in ids {
            if let Some(preview) = self.previews.get(id, edge)
                && self.view.needs_preview(id, edge, preview.revision)
            {
                self.view.set_reference_unavailable(id, preview.unavailable);
                self.view.set_preview_with_info(
                    &ctx,
                    id,
                    edge,
                    preview.revision,
                    preview.image,
                    preview.audio_cover,
                );
            }
        }
        if let Some(dialog) = &mut self.item_dialog {
            let (close, command) = dialog.show(&ctx, self.view.theme());
            if let Some(command) = command {
                let result = match command {
                    item_dialogs::DialogCommand::Relink { id, path } => self
                        .session
                        .submit_confirmed(Command::Relink { id, path }, self.input.repaint()),
                    item_dialogs::DialogCommand::SetFileExtension { id, extension } => {
                        self.session.submit_confirmed(
                            Command::SetFileExtension { id, extension },
                            self.input.repaint(),
                        )
                    }
                    item_dialogs::DialogCommand::Transfer {
                        destination,
                        items,
                        moving,
                    } => {
                        let (completion, receiver) = std::sync::mpsc::channel();
                        self.input
                            .transfer_to_shelf(shelf_transfer::Request {
                                destination,
                                items,
                                move_items: moving,
                                completion,
                            })
                            .map(|()| receiver)
                    }
                };
                match result {
                    Ok(receiver) => dialog.pending(receiver),
                    Err(error) => dialog.fail(error),
                }
            }
            if close {
                self.item_dialog = None;
            }
        }
        if self
            .quick_look
            .as_mut()
            .is_some_and(|dialog| dialog.show(&ctx, self.view.theme()))
        {
            self.close_quick_look();
        }
        if let Err(error) = host::publish_text_clipboard(&ctx, self.transfers.as_ref()) {
            self.status(error, true);
        }
    }
    fn on_exit_native(&mut self) {
        self.close_quick_look();
        self.previews.hide();
        self.view.release_renderer();
        *self.input.topmost.borrow_mut() = topmost::Topmost::default();
        if let Some(transfers) = &mut self.transfers
            && let Err(error) = transfers.detach_window()
        {
            self.status(error, true);
        }
        self.input.native_clipboard.set(false);
        self.input.native_text_paste.set(false);
        self.editor_pastes.clear();
        self.plain_pastes.clear();
        self.view.set_drop_hover(None);
    }
}

impl eframe::App for Pantry {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.logic_native(ctx);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.ui_native(ui);
    }
    #[cfg(not(windows))]
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.on_exit_native();
    }
}

fn existing_shelves() -> Result<Vec<String>, String> {
    let mut names = resident::list()?;
    names.extend(storage::saved_names(&storage::data_home()?)?);
    names.sort();
    names.dedup();
    Ok(names)
}

fn shelf_candidates() -> Vec<CompletionCandidate> {
    existing_shelves()
        .unwrap_or_default()
        .into_iter()
        .map(CompletionCandidate::new)
        .collect()
}

fn config_key_candidates() -> Vec<CompletionCandidate> {
    config::GLOBAL_KEYS
        .into_iter()
        .map(CompletionCandidate::new)
        .collect()
}

fn config_value_candidates() -> Vec<CompletionCandidate> {
    pantry_ui::Theme::ALL
        .iter()
        .map(|theme| CompletionCandidate::new(theme.id()))
        .chain(
            ["squares", "rows", "flat", "type", "color"]
                .into_iter()
                .map(CompletionCandidate::new),
        )
        .chain(
            ["true", "false", "cpu", "gpu"]
                .into_iter()
                .map(CompletionCandidate::new),
        )
        .collect()
}

fn shelf_command(exe: &std::path::Path) -> std::process::Command {
    let command = std::process::Command::new(exe);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut hidden = command;
        hidden.creation_flags(0x08000000);
        hidden
    };
    command
}

fn confirmed_deletion_command(exe: &std::path::Path, name: &str) -> std::process::Command {
    let mut command = shelf_command(exe);
    command.args(["clear", "--accept-clear", "--", name]);
    command
}

fn matches_shelf_pattern(pattern: &str, name: &str) -> bool {
    let letters: Vec<char> = name.chars().collect();
    let mut matched = vec![false; letters.len() + 1];
    matched[0] = true;
    for symbol in pattern.chars() {
        if symbol == '*' {
            for index in 1..matched.len() {
                matched[index] |= matched[index - 1];
            }
        } else {
            for (index, &letter) in letters.iter().enumerate().rev() {
                matched[index + 1] = matched[index] && (symbol == '?' || symbol == letter);
            }
            matched[0] = false;
        }
    }
    matched[letters.len()]
}

fn run_clear(args: &Args) -> Result<(), String> {
    let (raw_patterns, accept_clear) = match &args.command {
        Some(ShelfCommand::Clear {
            patterns,
            accept_clear,
        }) => (patterns, *accept_clear),
        _ => unreachable!(),
    };
    if !args.all && raw_patterns.is_empty() {
        return Err("clear requires --all or at least one shelf-name pattern.".into());
    }
    let patterns = raw_patterns
        .iter()
        .map(|pattern| {
            if pattern.is_empty()
                || pattern.len() > 256
                || !pattern.bytes().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b' ' | b'*' | b'?')
                })
            {
                return Err(format!("Invalid shelf-name pattern: {pattern}"));
            }
            Ok(pattern)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let names: Vec<_> = existing_shelves()?
        .into_iter()
        .filter(|name| {
            args.all
                || patterns
                    .iter()
                    .any(|pattern| matches_shelf_pattern(pattern, name))
        })
        .collect();
    if names.is_empty() {
        if !accept_clear {
            println!("No shelves matched; nothing was deleted.");
        }
        return Ok(());
    }
    if !accept_clear {
        println!(
            "Delete these {} shelves and all their saved data?",
            names.len()
        );
        for name in &names {
            println!("  {name}");
        }
        print!("Type (y)es to confirm: ");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|e| e.to_string())?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled; no shelves were deleted.");
            return Ok(());
        }
    }
    let data_home = storage::data_home()?;
    let mut errors = Vec::new();
    let mut deleted = Vec::new();
    for name in names {
        let request = resident::Request {
            completion: None,
            operation: resident::Operation::Quit,
            shelf: None,
            theme: None,
            view: None,
            paths: Vec::new(),
            text: Vec::new(),
            browser_import: None,
            image_png: None,
        };
        match resident::connect(&name, request, false) {
            Ok(Some(owner)) => drop(owner),
            Ok(None) => {}
            Err(error) => {
                errors.push(format!("{name}: could not stop resident: {error}"));
                continue;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while resident::list()?.contains(&name) {
            if Instant::now() >= deadline {
                errors.push(format!("{name}: shelf did not stop before deletion"));
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if resident::list()?.contains(&name) {
            continue;
        }
        match storage::delete_shelf(&data_home, &name) {
            Ok(()) => deleted.push(name),
            Err(error) => errors.push(format!("{name}: {error}")),
        }
    }
    for name in deleted {
        println!("Deleted {name}");
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn run_all(args: &Args) -> Result<(), String> {
    if !(args.is(ShelfCommand::Show { paths: Vec::new() })
        || args.is(ShelfCommand::Hide)
        || args.is(ShelfCommand::Toggle { paths: Vec::new() })
        || args.is(ShelfCommand::Quit))
    {
        return Err("--all requires show, hide, toggle, quit, clear, or config.".into());
    }
    let names = existing_shelves()?;
    let mut errors = Vec::new();
    for name in names {
        let operation = if args.is(ShelfCommand::Quit) {
            resident::Operation::Quit
        } else if args.is(ShelfCommand::Hide) {
            resident::Operation::Hide
        } else if args.is(ShelfCommand::Toggle { paths: Vec::new() }) {
            resident::Operation::Toggle
        } else {
            resident::Operation::Show
        };
        let request = resident::Request {
            completion: None,
            operation,
            shelf: None,
            theme: None,
            view: None,
            paths: Vec::new(),
            text: Vec::new(),
            browser_import: None,
            image_png: None,
        };
        if let Err(error) = send_named(&name, request) {
            errors.push(format!("{name}: {error}"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn print_config(
    theme: pantry_ui::Theme,
    view: pantry_ui::ViewSettings,
    defaults: config::GlobalConfig,
) {
    println!("theme = \"{}\"", theme.id());
    println!("renderer = \"{}\"", defaults.renderer.as_str());
    println!("\n[animation]");
    println!("shelf = {}", defaults.behavior.animate_shelf);
    println!("items = {}", defaults.behavior.animate_items);
    println!("\n[view]");
    println!(
        "mode = \"{}\"",
        if view.mode == pantry_ui::ViewMode::Rows {
            "rows"
        } else {
            "squares"
        }
    );
    println!("square_size = {}", view.square_size);
    println!("grouping = \"{}\"", view.grouping.as_str());
    println!("row_width = {}", view.row_width);
    println!("hide_shelf_name = {}", view.hide_shelf_name);
    println!("show_close_button = {}", view.show_close_button);
    println!(
        "close_button_position = \"{}\"",
        view.close_button_position.as_str()
    );
    println!("allow_rows = {}", defaults.behavior.allow_rows);
    println!("allow_squares = {}", defaults.behavior.allow_squares);
    println!("\n[imports]");
    println!("avoid_duplicates = {}", defaults.avoid_duplicates);
    println!("\n[integrations]");
    println!("rolling_pin = {}", defaults.behavior.rolling_pin);
}

fn set_shelf_setting(
    name: &str,
    key: &str,
    setting: config::Setting,
    defaults: config::GlobalConfig,
    running: bool,
) -> Result<(), String> {
    resident::validate_name(name)?;
    if let config::Setting::Mode(mode) = setting
        && defaults.behavior.constrain_mode(mode) != mode
    {
        return Err(format!("{key} is disabled in global configuration."));
    }
    if running {
        let directory = storage::data_home()?.join(crate::APP_DIRECTORY).join(name);
        settings_data::update(&directory, |saved| saved.set(key, Some(&setting.text())))?;
    } else {
        let (store, _) = storage::Store::open(&storage::data_home()?, name)?;
        match setting {
            config::Setting::Theme(theme) => store.save_theme(theme)?,
            _ => {
                let directory = storage::data_home()?.join(crate::APP_DIRECTORY).join(name);
                settings_data::update(&directory, |saved| saved.set(key, Some(&setting.text())))?;
            }
        }
    }
    println!("Shelf '{name}' {key} saved.");
    if let Err(error) = notify_settings_changed(Some(name.to_owned())) {
        println!("Saved settings apply when the shelf next starts: {error}");
    }
    Ok(())
}

fn control_request(operation: resident::Operation, shelf: Option<String>) -> resident::Request {
    resident::Request {
        completion: None,
        operation,
        shelf,
        theme: None,
        view: None,
        paths: Vec::new(),
        text: Vec::new(),
        browser_import: None,
        image_png: None,
    }
}

fn notify_settings_changed(shelf: Option<String>) -> Result<(), String> {
    if resident::daemon_running()? {
        resident::send_daemon(&control_request(resident::Operation::Reload, shelf))?;
    } else {
        let running: Vec<_> = resident::list()?
            .into_iter()
            .filter(|name| shelf.as_ref().is_none_or(|target| target == name))
            .collect();
        if !running.is_empty() {
            return Err(format!(
                "Resident(s) {} are outside the shared daemon and cannot reload these settings live.",
                running.join(", ")
            ));
        }
    }
    Ok(())
}

fn run_config(args: &Args, command: &ConfigCommand) -> Result<(), String> {
    if !args.paths.is_empty()
        || !args.text.is_empty()
        || args.replace
        || args.screenshot.is_some()
        || args.exit_after.is_some()
    {
        return Err("config cannot be combined with imports or resident startup options.".into());
    }
    let global = match command {
        ConfigCommand::Show { global } | ConfigCommand::Set { global, .. } => *global,
    };
    if global && args.all {
        return Err("Use either --global or --all with config, not both.".into());
    }
    let defaults = config::load()?;
    match command {
        ConfigCommand::Show { .. } => {
            if global {
                print_config(defaults.theme, defaults.view, defaults);
            } else {
                let home = storage::data_home()?;
                let names = if args.all {
                    existing_shelves()?
                } else {
                    vec![args.shelf.clone()]
                };
                for (index, name) in names.iter().enumerate() {
                    if args.all {
                        if index > 0 {
                            println!();
                        }
                        println!("# {name}");
                    }
                    let mut defaults = config::for_pantry(name, defaults)?;
                    let saved = storage::shelf_overrides(&home, name)?;
                    defaults.avoid_duplicates =
                        saved.avoid_duplicates.unwrap_or(defaults.avoid_duplicates);
                    let (theme, view) = saved.resolve(defaults);
                    print_config(theme, view, defaults);
                }
            }
        }
        ConfigCommand::Set { key, value, .. } => {
            let setting = config::Setting::parse(key, value)?;
            if !global && setting.global_only() {
                return Err(format!(
                    "{key} is a global setting; use config set --global."
                ));
            }
            if global {
                config::set_global(setting)?;
                println!("Global {key} saved in config.toml.");
                if key == "renderer" {
                    println!("Applies after Pantry restarts.");
                }
                if let Err(error) = notify_settings_changed(None) {
                    println!("Saved settings apply when the shelf next starts: {error}");
                }
            } else {
                let names = if args.all {
                    existing_shelves()?
                } else {
                    vec![args.shelf.clone()]
                };
                let running = resident::list()?;
                for name in names {
                    set_shelf_setting(
                        &name,
                        key,
                        setting,
                        config::for_pantry(&name, defaults)?,
                        running.contains(&name),
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run_main() {
        eprintln!("pantry: {}", printable_error(&error));
        std::process::exit(1);
    }
}

fn printable_error(error: &eframe::Error) -> String {
    match error {
        eframe::Error::AppCreation(cause) => cause.to_string(),
        _ => error.to_string(),
    }
}

fn run_main() -> eframe::Result {
    CompleteEnv::with_factory(cli_command).complete();
    let matches = cli_command().get_matches();
    let shelf_explicit = matches.value_source("shelf") == Some(ValueSource::CommandLine);
    let mut args = Args::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    if args.is(ShelfCommand::BrowserRequest) {
        return browser_request::run().map_err(|error| eframe::Error::AppCreation(error.into()));
    }
    if args.is(ShelfCommand::Settings) {
        if shelf_explicit
            || args.all
            || args.daemon
            || args.stop_daemon
            || args.replace
            || !args.managed_shelf.is_empty()
            || args.resident_child
            || args.screenshot.is_some()
            || args.exit_after.is_some()
        {
            return Err(eframe::Error::AppCreation("settings cannot be combined with shelf targets, imports, or resident startup options.".into()));
        }
        if !resident::daemon_running().map_err(|error| eframe::Error::AppCreation(error.into()))? {
            launch_daemon(false).map_err(|error| eframe::Error::AppCreation(error.into()))?;
        }
        return resident::send_daemon(&control_request(resident::Operation::Settings, None))
            .map_err(|error| eframe::Error::AppCreation(error.into()));
    }
    if args.stop_daemon {
        if !resident::daemon_running().map_err(|error| eframe::Error::AppCreation(error.into()))? {
            return Ok(());
        }
        resident::send_daemon(&resident::Request {
            completion: None,
            operation: resident::Operation::Quit,
            shelf: None,
            theme: None,
            view: None,
            paths: Vec::new(),
            text: Vec::new(),
            browser_import: None,
            image_png: None,
        })
        .map_err(|error| eframe::Error::AppCreation(error.into()))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while resident::daemon_running()
            .map_err(|error| eframe::Error::AppCreation(error.into()))?
        {
            if Instant::now() >= deadline {
                return Err(eframe::Error::AppCreation(
                    "Pantry daemon did not stop within ten seconds.".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        return Ok(());
    }
    if args.daemon {
        return host::run_many(args.managed_shelf, args.replace, args.resident_child);
    }
    if args.command.is_none() {
        cli_command()
            .print_help()
            .map_err(|error| eframe::Error::AppCreation(error.into()))?;
        println!();
        return Ok(());
    }
    if let Some(
        ShelfCommand::Toggle { paths }
        | ShelfCommand::Show { paths }
        | ShelfCommand::New { paths, .. },
    ) = &mut args.command
    {
        args.paths.extend(std::mem::take(paths));
    }
    if let Some(ShelfCommand::Add { command, .. }) = &mut args.command {
        match command {
            Some(AddCommand::Text { values, .. }) => args.text.extend(std::mem::take(values)),
            Some(AddCommand::Files { paths, .. }) => args.paths.extend(std::mem::take(paths)),
            None => match read_piped_input()
                .map_err(|error| eframe::Error::AppCreation(error.into()))?
            {
                PipedInput::Text(text) => args.text.push(text),
                PipedInput::Png(bytes) => args.piped_png = Some(bytes),
            },
        }
    }
    if args.is(ShelfCommand::ListThemes) {
        if args.all || shelf_explicit {
            return Err(eframe::Error::AppCreation(
                "list-themes does not take --shelf or --all.".into(),
            ));
        }
        let width = pantry_ui::Theme::ALL
            .iter()
            .map(|theme| theme.id().len())
            .max()
            .unwrap_or_default()
            + 2;
        for theme in pantry_ui::Theme::ALL {
            println!("{:<width$}{}", theme.id(), theme.name());
        }
        return Ok(());
    }
    if args.is(ShelfCommand::ListShelves) {
        if args.all || shelf_explicit {
            return Err(eframe::Error::AppCreation(
                "list-shelves does not take --shelf or --all.".into(),
            ));
        }
        for name in existing_shelves().map_err(|error| eframe::Error::AppCreation(error.into()))? {
            println!("{name}");
        }
        return Ok(());
    }
    if args.all
        && (!args.paths.is_empty()
            || !args.text.is_empty()
            || args.piped_png.is_some()
            || args.replace
            || args.screenshot.is_some()
            || args.exit_after.is_some()
            || args.is(ShelfCommand::New {
                background: false,
                paths: Vec::new(),
            })
            || args.is(ShelfCommand::Add {
                background: false,
                command: None,
            }))
    {
        return Err(eframe::Error::AppCreation(
            "--all cannot be combined with imports, replacement, new, or add.".into(),
        ));
    }
    if args.is(ShelfCommand::Clear {
        accept_clear: false,
        patterns: Vec::new(),
    }) && (!args.paths.is_empty() || !args.text.is_empty() || args.replace)
    {
        return Err(eframe::Error::AppCreation(
            "clear cannot be combined with imports or replacement.".into(),
        ));
    }
    if args.is(ShelfCommand::Clear {
        accept_clear: false,
        patterns: Vec::new(),
    }) && shelf_explicit
    {
        return Err(eframe::Error::AppCreation(
            "clear uses --all or shelf-name patterns, not --shelf.".into(),
        ));
    }
    if args.is(ShelfCommand::New {
        background: false,
        paths: Vec::new(),
    }) && !shelf_explicit
    {
        args.shelf = format!("shelf-{}", &Uuid::new_v4().simple().to_string()[..8]);
    }
    if args.replace
        && !matches!(
            args.command.as_ref(),
            Some(ShelfCommand::New {
                background: true,
                ..
            })
        )
    {
        return Err(eframe::Error::AppCreation(
            "--replace requires new --background.".into(),
        ));
    }
    if args.is(ShelfCommand::Clear {
        accept_clear: false,
        patterns: Vec::new(),
    }) {
        return run_clear(&args).map_err(|error| eframe::Error::AppCreation(error.into()));
    }
    if let Some(ShelfCommand::Config { command }) = &args.command {
        return run_config(&args, command)
            .map_err(|error| eframe::Error::AppCreation(error.into()));
    }
    if args.all {
        return run_all(&args).map_err(|error| eframe::Error::AppCreation(error.into()));
    }
    if args.exit_after.is_none() && args.screenshot.is_none() {
        return send_to_shelf(args).map_err(|error| eframe::Error::AppCreation(error.into()));
    }
    let notifications = notifications::Notifications::start(&args.shelf);
    let result = run(args, notifications.notifier.clone());
    if let Err(error) = &result {
        notifications
            .notifier
            .report(Problem::Startup, error.to_string());
    }
    notifications.flush();
    result
}

fn send_to_shelf(mut args: Args) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    for path in &mut args.paths {
        if path.is_relative() {
            *path = cwd.join(&*path);
        }
    }
    let request = request_for(&args);
    if args.replace
        && resident::list()?.contains(&args.shelf)
        && let Some(owner) = resident::connect(&args.shelf, request.clone(), true)?
    {
        drop(owner);
    }
    send_named(&args.shelf, request)?;
    if args.is(ShelfCommand::New {
        background: false,
        paths: Vec::new(),
    }) {
        println!("Opened shelf '{}'.", args.shelf);
    }
    Ok(())
}

fn send_named(name: &str, mut request: resident::Request) -> Result<(), String> {
    resident::validate_name(name)?;
    if resident::list()?.iter().any(|running| running == name) {
        match resident::connect(name, request.clone(), false)? {
            None => return Ok(()),
            Some(owner) => drop(owner),
        }
    }
    if matches!(
        request.operation,
        resident::Operation::Quit | resident::Operation::Hide
    ) {
        return Ok(());
    }
    if !resident::daemon_running()? {
        launch_daemon(false)?;
    }
    request.shelf = Some(name.to_owned());
    resident::send_daemon(&request)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !resident::list()?.iter().any(|running| running == name) {
        if Instant::now() >= deadline {
            return Err(format!(
                "Shelf '{name}' did not become ready within five seconds."
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

fn launch_daemon(detach: bool) -> Result<(), String> {
    let mut command =
        ProcessCommand::new(std::env::current_exe().map_err(|error| error.to_string())?);
    #[cfg(unix)]
    if detach {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Native messaging hosts can be placed in a browser-owned job.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;
        command.creation_flags(0x08000000 | if detach { CREATE_BREAKAWAY_FROM_JOB } else { 0 });
    }
    let child = command
        .arg("--daemon")
        .arg("--resident-child")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    #[cfg(windows)]
    let child = child.or_else(|error| {
        use std::os::windows::process::CommandExt;
        if detach && error.kind() == io::ErrorKind::PermissionDenied {
            command.creation_flags(0x08000000).spawn()
        } else {
            Err(error)
        }
    });
    let mut child = child.map_err(|error| error.to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or("Could not read daemon startup status.")?;
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = io::BufReader::new(stdout).read_line(&mut line);
        let _ = ready_tx.send(result.map(|_| line));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match ready_rx.try_recv() {
            Ok(Ok(line)) if line == "READY\n" => return Ok(()),
            Ok(Ok(_)) | Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let status = child.wait().map_err(|error| error.to_string())?;
                return if status.success() && resident::daemon_running()? {
                    Ok(())
                } else {
                    Err(format!(
                        "Pantry daemon exited before it was ready: {status}"
                    ))
                };
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("Pantry daemon exited: {status}"))
            };
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Pantry daemon did not start within five seconds.".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

enum PipedInput {
    Text(String),
    Png(Vec<u8>),
}

const MAX_PIPED_IMAGE_BYTES: usize = 11 * 1024 * 1024;

fn read_piped_input() -> Result<PipedInput, String> {
    if io::stdin().is_terminal() {
        return Err(
            "add requires piped text or an image, or use 'add text' or 'add files'.".into(),
        );
    }
    let mut bytes = Vec::new();
    io::stdin()
        .take((MAX_PIPED_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read piped input: {error}"))?;
    parse_piped_input(bytes)
}

fn parse_piped_input(bytes: Vec<u8>) -> Result<PipedInput, String> {
    if bytes.is_empty() {
        return Err("No piped data was provided to add.".into());
    }
    if bytes.len() > MAX_PIPED_IMAGE_BYTES {
        return Err("Piped input exceeds the 11 MiB CLI limit.".into());
    }
    if pantry_transfer::is_jpeg_xl(&bytes) {
        return pantry_transfer::jpeg_xl_to_png(&bytes, MAX_PIPED_IMAGE_BYTES)
            .map(|png| PipedInput::Png(png.to_vec()))
            .map_err(|error| format!("Could not convert piped JPEG XL to PNG: {error}"));
    }
    if pantry_transfer::is_avif(&bytes) {
        return pantry_transfer::avif_to_png(&bytes, MAX_PIPED_IMAGE_BYTES)
            .map(|png| PipedInput::Png(png.to_vec()))
            .map_err(|error| format!("Could not convert piped AVIF to PNG: {error}"));
    }
    match image::guess_format(&bytes) {
        Ok(
            format @ (image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif),
        ) => {
            let png = if format == image::ImageFormat::Png {
                bytes
            } else {
                let (width, height) =
                    image::ImageReader::with_format(io::Cursor::new(&bytes), format)
                        .into_dimensions()
                        .map_err(|error| format!("Could not read piped image: {error}"))?;
                if u64::from(width) * u64::from(height) > pantry_transfer::MAX_PIXELS {
                    return Err("Piped image exceeds the 32 megapixel limit.".into());
                }
                let mut reader = image::ImageReader::with_format(io::Cursor::new(bytes), format);
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(32768);
                limits.max_image_height = Some(32768);
                limits.max_alloc = Some(256 * 1024 * 1024);
                reader.limits(limits);
                let decoded = reader
                    .decode()
                    .map_err(|error| format!("Could not decode piped image: {error}"))?;
                let mut png = io::Cursor::new(Vec::new());
                decoded
                    .write_to(&mut png, image::ImageFormat::Png)
                    .map_err(|error| format!("Could not encode piped image: {error}"))?;
                png.into_inner()
            };
            if png.len() > MAX_PIPED_IMAGE_BYTES {
                return Err(
                    "Piped image exceeds the 11 MiB CLI limit after PNG conversion.".into(),
                );
            }
            pantry_transfer::decode(pantry_transfer::MIME_PNG, &png)
                .map_err(|error| format!("Could not decode piped image: {error}"))?;
            Ok(PipedInput::Png(png))
        }
        _ => {
            let text = String::from_utf8(bytes).map_err(|_| {
                "Piped data must be UTF-8 text or a PNG, JPEG, WebP, JPEG XL, AVIF, or GIF image."
                    .to_owned()
            })?;
            if text.len() > pantry_core::MAX_TEXT_BYTES {
                return Err("Piped text exceeds the 8 MiB limit.".into());
            }
            Ok(PipedInput::Text(text))
        }
    }
}

fn request_for(args: &Args) -> resident::Request {
    let operation = if args.is(ShelfCommand::Quit) {
        resident::Operation::Quit
    } else if args.is(ShelfCommand::Hide) {
        resident::Operation::Hide
    } else if matches!(
        args.command.as_ref(),
        Some(ShelfCommand::New {
            background: true,
            ..
        }) | Some(ShelfCommand::Add {
            background: true,
            ..
        })
    ) {
        resident::Operation::Background
    } else if args.is(ShelfCommand::Toggle { paths: Vec::new() }) {
        if args.paths.is_empty() && args.text.is_empty() {
            resident::Operation::Toggle
        } else {
            resident::Operation::Show
        }
    } else {
        resident::Operation::Show
    };
    resident::Request {
        completion: None,
        operation,
        shelf: None,
        theme: None,
        view: None,
        paths: args.paths.clone(),
        text: args.text.clone(),
        browser_import: None,
        image_png: args
            .piped_png
            .as_ref()
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)),
    }
}

fn run(mut args: Args, notifications: Notifier) -> eframe::Result {
    let cwd = std::env::current_dir().map_err(|e| eframe::Error::AppCreation(e.into()))?;
    for path in &mut args.paths {
        if path.is_relative() {
            *path = cwd.join(&*path);
        }
    }
    let request = request_for(&args);
    let operation = request.operation;
    let initially_visible = matches!(
        operation,
        resident::Operation::Show | resident::Operation::Toggle
    );
    let mut owner = match resident::connect(&args.shelf, request, args.replace) {
        Ok(Some(owner)) => owner,
        Ok(None) => return Ok(()),
        Err(error) => {
            return Err(eframe::Error::AppCreation(error.into()));
        }
    };
    pantry_ui::prepare_fonts().map_err(|error| eframe::Error::AppCreation(error.into()))?;
    eprintln!(
        "pantry: Resident '{}' started {}.",
        args.shelf,
        if initially_visible {
            "visible"
        } else {
            "hidden"
        }
    );
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_drag_and_drop(!cfg!(windows))
            .with_app_id("ing.ovenl.pantry")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!(
                    "../../../assets/icons/64x64/ing.ovenl.pantry.png"
                ))
                .expect("bundled Pantry icon is a valid PNG"),
            )
            .with_title(format!("Pantry · {}", args.shelf))
            .with_inner_size(pantry_ui::PLAIN_WINDOW_SIZE)
            .with_min_inner_size(pantry_ui::PLAIN_MIN_SIZE)
            .with_resizable(true)
            .with_decorations(false)
            .with_transparent(true)
            .with_maximize_button(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop),
        renderer: Default::default(),
        ..Default::default()
    };
    let input = Rc::new(host::InputBridge::new(notifications.clone(), &args.shelf));
    let (store, history) = storage::Store::open(
        &storage::data_home().map_err(|e| eframe::Error::AppCreation(e.into()))?,
        &args.shelf,
    )
    .map_err(|e| eframe::Error::AppCreation(e.into()))?;
    let defaults =
        config::load_pantry(&args.shelf).map_err(|e| eframe::Error::AppCreation(e.into()))?;
    let service = session::Session::start(store, history, input.repaint(), notifications, defaults)
        .map_err(|e| eframe::Error::AppCreation(e.into()))?;
    *input.session.borrow_mut() = Some(service.client.clone());
    service.client.import_request(resident::Request {
        completion: None,
        operation,
        shelf: None,
        theme: None,
        view: None,
        paths: std::mem::take(&mut args.paths),
        text: std::mem::take(&mut args.text),
        browser_import: None,
        image_png: args
            .piped_png
            .take()
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)),
    });
    let ready_signal = args.resident_child;
    let state: Rc<RefCell<Option<Pantry>>> = Rc::new(RefCell::new(None));
    let software_shelf = (args.shelf.clone(), state.clone());
    input.screenshot.replace(args.screenshot.clone());
    input.exit_after.set(args.exit_after);
    let initial = Rc::new(RefCell::new(Some(args)));
    let app_input = input.clone();
    let result = host::run(
        options,
        move || {
            let state = state.clone();
            let initial = initial.clone();
            let input = app_input.clone();
            Box::new(move |cc| {
                pantry_ui::configure(&cc.egui_ctx)?;
                if let Some(args) = initial.borrow_mut().take() {
                    *state.borrow_mut() = Some(Pantry::new(
                        cc,
                        args.shelf,
                        args.screenshot,
                        args.exit_after,
                        input,
                    )?);
                } else if let Some(app) = state.borrow_mut().as_mut() {
                    let selected = app.view.selected;
                    let selection = app.view.selection_in_order(app.shelf.items());
                    let settings = app.view.view_settings();
                    app.view = ShelfView::new(app.session.theme());
                    app.view.set_behavior(app.behavior);
                    app.view.set_view_settings(settings);
                    app.view.restore(app.shelf.items());
                    app.drag_pending = false;
                    app.native_drag = None;
                    app.copy_requests.clear();
                    app.view.restore_selection(&selection, selected);
                    if let Some(window) = cc.winit_window() {
                        input.attach(window, cc.egui_ctx.clone());
                        if let Some(transfers) = &mut app.transfers {
                            transfers.attach_window(window.clone(), input.repaint())?;
                            input.native_clipboard.set(app.capabilities.clipboard);
                        }
                    }
                }
                Ok(Box::new(PantryWindow { state }))
            })
        },
        input,
        &mut owner,
        initially_visible,
        ready_signal,
        software_shelf,
    );
    // Keep the command lock until the save worker releases the data lock.
    // A replacement must not acquire the socket and then fail to open storage.
    drop(service);
    drop(owner);
    result
}

struct PantryWindow {
    state: Rc<RefCell<Option<Pantry>>>,
}

impl eframe::App for PantryWindow {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.state.borrow_mut().as_mut().unwrap().logic(ctx, frame);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.state.borrow_mut().as_mut().unwrap().ui(ui, frame);
    }
    #[cfg(not(windows))]
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.state.borrow_mut().as_mut().unwrap().on_exit(gl);
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn jpeg_xl_piped_input_is_imported_as_oriented_png() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-rotated.jxl");
        let PipedInput::Png(png) = parse_piped_input(bytes.to_vec()).unwrap() else {
            panic!("piped JPEG XL did not produce an image");
        };
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 3));
        assert_eq!(decoded.get_pixel(1, 0).0, [40, 160, 90, 80]);
    }

    #[test]
    fn avif_piped_input_is_imported_as_oriented_png_with_alpha() {
        let bytes = include_bytes!("../../../tests/fixtures/previews/avif-alpha-rotated.avif");
        let PipedInput::Png(png) = parse_piped_input(bytes.to_vec()).unwrap() else {
            panic!("piped AVIF did not produce an image");
        };
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (4, 6));
        assert_eq!(decoded.get_pixel(3, 5).0[3], 128);
    }

    #[test]
    fn shelf_copy_keeps_the_whole_selection() {
        let context = egui::Context::default();
        pantry_ui::configure(&context).unwrap();
        let items = ["first", "second", "third"]
            .map(|text| pantry_core::Item::new(pantry_core::Content::text(text).unwrap()));
        let mut view = ShelfView::new(pantry_ui::Theme::Plain);
        view.restore(&items);
        view.restore_selection(&[items[2].id, items[0].id], Some(items[2].id));
        let mut actions = Vec::new();
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                actions = show_shelf_with_copy(
                    &mut view,
                    ui,
                    ViewData {
                        items: &items,
                        name: "test",
                        visible: true,
                        drag_ready: false,
                    },
                    true,
                );
            },
        );
        output.textures_delta.clear();
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Copy(_))),
            "multi-selection Copy must not silently copy only the focused item"
        );
        assert_eq!(actions.len(), 1);
        assert!(matches!(&actions[0], Action::CopyMany(ids) if *ids == [items[0].id, items[2].id]));
    }

    #[test]
    fn shelf_copy_uses_navigation_from_the_same_input_pass() {
        use pantry_core::{Content, Item};
        for (initial, key, expected) in [(2, egui::Key::Home, 0), (0, egui::Key::ArrowRight, 1)] {
            let context = egui::Context::default();
            pantry_ui::configure(&context).unwrap();
            let items =
                ["first", "second", "third"].map(|text| Item::new(Content::text(text).unwrap()));
            let mut view = ShelfView::new(pantry_ui::Theme::Plain);
            view.restore(&items);
            view.restore_selection(&[items[initial].id], Some(items[initial].id));
            let mut actions = Vec::new();
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 400.0),
                    )),
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ui| {
                    actions = show_shelf_with_copy(
                        &mut view,
                        ui,
                        ViewData {
                            items: &items,
                            name: "test",
                            visible: true,
                            drag_ready: false,
                        },
                        true,
                    );
                },
            );
            output.textures_delta.clear();
            assert_eq!(view.selected, Some(items[expected].id));
            let copied: Vec<_> = actions
                .iter()
                .filter_map(|action| {
                    if let Action::Copy(id) = action {
                        Some(*id)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(copied, vec![items[expected].id], "navigation key {key:?}");
        }
    }

    #[test]
    fn settings_is_a_dedicated_command_without_import_arguments() {
        let args =
            Args::try_parse_from(["pantry", "settings"]).expect("Settings command must parse");
        assert!(args.paths.is_empty());
        assert!(args.text.is_empty());
        assert!(Args::try_parse_from(["pantry", "settings", "/tmp/file"]).is_err());
        let help = cli_command()
            .find_subcommand("settings")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(!help.contains("--shelf"));
        assert!(!help.contains("--all"));
    }

    #[test]
    fn clear_patterns_match_entire_shelf_names() {
        assert!(matches_shelf_pattern("pantry-*", "pantry-"));
        assert!(matches_shelf_pattern("pantry-*", "pantry-work"));
        assert!(matches_shelf_pattern("a?c", "abc"));
        assert!(!matches_shelf_pattern("a?c", "ac"));
        assert!(!matches_shelf_pattern("work", "my-work"));
        assert!(matches_shelf_pattern("*", "main"));
    }

    #[test]
    fn clear_and_all_parse_without_shelf_or_imports() {
        let all = Args::try_parse_from(["pantry", "clear", "--all"]).unwrap();
        assert!(
            all.is(ShelfCommand::Clear {
                patterns: Vec::new(),
                accept_clear: false,
            }) && all.all
        );
        let filtered = Args::try_parse_from(["pantry", "clear", "pantry-*"]).unwrap();
        assert!(
            matches!(filtered.command, Some(ShelfCommand::Clear { patterns, accept_clear: false }) if patterns == ["pantry-*"])
        );
        let accepted =
            Args::try_parse_from(["pantry", "clear", "--all", "--accept-clear"]).unwrap();
        assert!(matches!(
            accepted.command,
            Some(ShelfCommand::Clear {
                accept_clear: true,
                ..
            })
        ));
        assert!(Args::try_parse_from(["pantry", "--all", "--shelf", "work", "show"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--pantry", "work", "show"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--show"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--list"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--list-shelves"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--list-themes"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--theme", "darcula", "show"]).is_err());
        assert!(Args::try_parse_from(["pantry", "--text", "note", "show"]).is_err());
        assert!(Args::try_parse_from(["pantry", "background"]).is_err());
        assert!(Args::try_parse_from(["pantry", "new", "--background"]).is_ok());
        assert!(Args::try_parse_from(["pantry", "list-shelves"]).is_ok());
        assert!(Args::try_parse_from(["pantry", "list-themes"]).is_ok());
    }

    #[test]
    fn background_add_preserves_visibility_for_every_input_kind() {
        use resident::Operation;

        for (flags, expected) in [
            (vec!["add"], Operation::Show),
            (vec!["add", "--background"], Operation::Background),
            (vec!["add", "text", "note"], Operation::Show),
            (
                vec!["add", "text", "--background", "note"],
                Operation::Background,
            ),
            (
                vec!["add", "--background", "text", "note"],
                Operation::Background,
            ),
            (vec!["add", "files", "/tmp/example"], Operation::Show),
            (
                vec!["add", "files", "--background", "/tmp/example"],
                Operation::Background,
            ),
            (
                vec!["add", "--background", "files", "/tmp/example"],
                Operation::Background,
            ),
        ] {
            let args = Args::try_parse_from(std::iter::once("pantry").chain(flags.iter().copied()))
                .unwrap();
            assert_eq!(request_for(&args).operation, expected, "{flags:?}");
        }
    }

    #[test]
    fn confirmed_deletion_treats_option_like_shelf_names_as_literals() {
        let command = confirmed_deletion_command(std::path::Path::new("pantry"), "--all");
        let args =
            Args::try_parse_from(std::iter::once(command.get_program()).chain(command.get_args()))
                .unwrap();
        assert!(!args.all);
        assert!(matches!(args.command,
            Some(ShelfCommand::Clear { accept_clear: true, patterns }) if patterns == ["--all"]));
        assert!(matches_shelf_pattern("--all", "--all"));
        assert!(!matches_shelf_pattern("--all", "other-shelf"));
    }

    #[test]
    fn main_shelf_is_the_actual_default_name() {
        let args = Args::try_parse_from(["pantry", "show"]).unwrap();
        assert_eq!(args.shelf, "Main Shelf");
    }

    #[test]
    fn new_without_options_has_no_imports_or_explicit_shelf() {
        let matches = cli_command()
            .try_get_matches_from(["pantry", "new"])
            .unwrap();
        assert_eq!(
            matches.value_source("shelf"),
            Some(ValueSource::DefaultValue)
        );
        let args = Args::from_arg_matches(&matches).unwrap();
        assert!(matches!(
            args.command,
            Some(ShelfCommand::New {
                background: false,
                paths
            }) if paths.is_empty()
        ));
    }

    #[test]
    fn target_options_are_shown_only_where_relevant() {
        let command = cli_command();
        for (name, shelf, all) in [
            ("toggle", true, true),
            ("new", true, false),
            ("add", true, false),
            ("clear", false, true),
            ("list-themes", false, false),
            ("list-shelves", false, false),
        ] {
            let help = command
                .find_subcommand(name)
                .unwrap()
                .clone()
                .render_long_help()
                .to_string();
            assert_eq!(help.contains("\n      --shelf"), shelf, "{name}: {help}");
            assert_eq!(help.contains("\n      --all"), all, "{name}: {help}");
        }
    }

    #[test]
    fn app_creation_errors_are_printed_without_debug_wrappers() {
        let error = eframe::Error::AppCreation("clear requires a pattern".into());
        assert_eq!(printable_error(&error), "clear requires a pattern");
    }
}

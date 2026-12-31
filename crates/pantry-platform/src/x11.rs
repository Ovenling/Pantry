//! ICCCM clipboard selection owner/requestor on a dedicated X11 connection.
//! No event masks or clipboard handlers are replaced on eframe's window.
#![forbid(unsafe_code)]

mod drag;
use crate::incoming::{
    Incoming, MIME_CHROMIUM_SOURCE, MIME_HTML, MIME_MOZ_HTML_CONTEXT, MIME_MOZ_NATIVE_IMAGE,
    preferred_mimes,
};
use crate::{Capabilities, Event, Reporter};
use pantry_transfer::{
    MIME_AVIF, MIME_JPEG, MIME_JXL, MIME_PANTRY_ITEMS, MIME_PNG, MIME_TEXT, MIME_URI, MIME_WEBP,
    Offer, limit_for,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use x11rb::{
    COPY_FROM_PARENT, CURRENT_TIME, NONE,
    connection::{Connection, RequestConnection},
    protocol::{Event as XEvent, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TIMEOUT: Duration = Duration::from_secs(10);
const HTML_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_TRANSFERS: usize = 4;
const MAX_TARGET_BYTES: usize = 4096;
const MAX_PAIRS: usize = 32;
const MAX_EVENTS_PER_TICK: usize = 64;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD, TARGETS, TIMESTAMP, MULTIPLE, ATOM_PAIR, INCR,
        _PANTRY_TIME,
    }
}

pub struct Bridge {
    tx: mpsc::SyncSender<Command>,
    wake: UnixStream,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
enum Command {
    Attach(Option<Box<drag::Attached>>),
    Drag(Arc<Offer>, u64),
    Copy(Arc<Offer>, u64),
    Paste,
    PasteText(u64),
}

impl Bridge {
    pub fn attach(reporter: Reporter) -> std::result::Result<Self, String> {
        let display = std::env::var("DISPLAY").map_err(|_| "X11 DISPLAY is unavailable.")?;
        let (wake, reader) = UnixStream::pair().map_err(|e| e.to_string())?;
        wake.set_nonblocking(true).map_err(|e| e.to_string())?;
        reader.set_nonblocking(true).map_err(|e| e.to_string())?;
        let reply_wake = wake.try_clone().map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::sync_channel(32);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("pantry-x11-clipboard".into())
            .spawn(move || {
                if let Err(error) = run(
                    &display,
                    rx,
                    reader,
                    reply_wake,
                    worker_stop,
                    reporter.clone(),
                ) {
                    reporter.emit(Event::Unavailable(format!(
                        "X11 clipboard stopped: {error}"
                    )));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx,
            wake,
            stop,
            worker: Some(worker),
        })
    }
    fn send(&self, command: Command) -> std::result::Result<(), String> {
        self.tx
            .try_send(command)
            .map_err(|_| "X11 clipboard is busy or unavailable. Try again.".to_owned())?;
        let _ = (&self.wake).write(&[1]);
        Ok(())
    }
    pub fn attach_window(
        &self,
        window: &Arc<winit::window::Window>,
    ) -> std::result::Result<(), String> {
        self.send(Command::Attach(Some(Box::new(drag::Attached::new(
            window,
        )?))))
    }
    pub fn detach_window(&self) -> std::result::Result<(), String> {
        self.send(Command::Attach(None))
    }
    pub fn drag(&self, offer: Arc<Offer>, request: u64) -> std::result::Result<(), String> {
        self.send(Command::Drag(offer, request))
    }
    pub fn copy(&self, offer: Arc<Offer>, request: u64) -> std::result::Result<(), String> {
        self.send(Command::Copy(offer, request))
    }
    pub fn paste(&self) -> std::result::Result<(), String> {
        self.send(Command::Paste)
    }
    pub fn paste_text(&self, request: u64) -> std::result::Result<(), String> {
        self.send(Command::PasteText(request))
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = (&self.wake).write(&[1]);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Published {
    offer: Arc<Offer>,
    time: Timestamp,
}
struct ReadRequest {
    owner: Window,
    target: Atom,
    mime: Option<String>,
    candidates: VecDeque<(String, Atom)>,
    received: Vec<(String, Vec<u8>)>,
    text_request: Option<u64>,
    incremental: bool,
    bytes: Vec<u8>,
    until: Instant,
    candidate_until: Instant,
}
struct Outgoing {
    bytes: Arc<[u8]>,
    target: Atom,
    offset: usize,
    eof: bool,
    until: Instant,
}
struct Validation {
    event: SelectionRequestEvent,
    offer: Arc<Offer>,
    time: Timestamp,
    until: Instant,
}

struct State {
    conn: RustConnection,
    root: Window,
    owner: Window,
    atoms: Atoms,
    formats: Vec<(String, Atom)>,
    reporter: Reporter,
    published: Option<Published>,
    pending_copy: Option<(u64, Arc<Offer>)>,
    incoming: HashMap<Window, ReadRequest>,
    outgoing: HashMap<(Window, Atom), Outgoing>,
    validations: HashMap<u64, Validation>,
    validation_count: usize,
    next_validation: u64,
    validation_tx: mpsc::SyncSender<(u64, std::result::Result<(), String>)>,
    validation_wake: UnixStream,
    chunk: usize,
}

fn run(
    display: &str,
    commands: mpsc::Receiver<Command>,
    mut wake: UnixStream,
    validation_wake: UnixStream,
    stop: Arc<AtomicBool>,
    reporter: Reporter,
) -> Result<()> {
    let (conn, screen) = x11rb::connect(Some(display))?;
    let root = conn.setup().roots[screen].root;
    let atoms = Atoms::new(&conn)?.reply()?;
    // Prefer the native UTF-8 target: some clients (including the host clipboard)
    // advertise MIME aliases that they do not actually serve.
    let formats = [
        MIME_PANTRY_ITEMS,
        MIME_URI,
        MIME_JXL,
        MIME_AVIF,
        MIME_JPEG,
        MIME_WEBP,
        MIME_PNG,
        "UTF8_STRING",
        MIME_TEXT,
        "text/plain",
        "text/plain; charset=utf-8",
        MIME_HTML,
        MIME_MOZ_NATIVE_IMAGE,
        MIME_MOZ_HTML_CONTEXT,
        MIME_CHROMIUM_SOURCE,
    ]
    .into_iter()
    .map(|mime| {
        Ok((
            mime.to_owned(),
            conn.intern_atom(false, mime.as_bytes())?.reply()?.atom,
        ))
    })
    .collect::<Result<Vec<_>>>()?;
    let chunk = (conn.maximum_request_bytes().saturating_sub(128)).min(32 * 1024);
    if chunk == 0 {
        return Err("X11 maximum request size is too small.".into());
    }
    let owner = window(&conn, root)?;
    let (validation_tx, validation_rx) = mpsc::sync_channel(MAX_TRANSFERS);
    let mut state = State {
        conn,
        root,
        owner,
        atoms,
        formats,
        reporter,
        published: None,
        pending_copy: None,
        incoming: HashMap::new(),
        outgoing: HashMap::new(),
        validations: HashMap::new(),
        validation_count: 0,
        next_validation: 0,
        validation_tx,
        validation_wake,
        chunk,
    };
    state.conn.flush()?;
    let mut drag = drag::Transfers::new();
    state.reporter.emit(Event::Ready(Capabilities::X11));
    while !stop.load(Ordering::Relaxed) {
        for _ in 0..32 {
            let Ok(command) = commands.try_recv() else {
                break;
            };
            let text_request = match &command {
                Command::PasteText(request) => Some(*request),
                _ => None,
            };
            let result = match command {
                Command::Attach(target) => {
                    drag.attached = target.map(|t| *t);
                    Ok(())
                }
                Command::Drag(offer, request) => drag.start(&state.reporter, offer, request),
                Command::Copy(offer, request) => state.copy(offer, request),
                Command::Paste => state.paste(None),
                Command::PasteText(request) => state.paste(Some(request)),
            };
            if let Err(error) = result {
                if let Some(request) = text_request {
                    state.reporter.emit(Event::TextReceived {
                        request,
                        result: Err(error.to_string()),
                    });
                } else {
                    state.reporter.error(error);
                }
            }
        }
        for (id, result) in validation_rx.try_iter() {
            state.validation_count = state.validation_count.saturating_sub(1);
            if let Some(validation) = state.validations.remove(&id) {
                let result = match result {
                    Ok(()) => state.serve(validation.event, validation.offer, validation.time),
                    Err(error) => {
                        state.reporter.error(error);
                        state.notify(&validation.event, NONE)
                    }
                };
                if let Err(error) = result {
                    let _ = state.notify(&validation.event, NONE);
                    state.reporter.error(error);
                }
            }
        }
        let mut processed = 0;
        while processed < MAX_EVENTS_PER_TICK {
            let Some(event) = state.conn.poll_for_event()? else {
                break;
            };
            if let Err(error) = state.event(event) {
                state.reporter.error(error);
            }
            processed += 1;
        }
        drag.tick(&state.reporter);
        state.expire();
        state.conn.flush()?;
        if processed == MAX_EVENTS_PER_TICK {
            continue;
        }
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: if drag.active() {
                10_000_000
            } else {
                100_000_000
            },
        };
        let mut descriptors = vec![
            PollFd::new(state.conn.stream(), PollFlags::IN),
            PollFd::new(&wake, PollFlags::IN),
        ];
        if let Some(d) = drag.target() {
            descriptors.push(PollFd::new(d, PollFlags::IN));
        }
        match poll(&mut descriptors, Some(&timeout)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
        let mut bytes = [0; 64];
        while wake.read(&mut bytes).is_ok_and(|n| n > 0) {}
    }
    // Disconnecting releases all owned windows and subscriptions. A metadata worker
    // owns no X11 resource and cannot delay shutdown on a stalled filesystem.
    Ok(())
}

fn window(conn: &RustConnection, root: Window) -> Result<Window> {
    let id = conn.generate_id()?;
    conn.create_window(
        COPY_FROM_PARENT as u8,
        id,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new()
            .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
    )?
    .check()?;
    Ok(id)
}

impl State {
    fn copy(&mut self, offer: Arc<Offer>, request: u64) -> Result<()> {
        let directory =
            std::env::temp_dir().join(format!("ing.ovenl.pantry.copy-{}", uuid::Uuid::new_v4()));
        let offer = Arc::new(offer.for_copy(&directory)?);
        // Obtain a real server timestamp without sampling or modifying user input.
        self.conn
            .change_property8(
                PropMode::REPLACE,
                self.owner,
                self.atoms._PANTRY_TIME,
                AtomEnum::INTEGER,
                &[0],
            )?
            .check()?;
        self.pending_copy = Some((request, offer));
        Ok(())
    }

    fn paste(&mut self, text_request: Option<u64>) -> Result<()> {
        if self.incoming.len() >= MAX_TRANSFERS {
            return Err("Four clipboard reads are already running.".into());
        }
        let owner = self.clipboard_owner()?;
        if owner == NONE {
            return Err("The clipboard is empty.".into());
        }
        // A window per request prevents a late reply from being applied to a newer paste.
        let requestor = window(&self.conn, self.root)?;
        let result = (|| -> Result<()> {
            self.conn
                .convert_selection(
                    requestor,
                    self.atoms.CLIPBOARD,
                    self.atoms.TARGETS,
                    self.atoms.TARGETS,
                    CURRENT_TIME,
                )?
                .check()?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = self.conn.destroy_window(requestor);
            return Err(error);
        }
        let until = Instant::now() + TIMEOUT;
        self.incoming.insert(
            requestor,
            ReadRequest {
                owner,
                target: self.atoms.TARGETS,
                mime: None,
                candidates: VecDeque::new(),
                received: Vec::new(),
                text_request,
                incremental: false,
                bytes: Vec::new(),
                until,
                candidate_until: until,
            },
        );
        Ok(())
    }

    fn event(&mut self, event: XEvent) -> Result<()> {
        match event {
            XEvent::PropertyNotify(event) => {
                if event.window == self.owner
                    && event.atom == self.atoms._PANTRY_TIME
                    && let Some((request, offer)) = self.pending_copy.take()
                {
                    self.conn
                        .set_selection_owner(self.owner, self.atoms.CLIPBOARD, event.time)?
                        .check()?;
                    if self.clipboard_owner()? != self.owner {
                        return Err("Could not acquire the X11 clipboard.".into());
                    }
                    self.published = Some(Published {
                        offer,
                        time: event.time,
                    });
                    self.reporter.emit(Event::Status(
                        "Clipboard offer published; keep Pantry running.".into(),
                    ));
                    self.reporter.emit(Event::Copied { request });
                } else if event.state == Property::DELETE {
                    self.send_next(event.window, event.atom)?;
                } else if self
                    .incoming
                    .get(&event.window)
                    .is_some_and(|read| read.incremental && read.target == event.atom)
                    && let Err(error) = self.read_property(event.window)
                {
                    self.fail_read(event.window, error);
                }
            }
            XEvent::SelectionRequest(event) => {
                if let Err(error) = self.request(event) {
                    let _ = self.notify(&event, NONE);
                    return Err(error);
                }
            }
            XEvent::SelectionNotify(event)
                if self.incoming.get(&event.requestor).is_some_and(|read| {
                    event.selection == self.atoms.CLIPBOARD
                        && event.target == read.target
                        && !read.incremental
                }) =>
            {
                if event.property != event.target {
                    self.fail_read(
                        event.requestor,
                        "Clipboard owner rejected the requested format.",
                    );
                } else if let Err(error) = self.read_property(event.requestor) {
                    self.fail_read(event.requestor, error);
                }
            }
            XEvent::SelectionClear(event)
                if event.selection == self.atoms.CLIPBOARD
                    && self
                        .published
                        .as_ref()
                        .is_some_and(|p| !older(event.time, p.time)) =>
            {
                self.published = None;
                // Already requested INCR transfers retain their own immutable bytes.
            }
            XEvent::DestroyNotify(event) => {
                self.outgoing
                    .retain(|(window, _), _| *window != event.window);
                self.validations
                    .retain(|_, v| v.event.requestor != event.window);
            }
            // An external client may disappear between a notification and our reply.
            XEvent::Error(error) => self.reporter.error(format!("X11 peer error: {error:?}")),
            _ => {}
        }
        Ok(())
    }

    fn read_property(&mut self, requestor: Window) -> Result<()> {
        let Some(read) = self.incoming.get(&requestor) else {
            return Ok(());
        };
        let limit = read.mime.as_deref().map_or(MAX_TARGET_BYTES, limit_for);
        let remaining = limit.saturating_sub(read.bytes.len());
        let property = self
            .conn
            .get_property(
                false,
                requestor,
                read.target,
                AtomEnum::ANY,
                0,
                (remaining / 4 + 1) as u32,
            )?
            .reply()?;
        if property.bytes_after != 0 || property.value.len() > remaining {
            return Err("Clipboard transfer exceeds its byte limit.".into());
        }
        if read.mime.is_none() {
            let text_request = read.text_request;
            if property.type_ != u32::from(AtomEnum::ATOM) || property.format != 32 {
                return Err("Malformed clipboard TARGETS response.".into());
            }
            let targets: Vec<_> = property
                .value32()
                .ok_or("Invalid TARGETS encoding.")?
                .collect();
            let offered: Vec<_> = self
                .formats
                .iter()
                .filter(|(_, atom)| targets.contains(atom))
                .map(|(mime, _)| mime.clone())
                .collect();
            let candidates = preferred_mimes(&offered, text_request.is_some(), false)
                .into_iter()
                .filter_map(|mime| {
                    // GTK clients may not serve the MIME aliases they advertise.
                    let mime = if is_plain_text(&mime) {
                        offered.iter().find(|mime| is_plain_text(mime))?
                    } else {
                        &mime
                    };
                    self.formats.iter().find(|(name, _)| name == mime).cloned()
                })
                .collect();
            self.conn.delete_property(requestor, read.target)?.check()?;
            self.incoming.get_mut(&requestor).unwrap().candidates = candidates;
            if !self.request_next_target(requestor)? {
                return Err(if text_request.is_some() {
                    "No supported plain text on the clipboard."
                } else {
                    "No supported clipboard format (URI list, JPEG XL, AVIF, JPEG, WebP, PNG, or UTF-8 text)."
                }.into());
            }
            return Ok(());
        }
        if !read.incremental && self.clipboard_owner()? != read.owner {
            return Err("The clipboard changed during paste.".into());
        }
        if property.type_ == self.atoms.INCR && !read.incremental {
            let hints = property
                .value32()
                .ok_or("Invalid INCR header.")?
                .collect::<Vec<_>>();
            // xclip sends an empty format-32 INCR header. Treat its absent lower
            // bound as unknown; every chunk still has to fit the remaining budget.
            if hints.len() > 1 {
                return Err("Malformed clipboard INCR header.".into());
            }
            if hints.first().is_some_and(|hint| *hint as usize > limit) {
                return Err("Clipboard INCR offer exceeds its byte limit.".into());
            }
            self.conn.delete_property(requestor, read.target)?.check()?;
            self.incoming.get_mut(&requestor).unwrap().incremental = true;
            return Ok(());
        }
        if property.format != 8 || property.type_ != read.target {
            return Err("Clipboard response has an unexpected type or encoding.".into());
        }
        let complete = !read.incremental || property.value.is_empty();
        let read = self.incoming.get_mut(&requestor).unwrap();
        read.bytes.extend_from_slice(&property.value);
        self.conn.delete_property(requestor, read.target)?.check()?;
        if complete {
            read.received
                .push((read.mime.take().unwrap(), std::mem::take(&mut read.bytes)));
            if !self.request_next_target(requestor)? {
                self.finish_read(requestor, None);
            }
        }
        Ok(())
    }

    fn fail_read(&mut self, window: Window, error: impl ToString) {
        let error = match self.request_next_target(window) {
            Ok(true) => return,
            Ok(false) => error.to_string(),
            Err(next_error) => next_error.to_string(),
        };
        self.finish_read(window, Some(error));
    }

    fn clipboard_owner(&self) -> Result<Window> {
        Ok(self
            .conn
            .get_selection_owner(self.atoms.CLIPBOARD)?
            .reply()?
            .owner)
    }

    fn request_next_target(&mut self, window: Window) -> Result<bool> {
        let Some(read) = self.incoming.get(&window) else {
            return Ok(false);
        };
        let now = Instant::now();
        if read.candidates.is_empty() || now >= read.until {
            return Ok(false);
        }
        if self.clipboard_owner()? != read.owner {
            return Err("The clipboard changed during paste.".into());
        }
        let read = self.incoming.get_mut(&window).unwrap();
        let (mime, target) = read.candidates.pop_front().unwrap();
        // Leave time for the image data when optional HTML goes unanswered.
        read.candidate_until = if mime == MIME_HTML && !read.candidates.is_empty() {
            read.until.min(now + HTML_TIMEOUT)
        } else {
            read.until
        };
        read.target = target;
        read.mime = Some(mime);
        read.incremental = false;
        read.bytes = Vec::new();
        // Separate properties fence late INCR chunks from a failed candidate.
        self.conn
            .convert_selection(window, self.atoms.CLIPBOARD, target, target, CURRENT_TIME)?
            .check()?;
        Ok(true)
    }

    fn finish_read(&mut self, window: Window, error: Option<String>) {
        if let Some(read) = self.incoming.remove(&window) {
            let _ = self.conn.destroy_window(window);
            let error = || error.unwrap_or_else(|| "No clipboard data was received.".into());
            if let Some(request) = read.text_request {
                let result =
                    read.received
                        .into_iter()
                        .next()
                        .ok_or_else(error)
                        .and_then(|(_, bytes)| {
                            String::from_utf8(bytes)
                                .map(|text| text.replace("\r\n", "\n"))
                                .map_err(|_| "The clipboard text is not valid UTF-8.".into())
                        });
                self.reporter.emit(Event::TextReceived { request, result });
            } else if read.received.is_empty() {
                self.reporter.error(error());
            } else {
                self.reporter.emit(Event::Received(Incoming(read.received)));
            }
        }
    }

    fn request(&mut self, event: SelectionRequestEvent) -> Result<()> {
        let Some(published) = &self.published else {
            return self.notify(&event, NONE);
        };
        if event.selection != self.atoms.CLIPBOARD
            || event.owner != self.owner
            || (event.time != CURRENT_TIME && older(event.time, published.time))
        {
            return self.notify(&event, NONE);
        }
        let offer = published.offer.clone();
        let time = published.time;
        if !offer.references_file()
            || event.target == self.atoms.TARGETS
            || event.target == self.atoms.TIMESTAMP
        {
            return self.serve(event, offer, time);
        }
        if self.validation_count >= MAX_TRANSFERS {
            self.reporter
                .error("Reference validation is busy. Retry this copy.");
            return self.notify(&event, NONE);
        }
        self.next_validation += 1;
        let id = self.next_validation;
        let reply = self.validation_tx.clone();
        let mut wake = self.validation_wake.try_clone()?;
        let check_offer = offer.clone();
        thread::Builder::new()
            .name("pantry-x11-reference".into())
            .spawn(move || {
                let result = check_offer.validate_reference().map_err(|e| e.to_string());
                let _ = reply.send((id, result));
                let _ = wake.write(&[1]);
            })?;
        self.validation_count += 1;
        self.validations.insert(
            id,
            Validation {
                event,
                offer,
                time,
                until: Instant::now() + TIMEOUT,
            },
        );
        Ok(())
    }

    fn serve(
        &mut self,
        event: SelectionRequestEvent,
        offer: Arc<Offer>,
        time: Timestamp,
    ) -> Result<()> {
        let property = if event.property == NONE {
            event.target
        } else {
            event.property
        };
        if event.target == self.atoms.MULTIPLE {
            if event.property == NONE {
                return self.notify(&event, NONE);
            }
            let result = self
                .conn
                .get_property(
                    false,
                    event.requestor,
                    property,
                    AtomEnum::ANY,
                    0,
                    (MAX_PAIRS * 2) as u32,
                )?
                .reply()?;
            if result.type_ != self.atoms.ATOM_PAIR
                || result.format != 32
                || result.bytes_after != 0
            {
                return self.notify(&event, NONE);
            }
            let mut pairs: Vec<_> = result
                .value32()
                .ok_or("Invalid MULTIPLE encoding.")?
                .collect();
            if !pairs.len().is_multiple_of(2) {
                return self.notify(&event, NONE);
            }
            let mut used = Vec::new();
            for pair in pairs.chunks_exact_mut(2) {
                if pair[1] == NONE
                    || pair[1] == property
                    || used.contains(&pair[1])
                    || pair[0] == self.atoms.MULTIPLE
                    || !self.write_target(event.requestor, pair[1], pair[0], &offer, time)?
                {
                    pair[1] = NONE;
                } else {
                    used.push(pair[1]);
                }
            }
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    event.requestor,
                    property,
                    self.atoms.ATOM_PAIR,
                    &pairs,
                )?
                .check()?;
            self.notify(&event, property)
        } else {
            let success =
                self.write_target(event.requestor, property, event.target, &offer, time)?;
            self.notify(&event, if success { property } else { NONE })
        }
    }

    fn write_target(
        &mut self,
        requestor: Window,
        property: Atom,
        target: Atom,
        offer: &Offer,
        time: Timestamp,
    ) -> Result<bool> {
        if self.outgoing.contains_key(&(requestor, property)) {
            return Ok(false);
        }
        if target == self.atoms.TARGETS {
            let mut targets = vec![
                self.atoms.TARGETS,
                self.atoms.TIMESTAMP,
                self.atoms.MULTIPLE,
            ];
            for (mime, atom) in &self.formats {
                if offer.bytes_for(mime).is_some() {
                    targets.push(*atom);
                }
            }
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    requestor,
                    property,
                    AtomEnum::ATOM,
                    &targets,
                )?
                .check()?;
        } else if target == self.atoms.TIMESTAMP {
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    requestor,
                    property,
                    AtomEnum::INTEGER,
                    &[time],
                )?
                .check()?;
        } else {
            let Some(bytes) = self
                .formats
                .iter()
                .find(|(_, atom)| *atom == target)
                .and_then(|(mime, _)| offer.bytes_for(mime))
            else {
                return Ok(false);
            };
            if bytes.len() <= self.chunk {
                self.conn
                    .change_property8(PropMode::REPLACE, requestor, property, target, &bytes)?
                    .check()?;
            } else {
                if self.outgoing.len() >= MAX_TRANSFERS {
                    return Ok(false);
                }
                self.conn
                    .change_window_attributes(
                        requestor,
                        &ChangeWindowAttributesAux::new()
                            .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
                    )?
                    .check()?;
                self.conn
                    .change_property32(
                        PropMode::REPLACE,
                        requestor,
                        property,
                        self.atoms.INCR,
                        &[bytes.len() as u32],
                    )?
                    .check()?;
                self.outgoing.insert(
                    (requestor, property),
                    Outgoing {
                        bytes,
                        target,
                        offset: 0,
                        eof: false,
                        until: Instant::now() + TIMEOUT,
                    },
                );
            }
        }
        Ok(true)
    }

    fn notify(&self, request: &SelectionRequestEvent, property: Atom) -> Result<()> {
        let event = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        };
        self.conn
            .send_event(false, request.requestor, EventMask::NO_EVENT, event)?
            .check()?;
        Ok(())
    }

    fn send_next(&mut self, requestor: Window, property: Atom) -> Result<()> {
        let Some(mut outgoing) = self.outgoing.remove(&(requestor, property)) else {
            return Ok(());
        };
        if outgoing.eof {
            self.unsubscribe(requestor);
            return Ok(());
        }
        let end = (outgoing.offset + self.chunk).min(outgoing.bytes.len());
        if let Err(error) = self
            .conn
            .change_property8(
                PropMode::REPLACE,
                requestor,
                property,
                outgoing.target,
                &outgoing.bytes[outgoing.offset..end],
            )?
            .check()
        {
            self.unsubscribe(requestor);
            return Err(error.into());
        }
        outgoing.eof = outgoing.offset == end;
        outgoing.offset = end;
        self.outgoing.insert((requestor, property), outgoing);
        Ok(())
    }
    fn unsubscribe(&self, requestor: Window) {
        if requestor != self.owner
            && !self.incoming.contains_key(&requestor)
            && !self.outgoing.keys().any(|(window, _)| *window == requestor)
            && let Ok(cookie) = self.conn.change_window_attributes(
                requestor,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
            )
        {
            // The receiver may already have destroyed its request window.
            let _ = cookie.check();
        }
    }
    fn expire(&mut self) {
        let now = Instant::now();
        let reads: Vec<_> = self
            .incoming
            .iter()
            .filter(|(_, r)| now >= r.candidate_until)
            .map(|(w, _)| *w)
            .collect();
        for window in reads {
            self.fail_read(window, "Clipboard read timed out after 10 seconds.");
        }
        let sends: Vec<_> = self
            .outgoing
            .iter()
            .filter(|(_, s)| now >= s.until)
            .map(|(key, _)| *key)
            .collect();
        for (window, property) in sends {
            self.outgoing.remove(&(window, property));
            self.unsubscribe(window);
            self.reporter
                .error("Clipboard receiver timed out after 10 seconds.");
        }
        let checks: Vec<_> = self
            .validations
            .iter()
            .filter(|(_, v)| now >= v.until)
            .map(|(id, _)| *id)
            .collect();
        for id in checks {
            if let Some(v) = self.validations.remove(&id) {
                let _ = self.notify(&v.event, NONE);
                self.reporter.error("Reference validation timed out.");
            }
        }
    }
}

fn is_plain_text(mime: &str) -> bool {
    matches!(
        mime,
        "UTF8_STRING" | MIME_TEXT | "text/plain" | "text/plain; charset=utf-8"
    )
}

fn older(time: Timestamp, than: Timestamp) -> bool {
    (time.wrapping_sub(than) as i32) < 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timestamp_comparison_handles_x_server_wraparound() {
        assert!(older(u32::MAX - 1, 2));
        assert!(!older(2, u32::MAX - 1));
        assert!(!older(7, 7));
    }
}

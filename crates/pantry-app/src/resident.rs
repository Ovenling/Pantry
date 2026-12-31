//! Bounded, user-local IPC for the daemon and its named shelves.
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Operation {
    #[default]
    Background,
    Toggle,
    Show,
    Hide,
    Quit,
    Settings,
    Reload,
    #[serde(rename = "SaveBrowserItem")]
    BrowserImport,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    /// Internal acknowledgement of the actual live reload, never accepted from IPC data.
    #[serde(skip)]
    pub completion: Option<mpsc::Sender<Result<(), String>>>,
    pub operation: Operation,
    /// Only set on the daemon control socket; shelf sockets already imply a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shelf: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<pantry_ui::Theme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewPatch>,
    #[cfg_attr(unix, serde(with = "unix_paths"))]
    pub paths: Vec<PathBuf>,
    pub text: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_png: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_import: Option<BrowserImport>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserImport {
    pub item: pantry_browser::Item,
    pub shelf_identity: Option<crate::storage::ShelfIdentity>,
    #[serde(skip)]
    pub completion: Option<BrowserCompletion>,
}

impl Request {
    pub fn browser_completion(&self) -> Option<&BrowserCompletion> {
        self.browser_import.as_ref()?.completion.as_ref()
    }

    fn acknowledgement(&self) -> &'static str {
        match self.operation {
            Operation::Settings => "OK settings",
            Operation::Reload => "OK reload",
            _ if self.view.is_some() => "OK view",
            _ if self.theme.is_some() => "OK theme",
            _ => "OK",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ViewPatch {
    pub mode: Option<pantry_ui::ViewMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grouping: Option<pantry_ui::ShelfGrouping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_group_order: Option<[pantry_core::GroupColor; 7]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncolored_group_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_group_order: Option<[pantry_core::ItemKind; 5]>,
    pub square_size: Option<f32>,
    #[serde(default)]
    pub row_width: Option<f32>,
    #[serde(default)]
    pub hide_shelf_name: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_close_button: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_button_position: Option<pantry_ui::CloseButtonPosition>,
}
impl ViewPatch {
    pub fn apply(
        self,
        mut current: pantry_ui::ViewSettings,
    ) -> Result<pantry_ui::ViewSettings, String> {
        if let Some(mode) = self.mode {
            current.mode = mode;
        }
        if let Some(grouping) = self.grouping {
            current.grouping = grouping;
        }
        if let Some(order) = self.color_group_order {
            current.group_order.colors = order;
        }
        if let Some(index) = self.uncolored_group_index {
            current.group_order.uncolored_index = index;
        }
        if let Some(order) = self.type_group_order {
            current.group_order.types = order;
        }
        if let Some(size) = self.square_size {
            current.square_size = size;
        }
        if let Some(width) = self.row_width {
            current.row_width = width;
        }
        if let Some(hide) = self.hide_shelf_name {
            current.hide_shelf_name = hide;
        }
        if let Some(show) = self.show_close_button {
            current.show_close_button = show;
        }
        if let Some(position) = self.close_button_position {
            current.close_button_position = position;
        }
        current.validate()
    }
}

#[cfg(unix)]
mod unix_paths {
    use super::*;
    use std::{
        ffi::OsString,
        os::unix::ffi::{OsStrExt, OsStringExt},
    };
    pub fn serialize<S: serde::Serializer>(
        paths: &[PathBuf],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        paths
            .iter()
            .map(|path| path.as_os_str().as_bytes())
            .collect::<Vec<_>>()
            .serialize(serializer)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<Vec<u8>>::deserialize(deserializer)?
            .into_iter()
            .map(|bytes| PathBuf::from(OsString::from_vec(bytes)))
            .collect())
    }
}

mod local {
    use super::*;
    use pantry_browser::{Code, Reply};
    #[cfg(unix)]
    use std::os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    };
    use std::{
        fs::{self, File, OpenOptions},
        sync::{
            Mutex, Weak,
            atomic::{AtomicBool, Ordering},
        },
        time::Instant,
    };
    #[cfg(windows)]
    use uds_windows::{UnixListener, UnixStream};
    const LIMIT: usize = pantry_browser::MAX_REQUEST_BYTES;
    const DAEMON_NAME: &str = ".daemon";
    const BROWSER_CLOSING: &str = "Browser imports unavailable during shutdown";
    const BROWSER_UNAVAILABLE: &str = "Browser confirmation unavailable";
    const QUEUE_FULL: &str = "Command queue is full";
    const BROWSER_SAVE_DEADLINE: Duration = Duration::from_secs(27);
    const BROWSER_REPLY_TIMEOUT: Duration = Duration::from_secs(29);
    const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
    const MAX_BROWSER_COMPLETIONS: usize = 8;

    #[derive(Clone, Debug)]
    pub struct BrowserCompletion(Arc<BrowserReply>);

    #[derive(Debug)]
    struct BrowserReply {
        state: Mutex<BrowserReplyState>,
        deadline: Instant,
    }

    #[derive(Debug)]
    struct BrowserReplyState {
        stream: Option<UnixStream>,
        saving: bool,
    }

    impl BrowserReplyState {
        fn interruption_code(&self) -> Code {
            if self.saving {
                Code::UncertainResult
            } else {
                Code::Cancelled
            }
        }
    }

    impl BrowserCompletion {
        fn new(stream: UnixStream) -> Self {
            Self(Arc::new(BrowserReply {
                state: Mutex::new(BrowserReplyState {
                    stream: Some(stream),
                    saving: false,
                }),
                deadline: Instant::now() + BROWSER_SAVE_DEADLINE,
            }))
        }

        pub fn expired(&self) -> bool {
            Instant::now() >= self.0.deadline
        }

        pub fn begin_save(&self) -> bool {
            let mut state = self.0.state.lock().unwrap();
            if self.expired() || state.stream.is_none() {
                return false;
            }
            state.saving = true;
            true
        }

        pub fn finish(&self, result: Result<(), Code>) {
            self.0.finish(result);
        }
    }

    impl BrowserReply {
        fn pending(&self) -> bool {
            let mut state = self.state.lock().unwrap();
            if Instant::now() >= self.deadline {
                let result = Err(state.interruption_code());
                let stream = state.stream.take();
                drop(state);
                Self::write(stream, result);
                false
            } else {
                state.stream.is_some()
            }
        }

        fn finish(&self, result: Result<(), Code>) {
            let stream = self.state.lock().unwrap().stream.take();
            Self::write(stream, result);
        }

        fn write(stream: Option<UnixStream>, result: Result<(), Code>) {
            if let Some(mut stream) = stream {
                let reply = match result {
                    Ok(()) => Reply::saved(),
                    Err(code) => Reply::error(code),
                };
                // The browser may have stopped reading. This socket is
                // nonblocking, so even a failed reply cannot delay a save.
                if let Ok(bytes) = serde_json::to_vec(&reply) {
                    let _ = stream.write_all(&bytes);
                }
            }
        }
    }

    impl Drop for BrowserReply {
        fn drop(&mut self) {
            let state = self.state.get_mut().unwrap();
            let result = Err(state.interruption_code());
            Self::write(state.stream.take(), result);
        }
    }

    #[test]
    fn browser_expiry_distinguishes_queued_and_started_saves() {
        for (saving, code) in [(false, "cancelled"), (true, "uncertain-result")] {
            let (server, mut client) = UnixStream::pair().unwrap();
            server.set_nonblocking(true).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut completion = BrowserCompletion::new(server);
            if saving {
                assert!(completion.begin_save());
            }
            let reply = Arc::get_mut(&mut completion.0).unwrap();
            reply.deadline = Instant::now();
            assert!(!reply.pending());
            assert!(!completion.begin_save());
            completion.finish(Ok(()));

            let mut bytes = Vec::new();
            client.read_to_end(&mut bytes).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                serde_json::json!({ "version": pantry_browser::VERSION, "status": "error", "code": code })
            );
        }
    }

    fn decode_request(mut data: Vec<u8>) -> Option<Request> {
        if data.first() != Some(&0) {
            return serde_json::from_slice(&data).ok();
        }
        let end = 1 + data[1..].iter().position(|b| *b == 0)?;
        if end - 1 > LIMIT {
            return None;
        }
        let mut request: Request = serde_json::from_slice(&data[1..end]).ok()?;
        let pantry_browser::Item::ImageBytes { size, bytes, .. } =
            &mut request.browser_import.as_mut()?.item
        else {
            return None;
        };
        if *size != data.len() - end - 1 || *size == 0 || *size > pantry_core::MAX_IMAGE_BYTES {
            return None;
        }
        data.drain(..=end);
        *bytes = data;
        Some(request)
    }

    fn read_request(stream: &mut UnixStream) -> std::io::Result<Vec<u8>> {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 8192];
        loop {
            let remaining = deadline
                .checked_duration_since(std::time::Instant::now())
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::TimedOut))?;
            stream.set_read_timeout(Some(remaining))?;
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                return Ok(bytes);
            }
            let binary = bytes.first().unwrap_or(&buffer[0]) == &0;
            let limit = if binary {
                LIMIT + pantry_core::MAX_IMAGE_BYTES + 2
            } else {
                LIMIT
            };
            if bytes.len() + count > limit {
                return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
            }
            bytes.extend_from_slice(&buffer[..count]);
        }
    }

    pub struct Owner {
        pub requests: mpsc::Receiver<Request>,
        listener: Option<UnixListener>,
        socket: PathBuf,
        _lock: File,
        stop: Arc<AtomicBool>,
        browser_open: Arc<Mutex<bool>>,
    }

    #[cfg(windows)]
    fn directory() -> Result<PathBuf, String> {
        let mut path = crate::storage::data_home()?;
        let session = pantry_windows::session_id()
            .map_err(|e| e.to_string())?
            .to_string();
        for part in [crate::APP_DIRECTORY, ".runtime", &session] {
            path.push(part);
            crate::storage::private_directory(&path)?;
        }
        Ok(path)
    }

    #[cfg(unix)]
    fn directory() -> Result<PathBuf, String> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or("XDG_RUNTIME_DIR must be set for resident Pantry.")?;
        let runtime = PathBuf::from(runtime);
        let parent = fs::symlink_metadata(&runtime).map_err(|e| e.to_string())?;
        if !parent.is_dir() || parent.permissions().mode() & 0o077 != 0 {
            return Err("XDG_RUNTIME_DIR must be a private directory (mode 0700).".into());
        }
        let path = runtime.join(crate::APP_DIRECTORY);
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.uid() != parent.uid() || meta.permissions().mode() & 0o077 != 0 {
            return Err(
                "Pantry's runtime directory must be private and owned by the session user.".into(),
            );
        }
        Ok(path)
    }

    enum ExchangeError {
        BeforeSend(String),
        AfterSend(String),
        TooLarge,
    }

    fn exchange_reply(
        path: &Path,
        request: &Request,
        reply_timeout: Duration,
    ) -> Result<String, ExchangeError> {
        let before_send = |error: std::io::Error| ExchangeError::BeforeSend(error.to_string());
        let after_send = |error: std::io::Error| ExchangeError::AfterSend(error.to_string());
        let data = serde_json::to_vec(request)
            .map_err(|error| ExchangeError::BeforeSend(error.to_string()))?;
        if data.len() > LIMIT {
            return Err(ExchangeError::TooLarge);
        }
        // Retry only before connecting. A partial write or lost reply is never replayed.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut stream = loop {
            match UnixStream::connect(path) {
                Ok(stream) => break stream,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound
                            | std::io::ErrorKind::ConnectionRefused
                            | std::io::ErrorKind::NetworkDown
                            | std::io::ErrorKind::AddrNotAvailable
                    ) && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => return Err(before_send(e)),
            }
        };
        stream
            .set_read_timeout(Some(reply_timeout))
            .map_err(before_send)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .map_err(before_send)?;
        // A leading NUL marks JSON metadata followed by NUL and raw image
        // bytes. Existing JSON-only messages retain their original size limit.
        if let Some(pantry_browser::Item::ImageBytes { bytes, .. }) =
            request.browser_import.as_ref().map(|i| &i.item)
        {
            stream.write_all(&[0]).map_err(after_send)?;
            stream.write_all(&data).map_err(after_send)?;
            stream.write_all(&[0]).map_err(after_send)?;
            stream.write_all(bytes).map_err(after_send)?;
        } else {
            stream.write_all(&data).map_err(after_send)?;
        }
        stream
            .shutdown(std::net::Shutdown::Write)
            .map_err(after_send)?;
        let mut reply = String::new();
        stream
            .take(256)
            .read_to_string(&mut reply)
            .map_err(after_send)?;
        Ok(reply)
    }

    fn exchange(path: &Path, request: &Request) -> Result<(), String> {
        let reply = exchange_reply(path, request, REPLY_TIMEOUT).map_err(|error| match error {
            ExchangeError::BeforeSend(message) | ExchangeError::AfterSend(message) => message,
            ExchangeError::TooLarge => "CLI import exceeds the 16 MiB IPC limit.".into(),
        })?;
        if reply == request.acknowledgement() {
            Ok(())
        } else if reply.starts_with("OK") {
            Err(
                "Unexpected acknowledgement from Pantry. Check that the daemon and client match."
                    .into(),
            )
        } else {
            Err(format!("Resident Pantry: {reply}"))
        }
    }

    #[test]
    fn settings_command_requires_explicit_protocol_acknowledgement() {
        let request: Request =
            serde_json::from_str(r#"{"operation":"Settings","paths":[],"text":[]}"#)
                .expect("Settings operation must be recognized");
        let root = crate::storage::tests::Directory::new();
        let socket = root.0.join("settings.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let worker = std::thread::spawn(move || {
            for reply in ["OK", "OK settings"] {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = read_request(&mut stream).unwrap();
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        assert!(
            exchange(&socket, &request)
                .unwrap_err()
                .contains("acknowledgement")
        );
        exchange(&socket, &request).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn reload_acknowledgement_waits_for_live_completion_and_reports_deferred_failure() {
        let root = crate::storage::tests::Directory::new();
        let request = Request {
            completion: None,
            operation: Operation::Reload,
            shelf: None,
            theme: None,
            view: None,
            paths: vec![],
            text: vec![],
            browser_import: None,
            image_png: None,
        };
        let mut owner = connect_in(&root.0, "test", request.clone(), false)
            .unwrap()
            .unwrap();
        owner.start(Arc::new(|| {}));
        for outcome in [
            Err("work: damaged settings; applies on next start".to_owned()),
            Ok(()),
        ] {
            let socket = socket_path(&root.0, "test");
            let request = request.clone();
            let client = std::thread::spawn(move || exchange(&socket, &request));
            let queued = owner.requests.recv_timeout(Duration::from_secs(2)).unwrap();
            let completion = queued
                .completion
                .expect("Reload was acknowledged without a completion channel");
            completion.send(outcome.clone()).unwrap();
            let result = client.join().unwrap();
            assert_eq!(result.is_ok(), outcome.is_ok());
            if outcome.is_err() {
                assert!(result.unwrap_err().contains("work"));
            }
        }
    }

    #[test]
    fn closing_browser_admission_allows_pending_saves_to_finish() {
        let root = crate::storage::tests::Directory::new();
        let request: Request = serde_json::from_str(
            r#"{"operation":"SaveBrowserItem","paths":[],"text":[],
                "browser_import":{"item":{"kind":"text","text":"hello"}}}"#,
        )
        .unwrap();
        let mut owner = connect_in(&root.0, DAEMON_NAME, request.clone(), false)
            .unwrap()
            .unwrap();
        owner.start(Arc::new(|| {}));
        let socket = root.0.join(format!("{DAEMON_NAME}.sock"));
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| exchange_reply(&socket, &request, REPLY_TIMEOUT));
            let accepted = owner.requests.recv_timeout(Duration::from_secs(2)).unwrap();
            owner.close_browser_imports();
            assert_eq!(
                exchange_reply(&socket, &request, REPLY_TIMEOUT)
                    .ok()
                    .as_deref(),
                Some(BROWSER_CLOSING)
            );
            let completion = accepted.browser_completion().unwrap();
            assert!(completion.begin_save());
            completion.finish(Ok(()));
            let reply = pending.join().unwrap().ok().unwrap();
            assert!(matches!(
                serde_json::from_str::<Reply>(&reply),
                Ok(Reply::Saved {
                    version: pantry_browser::VERSION
                })
            ));
            assert!(owner.requests.try_recv().is_err());
        });
    }

    #[test]
    fn theme_changes_require_a_matching_acknowledgement() {
        let root = crate::storage::tests::Directory::new();
        let path = root.0.join("resident.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            for reply in ["OK", "OK theme", "OK"] {
                let (mut stream, _) = listener.accept().unwrap();
                let bytes = read_request(&mut stream).unwrap();
                let request: Request = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(request.operation, Operation::Background);
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        let mut request = Request {
            completion: None,
            operation: Operation::Background,
            shelf: None,
            paths: vec![],
            text: vec![],
            browser_import: None,
            image_png: None,
            theme: Some(pantry_ui::Theme::Nord),
            view: None,
        };
        assert!(
            exchange(&path, &request)
                .unwrap_err()
                .contains("acknowledgement")
        );
        exchange(&path, &request).unwrap();
        request.theme = None;
        exchange(&path, &request).unwrap();
        server.join().unwrap();
    }

    /// Acquiring the lock precedes stale-socket cleanup, so simultaneous launches
    /// can never unlink a live owner's endpoint or create two owners.
    pub fn connect(name: &str, request: Request, replace: bool) -> Result<Option<Owner>, String> {
        super::validate_name(name)?;
        let dir = directory()?;
        connect_in(&dir, name, request, replace)
    }

    pub fn connect_daemon(request: Request, replace: bool) -> Result<Option<Owner>, String> {
        connect_in(&directory()?, DAEMON_NAME, request, replace)
    }

    pub fn send_daemon(request: &Request) -> Result<(), String> {
        exchange(&directory()?.join(format!("{DAEMON_NAME}.sock")), request)
    }

    pub fn send_browser(request: &Request) -> Result<Reply, Code> {
        let path = directory()
            .map_err(|_| Code::Unavailable)?
            .join(format!("{DAEMON_NAME}.sock"));
        match exchange_reply(&path, request, BROWSER_REPLY_TIMEOUT).as_deref() {
            Ok(QUEUE_FULL) => Err(Code::Busy),
            Ok(BROWSER_CLOSING) => Err(Code::Cancelled),
            Ok(BROWSER_UNAVAILABLE) => Err(Code::Unavailable),
            Ok("Invalid or oversized request") => Err(Code::IncompatibleVersion),
            Ok(reply) => match serde_json::from_str(reply) {
                Ok(
                    reply @ Reply::Saved {
                        version: pantry_browser::VERSION,
                    },
                ) => Ok(reply),
                Ok(Reply::Error {
                    version: pantry_browser::VERSION,
                    code,
                }) => Err(code),
                _ => Err(Code::UncertainResult),
            },
            Err(ExchangeError::AfterSend(_)) => Err(Code::UncertainResult),
            Err(ExchangeError::BeforeSend(_)) => Err(Code::Unavailable),
            Err(ExchangeError::TooLarge) => Err(Code::TooLarge),
        }
    }

    pub fn daemon_running() -> Result<bool, String> {
        let path = directory()?.join(format!("{DAEMON_NAME}.lock"));
        let Ok(lock) = OpenOptions::new().read(true).write(true).open(path) else {
            return Ok(false);
        };
        Ok(matches!(
            lock.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ))
    }

    fn socket_path(dir: &Path, name: &str) -> PathBuf {
        // AF_UNIX has a short path limit. Keep the original display spelling
        // on the lock file and use a fixed-size endpoint per Windows shelf.
        #[cfg(windows)]
        if name != DAEMON_NAME {
            let key = name.bytes().fold(0xcbf29ce484222325_u64, |h, c| {
                (h ^ u64::from(c.to_ascii_lowercase())).wrapping_mul(0x100000001b3)
            });
            return dir.join(format!("{key:016x}.sock"));
        }
        dir.join(format!("{name}.sock"))
    }

    fn connect_in(
        dir: &Path,
        name: &str,
        request: Request,
        replace: bool,
    ) -> Result<Option<Owner>, String> {
        let socket = socket_path(dir, name);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(format!("{name}.lock")))
            .map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut quit_sent = false;
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if replace => {
                    if !quit_sent {
                        exchange(
                            &socket,
                            &Request {
                                completion: None,
                                operation: Operation::Quit,
                                shelf: None,
                                theme: None,
                                view: None,
                                paths: Vec::new(),
                                text: Vec::new(),
                                browser_import: None,
                                image_png: None,
                            },
                        )?;
                        quit_sent = true;
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(format!(
                            "Previous Pantry resident '{name}' did not exit during replacement."
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    // The shared daemon cannot confirm an import forwarded to
                    // an independently running shelf.
                    if request.browser_completion().is_none() {
                        exchange(&socket, &request)?;
                    }
                    return Ok(None);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        if matches!(request.operation, Operation::Hide | Operation::Quit) {
            return Ok(None);
        }
        if fs::symlink_metadata(&socket).is_ok() {
            fs::remove_file(&socket).map_err(|e| e.to_string())?;
        }
        let listener = UnixListener::bind(&socket).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        let (_, requests) = mpsc::sync_channel(1);
        Ok(Some(Owner {
            requests,
            listener: Some(listener),
            socket,
            _lock: lock,
            stop: Arc::new(AtomicBool::new(false)),
            browser_open: Arc::new(Mutex::new(true)),
        }))
    }

    #[test]
    fn managed_replacement_waits_for_the_previous_owner_to_release_its_lock() {
        let root = crate::storage::tests::Directory::new();
        let old_lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.0.join("main.lock"))
            .unwrap();
        old_lock.try_lock().unwrap();
        let listener = UnixListener::bind(socket_path(&root.0, "main")).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request: Request =
                serde_json::from_slice(&read_request(&mut stream).unwrap()).unwrap();
            assert_eq!(request.operation, Operation::Quit);
            stream.write_all(b"OK").unwrap();
            drop(old_lock);
        });
        let owner = connect_in(
            &root.0,
            "main",
            Request {
                completion: None,
                operation: Operation::Background,
                shelf: None,
                theme: None,
                view: None,
                paths: Vec::new(),
                text: Vec::new(),
                browser_import: None,
                image_png: None,
            },
            true,
        )
        .unwrap()
        .expect("replacement must take ownership instead of exiting successfully");
        server.join().unwrap();
        drop(owner);
    }

    impl Owner {
        pub fn close_browser_imports(&self) {
            *self.browser_open.lock().unwrap() = false;
        }

        pub fn start(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
            let listener = self
                .listener
                .take()
                .expect("resident listener started once");
            let (tx, rx) = mpsc::sync_channel(8);
            self.requests = rx;
            let stop = self.stop.clone();
            let browser_open = self.browser_open.clone();
            let daemon = self
                .socket
                .file_stem()
                .is_some_and(|name| name == DAEMON_NAME);
            std::thread::Builder::new()
                .name("pantry-control".into())
                .spawn(move || {
                    let mut browser_pending: Vec<Weak<BrowserReply>> = Vec::new();
                    while !stop.load(Ordering::Relaxed) {
                        let (mut stream, _) = match listener.accept() {
                            Ok(client) => client,
                            Err(_) => break,
                        };
                        browser_pending.retain(|reply| reply.upgrade().is_some_and(|reply| reply.pending()));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let request = read_request(&mut stream)
                            .ok()
                            .and_then(decode_request);
                        let reply = if let Some(mut request) = request {
                            let accepted = request.acknowledgement();
                            let admission = (request.operation == Operation::BrowserImport)
                                .then(|| browser_open.lock().unwrap());
                            let completion = if request.operation == Operation::Reload {
                                let (tx, rx) = mpsc::channel();
                                request.completion = Some(tx);
                                Some(rx)
                            } else { None };
                            if admission.as_ref().is_some_and(|open| !**open) {
                                BROWSER_CLOSING.into()
                            } else if request.operation == Operation::BrowserImport {
                                let Some(import) = request.browser_import.as_mut() else {
                                    let _ = stream.write_all(b"Invalid or oversized request");
                                    continue;
                                };
                                if !daemon {
                                    BROWSER_UNAVAILABLE.into()
                                } else if browser_pending.len() >= MAX_BROWSER_COMPLETIONS {
                                    QUEUE_FULL.into()
                                } else if stream.set_nonblocking(true).is_err() {
                                    BROWSER_UNAVAILABLE.into()
                                } else {
                                    let completion = BrowserCompletion::new(stream);
                                    import.completion = Some(completion.clone());
                                    match tx.try_send(request) {
                                        Ok(()) => {
                                            browser_pending.push(Arc::downgrade(&completion.0));
                                            wake();
                                        }
                                        Err(mpsc::TrySendError::Full(_)) => completion.finish(Err(Code::Busy)),
                                        Err(mpsc::TrySendError::Disconnected(_)) => completion.finish(Err(Code::Cancelled)),
                                    }
                                    continue;
                                }
                            } else if tx.try_send(request).is_ok() {
                                wake();
                                match completion {
                                    Some(completion) => match completion.recv_timeout(Duration::from_secs(1)) {
                                        Ok(Ok(())) => accepted.to_owned(),
                                        Ok(Err(error)) => format!("Live update deferred: {error}"),
                                        Err(_) => "Live update is still pending; saved settings apply when the shelf next starts if it cannot reload.".into(),
                                    },
                                    None => accepted.to_owned(),
                                }
                            } else {
                                QUEUE_FULL.into()
                            }
                        } else {
                            "Invalid or oversized request".into()
                        };
                        let _ = stream.write_all(reply.as_bytes());
                    }
                })
                .expect("could not start the resident control worker");
        }
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let _ = UnixStream::connect(&self.socket);
            let _ = fs::remove_file(&self.socket);
        }
    }
    pub fn list() -> Result<Vec<String>, String> {
        let dir = directory()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().is_none_or(|extension| extension != "lock") {
                continue;
            }
            let Some(name) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|name| super::validate_name(name).is_ok())
            else {
                continue;
            };
            let lock_path = path.clone();
            if !fs::symlink_metadata(&lock_path).is_ok_and(|metadata| metadata.is_file()) {
                continue;
            }
            let Ok(socket) = fs::symlink_metadata(socket_path(&dir, name)) else {
                continue;
            };
            #[cfg(unix)]
            if !socket.file_type().is_socket() {
                continue;
            }
            #[cfg(windows)]
            if socket.is_dir() {
                continue;
            }
            let Ok(lock) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
                continue;
            };
            if matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }
}

pub fn validate_name(name: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        // Windows defaults to case-insensitive file names. Do not allow
        // aliases of the protected shelf to be edited as disposable shelves.
        if name.eq_ignore_ascii_case("Main Shelf") && name != "Main Shelf" {
            return Err("Use the exact name Main Shelf on Windows.".into());
        }
        if name.eq_ignore_ascii_case("NativeMessagingHosts") {
            return Err("This name is reserved for browser integration on Windows.".into());
        }
        let upper = name.to_ascii_uppercase();
        if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || matches!(
                upper.as_bytes(),
                [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
            )
        {
            return Err("This shelf name is reserved by Windows.".into());
        }
    }
    if name.is_empty()
        || name.len() > 48
        || name.starts_with(' ')
        || name.ends_with(' ')
        || name.as_bytes().windows(2).any(|pair| pair == b"  ")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b' ')
    {
        return Err(
            "Shelf names must contain 1–48 letters, digits, hyphens, or underscores, separated by single spaces.".into(),
        );
    }
    Ok(())
}

pub use local::{
    BrowserCompletion, Owner, connect, connect_daemon, daemon_running, list, send_browser,
    send_daemon,
};

#[cfg(test)]
mod tests {
    #[test]
    fn omitting_the_theme_keeps_the_current_choice_and_unknown_themes_are_rejected() {
        let show: super::Request =
            serde_json::from_str(r#"{"operation":"Show","paths":[],"text":[]}"#).unwrap();
        assert!(show.theme.is_none());
        let themed: super::Request = serde_json::from_str(
            r#"{"operation":"Background","paths":[],"text":[],"theme":"dracula"}"#,
        )
        .unwrap();
        assert_eq!(themed.theme, Some(pantry_ui::Theme::Dracula));
        assert!(
            serde_json::from_str::<super::Request>(
                r#"{"operation":"Show","paths":[],"text":[],"theme":"../other"}"#
            )
            .is_err()
        );
    }
    #[cfg(unix)]
    #[test]
    fn ipc_preserves_non_utf8_unix_paths() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let request = super::Request {
            completion: None,
            operation: super::Operation::Show,
            shelf: None,
            theme: None,
            view: None,
            paths: vec![super::PathBuf::from(OsString::from_vec(
                b"/tmp/file-\xff".to_vec(),
            ))],
            text: Vec::new(),
            browser_import: None,
            image_png: None,
        };
        let encoded = serde_json::to_vec(&request).unwrap();
        let decoded: super::Request = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.paths, request.paths);
    }
    #[cfg(windows)]
    #[test]
    fn windows_rejects_device_names_and_aliases_of_the_main_shelf() {
        for name in [
            "main shelf",
            "MAIN SHELF",
            "Com1",
            "lpt9",
            "nul",
            "AUX",
            "con",
        ] {
            assert!(super::validate_name(name).is_err());
        }
        assert!(super::validate_name("Main Shelf").is_ok());
    }

    #[test]
    fn names_cannot_escape_the_runtime_directory() {
        for name in [
            "",
            "../other",
            "/tmp/test",
            "name.sock",
            "a/b",
            " white",
            "white ",
            "white  space",
            "white\nspace",
            "white;space",
            "white' space",
        ] {
            assert!(super::validate_name(name).is_err());
        }
        assert!(super::validate_name("work-2_notes").is_ok());
        assert!(super::validate_name("Main Shelf").is_ok());
        assert!(super::validate_name(&"x".repeat(49)).is_err());
    }
}

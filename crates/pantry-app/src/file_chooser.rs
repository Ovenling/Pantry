//! Cancellable native replacement-file selection, outside the UI thread.

use std::{
    cell::Cell,
    path::PathBuf,
    sync::{Arc, mpsc},
};

#[cfg(target_os = "linux")]
use std::{
    collections::HashMap,
    future::Future,
    io::Write,
    os::unix::{ffi::OsStrExt, net::UnixStream},
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
const SETUP_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(target_os = "linux")]
const DESKTOP: &str = "org.freedesktop.portal.Desktop";
#[cfg(target_os = "linux")]
const PATH: &str = "/org/freedesktop/portal/desktop";
#[cfg(target_os = "linux")]
const REQUEST: &str = "org.freedesktop.portal.Request";

#[cfg(any(target_os = "linux", windows))]
pub struct FileChooser {
    receiver: mpsc::Receiver<Result<Option<PathBuf>, String>>,
    #[cfg(target_os = "linux")]
    stop: UnixStream,
    #[cfg(windows)]
    _cancel: pantry_windows::dialog::Cancel,
    delivered: Cell<bool>,
}

#[cfg(target_os = "linux")]
impl FileChooser {
    pub fn start(directory: bool, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        Self::start_at(directory, wake, None)
    }

    fn start_at(
        directory: bool,
        wake: Arc<dyn Fn() + Send + Sync>,
        address: Option<String>,
    ) -> Result<Self, String> {
        let (stop, reader) = UnixStream::pair().map_err(portal_error)?;
        let cancel = async_io::Async::new(reader).map_err(portal_error)?;
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("pantry-file-chooser".into())
            .spawn(move || {
                let result = futures_lite::future::block_on(choose(directory, address, &cancel));
                if sender.send(result).is_ok() {
                    wake();
                }
            })
            .map_err(portal_error)?;
        Ok(Self {
            receiver,
            stop,
            delivered: Cell::new(false),
        })
    }
}

#[cfg(windows)]
impl FileChooser {
    pub fn start(directory: bool, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let cancel = pantry_windows::dialog::start(directory, move |result| {
            if sender.send(result).is_ok() {
                wake();
            }
        })?;
        Ok(Self {
            receiver,
            _cancel: cancel,
            delivered: Cell::new(false),
        })
    }
}

#[cfg(any(target_os = "linux", windows))]
impl FileChooser {
    pub fn poll(&self) -> Option<Result<Option<PathBuf>, String>> {
        if self.delivered.get() {
            return None;
        }
        let result = match self.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("The native file chooser stopped without a result.".into())
            }
        };
        self.delivered.set(true);
        Some(result)
    }
}

#[cfg(target_os = "linux")]
impl Drop for FileChooser {
    fn drop(&mut self) {
        let _ = self.stop.write_all(&[1]);
    }
}

#[cfg(target_os = "linux")]
fn portal_error(error: impl std::fmt::Display) -> String {
    format!("Native file chooser: {error}")
}

/// Setup has one shared deadline; the user's interaction has no time limit.
#[cfg(target_os = "linux")]
async fn during_setup<T>(
    future: impl Future<Output = Result<T, String>>,
    cancel: &async_io::Async<UnixStream>,
    deadline: Instant,
) -> Result<Option<T>, String> {
    futures_lite::future::or(
        async {
            cancel.readable().await.map_err(portal_error)?;
            Ok(None)
        },
        futures_lite::future::or(async { future.await.map(Some) }, async {
            async_io::Timer::at(deadline).await;
            Err("Native file chooser setup timed out.".into())
        }),
    )
    .await
}

#[cfg(target_os = "linux")]
async fn close_request(request: &zbus::Proxy<'_>) {
    // Close has no Response signal. Never hold up cancellation on an unresponsive portal.
    futures_lite::future::or(
        async {
            let _ = request.call_noreply("Close", &()).await;
        },
        async {
            async_io::Timer::after(Duration::from_millis(500)).await;
        },
    )
    .await;
}

#[cfg(target_os = "linux")]
async fn choose(
    directory: bool,
    address: Option<String>,
    cancel: &async_io::Async<UnixStream>,
) -> Result<Option<PathBuf>, String> {
    use futures_lite::StreamExt;
    use zbus::zvariant::{OwnedObjectPath, Value};

    let deadline = Instant::now() + SETUP_TIMEOUT;
    let Some(connection) = during_setup(
        async {
            let builder = match address.as_deref() {
                Some(address) => zbus::connection::Builder::address(address),
                None => zbus::connection::Builder::session(),
            }
            .map_err(portal_error)?;
            builder
                .method_timeout(SETUP_TIMEOUT)
                .build()
                .await
                .map_err(portal_error)
        },
        cancel,
        deadline,
    )
    .await?
    else {
        return Ok(None);
    };
    let token = format!("pantry_{}", uuid::Uuid::new_v4().simple());
    let sender = connection
        .unique_name()
        .ok_or("The file chooser connection has no bus name.")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let expected = format!("{PATH}/request/{sender}/{token}");

    let Some((portal, request, mut responses, mut owners)) = during_setup(
        async {
            // Activate before subscribing: zbus resolves the sender's unique name for signals.
            let bus = zbus::fdo::DBusProxy::new(&connection)
                .await
                .map_err(portal_error)?;
            if !bus
                .name_has_owner(DESKTOP.try_into().map_err(portal_error)?)
                .await
                .map_err(portal_error)?
            {
                bus.start_service_by_name(DESKTOP.try_into().map_err(portal_error)?, 0)
                    .await
                    .map_err(portal_error)?;
            }
            let portal = zbus::Proxy::new(
                &connection,
                DESKTOP,
                PATH,
                "org.freedesktop.portal.FileChooser",
            )
            .await
            .map_err(portal_error)?;
            let request = zbus::Proxy::new(&connection, DESKTOP, expected.as_str(), REQUEST)
                .await
                .map_err(portal_error)?;
            // Subscribe before OpenFile so an immediate Response cannot be lost.
            let responses = request
                .receive_signal("Response")
                .await
                .map_err(portal_error)?;
            let owners = request
                .receive_owner_changed()
                .await
                .map_err(portal_error)?;
            Ok((portal, request, responses, owners))
        },
        cancel,
        deadline,
    )
    .await?
    else {
        return Ok(None);
    };

    let options = HashMap::from([
        ("handle_token", Value::from(token.as_str())),
        ("directory", Value::from(directory)),
        ("multiple", Value::from(false)),
    ]);
    let opened = during_setup(
        async {
            portal
                .call::<_, _, OwnedObjectPath>("OpenFile", &("", "Locate replacement", options))
                .await
                .map_err(portal_error)
        },
        cancel,
        deadline,
    )
    .await;
    let handle = match opened {
        Ok(Some(handle)) => handle,
        Ok(None) => {
            close_request(&request).await;
            return Ok(None);
        }
        Err(error) => {
            close_request(&request).await;
            return Err(error);
        }
    };
    if handle.as_str() != expected {
        close_request(&request).await;
        return Err("The native file chooser returned an unexpected request handle.".into());
    }
    let result = futures_lite::future::or(
        async {
            cancel.readable().await.map_err(portal_error)?;
            Ok(None)
        },
        futures_lite::future::or(
            async {
                let signal = responses
                    .next()
                    .await
                    .ok_or("The native file chooser closed without a response.")?;
                let (code, results) = signal.body().deserialize().map_err(portal_error)?;
                selection(code, results)
            },
            async {
                let _ = owners.next().await;
                Err(
                    "The native file chooser service stopped before selecting a replacement."
                        .into(),
                )
            },
        ),
    )
    .await;
    if !matches!(result, Ok(Some(_))) {
        close_request(&request).await;
    }
    result
}

#[cfg(target_os = "linux")]
fn selection(
    code: u32,
    mut results: HashMap<String, zbus::zvariant::OwnedValue>,
) -> Result<Option<PathBuf>, String> {
    match code {
        1 => return Ok(None),
        0 => {}
        _ => {
            return Err(format!(
                "The native file chooser could not select a replacement (response {code})."
            ));
        }
    }
    let uris = results
        .remove("uris")
        .ok_or("The native file chooser returned no selected file.")?;
    let uris = Vec::<String>::try_from(uris).map_err(portal_error)?;
    if uris.len() != 1 {
        return Err("Choose exactly one replacement file or folder.".into());
    }
    let uri = url::Url::parse(&uris[0]).map_err(portal_error)?;
    if uri.scheme() != "file" || uri.query().is_some() || uri.fragment().is_some() {
        return Err("The native file chooser must return a local file or folder.".into());
    }
    let path = uri
        .to_file_path()
        .map_err(|_| "The native file chooser returned a nonlocal file URI.")?;
    if path.as_os_str().as_bytes().contains(&0) {
        return Err("The native file chooser returned an invalid file path.".into());
    }
    Ok(Some(path))
}

#[cfg(not(any(target_os = "linux", windows)))]
pub struct FileChooser;

#[cfg(not(any(target_os = "linux", windows)))]
impl FileChooser {
    pub fn start(_: bool, _: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        Err("A native file chooser is unavailable on this platform.".into())
    }

    pub fn poll(&self) -> Option<Result<Option<PathBuf>, String>> {
        None
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    const DESKTOP: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";
    const REQUEST: &str = "org.freedesktop.portal.Request";

    struct Bus(Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[derive(Clone)]
    enum Reply {
        Response(u32, Option<Vec<String>>),
        Pending,
        Stalled,
        WrongHandle,
        Error,
    }

    struct Opened {
        parent: String,
        title: String,
        directory: bool,
        multiple: bool,
    }

    struct Portal {
        reply: Reply,
        opened: mpsc::Sender<Opened>,
        closed: mpsc::Sender<()>,
    }

    #[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
    impl Portal {
        async fn open_file(
            &self,
            parent: &str,
            title: &str,
            mut options: HashMap<String, OwnedValue>,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(connection)] connection: &zbus::Connection,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            let invalid =
                |error: zbus::zvariant::Error| zbus::fdo::Error::InvalidArgs(error.to_string());
            let token = String::try_from(
                options
                    .remove("handle_token")
                    .ok_or_else(|| zbus::fdo::Error::InvalidArgs("missing handle token".into()))?,
            )
            .map_err(invalid)?;
            let directory =
                bool::try_from(options.remove("directory").ok_or_else(|| {
                    zbus::fdo::Error::InvalidArgs("missing directory option".into())
                })?)
                .map_err(invalid)?;
            let multiple =
                bool::try_from(options.remove("multiple").ok_or_else(|| {
                    zbus::fdo::Error::InvalidArgs("missing multiple option".into())
                })?)
                .map_err(invalid)?;
            let sender = header.sender().unwrap();
            let path = OwnedObjectPath::try_from(format!(
                "{PATH}/request/{}/{}",
                sender.as_str().trim_start_matches(':').replace('.', "_"),
                token
            ))
            .map_err(invalid)?;
            connection
                .object_server()
                .at(path.clone(), Request(self.closed.clone()))
                .await?;
            self.opened
                .send(Opened {
                    parent: parent.into(),
                    title: title.into(),
                    directory,
                    multiple,
                })
                .unwrap();
            match &self.reply {
                Reply::Response(code, uris) => {
                    let mut results = HashMap::<String, OwnedValue>::new();
                    if let Some(uris) = uris {
                        results.insert(
                            "uris".into(),
                            Value::from(uris.clone()).try_to_owned().unwrap(),
                        );
                    }
                    // Deliberately emit before replying to OpenFile: late subscriptions lose it.
                    connection
                        .emit_signal(
                            Some(sender.as_str()),
                            path.as_str(),
                            REQUEST,
                            "Response",
                            &(*code, results),
                        )
                        .await?;
                }
                Reply::Pending => {}
                Reply::Stalled => {
                    async_io::Timer::after(Duration::from_secs(30)).await;
                }
                Reply::WrongHandle => {
                    return Ok(OwnedObjectPath::try_from(
                        "/org/freedesktop/portal/desktop/request/wrong/token",
                    )
                    .unwrap());
                }
                Reply::Error => {
                    return Err(zbus::fdo::Error::Failed(
                        "test portal could not open a dialog".into(),
                    ));
                }
            }
            Ok(path)
        }
    }

    struct Request(mpsc::Sender<()>);
    #[zbus::interface(name = "org.freedesktop.portal.Request")]
    impl Request {
        fn close(&self) {
            let _ = self.0.send(());
        }
    }

    struct Fixture {
        _directory: crate::storage::tests::Directory,
        _bus: Bus,
        _connection: zbus::Connection,
        address: String,
        opened: mpsc::Receiver<Opened>,
        closed: mpsc::Receiver<()>,
    }

    impl Fixture {
        fn new(reply: Reply) -> Self {
            let directory = crate::storage::tests::Directory::new();
            let config = directory.0.join("bus.conf");
            std::fs::write(&config, format!("<busconfig><type>session</type><listen>unix:path={}</listen><auth>EXTERNAL</auth><policy context=\"default\"><allow own=\"*\"/><allow send_destination=\"*\"/><allow receive_sender=\"*\"/></policy></busconfig>", directory.0.join("bus").display())).unwrap();
            let mut child = Command::new("dbus-daemon")
                .args(["--nofork", "--print-address=1"])
                .arg(format!("--config-file={}", config.display()))
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let mut address = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            let address = address.trim().to_owned();
            assert!(!address.is_empty(), "private bus did not start");
            let (opened, receive_opened) = mpsc::channel();
            let (closed, receive_closed) = mpsc::channel();
            let connection = futures_lite::future::block_on(async {
                zbus::connection::Builder::address(address.as_str())
                    .unwrap()
                    .name(DESKTOP)
                    .unwrap()
                    .serve_at(
                        PATH,
                        Portal {
                            reply,
                            opened,
                            closed,
                        },
                    )
                    .unwrap()
                    .build()
                    .await
                    .unwrap()
            });
            Self {
                _directory: directory,
                _bus: Bus(child),
                _connection: connection,
                address,
                opened: receive_opened,
                closed: receive_closed,
            }
        }

        fn start(&self, directory: bool) -> (FileChooser, mpsc::Receiver<()>) {
            let (wake, woken) = mpsc::channel();
            let chooser = FileChooser::start_at(
                directory,
                Arc::new(move || {
                    let _ = wake.send(());
                }),
                Some(self.address.clone()),
            )
            .unwrap();
            (chooser, woken)
        }
    }

    fn result(chooser: &FileChooser) -> Result<Option<PathBuf>, String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = chooser.poll() {
                return result;
            }
            assert!(Instant::now() < deadline, "file chooser did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn immediate_portal_response_returns_local_path_and_preserves_folder_mode() {
        for directory in [false, true] {
            let fixture = Fixture::new(Reply::Response(
                0,
                Some(vec!["file:///tmp/r%C3%A9sum%C3%A9%20replacement".into()]),
            ));
            let (chooser, woken) = fixture.start(directory);
            assert_eq!(
                result(&chooser).unwrap(),
                Some(PathBuf::from("/tmp/résumé replacement"))
            );
            woken.recv_timeout(Duration::from_secs(1)).unwrap();
            let opened = fixture.opened.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(opened.parent, "");
            assert_eq!(opened.title, "Locate replacement");
            assert_eq!(opened.directory, directory);
            assert!(!opened.multiple);
        }
    }

    #[test]
    fn portal_user_cancel_returns_no_replacement() {
        let fixture = Fixture::new(Reply::Response(1, None));
        let (chooser, _) = fixture.start(false);
        assert_eq!(result(&chooser).unwrap(), None);
    }

    #[test]
    fn dropping_a_pending_file_chooser_closes_its_portal_request() {
        for reply in [Reply::Pending, Reply::Stalled] {
            let fixture = Fixture::new(reply);
            let (chooser, _) = fixture.start(true);
            fixture.opened.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(chooser.poll().is_none());
            drop(chooser);
            fixture
                .closed
                .recv_timeout(Duration::from_secs(3))
                .expect("Drop did not close the native request");
        }
    }

    #[test]
    fn a_stalled_open_file_call_times_out_and_closes_the_request() {
        let fixture = Fixture::new(Reply::Stalled);
        let started = Instant::now();
        let (chooser, _) = fixture.start(false);
        let error = result(&chooser).unwrap_err();
        assert!(error.contains("timed out"), "unexpected error: {error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        fixture
            .closed
            .recv_timeout(Duration::from_secs(1))
            .expect("timeout left the portal dialog open");
    }

    #[test]
    fn disappearing_portal_reports_an_error_instead_of_leaving_a_pending_dialog() {
        let fixture = Fixture::new(Reply::Pending);
        let (chooser, _) = fixture.start(false);
        fixture.opened.recv_timeout(Duration::from_secs(3)).unwrap();
        futures_lite::future::block_on(fixture._connection.release_name(DESKTOP)).unwrap();
        assert!(result(&chooser).is_err());
    }

    #[test]
    fn invalid_or_nonlocal_portal_results_are_reported_as_errors() {
        for reply in [
            Reply::Response(2, None),
            Reply::Response(0, None),
            Reply::Response(0, Some(vec![])),
            Reply::Response(
                0,
                Some(vec!["file:///tmp/one".into(), "file:///tmp/two".into()]),
            ),
            Reply::Response(0, Some(vec!["https://example.com/file".into()])),
            Reply::Response(0, Some(vec!["file://remote/tmp/file".into()])),
            Reply::Response(0, Some(vec!["file:///tmp/file?query=1".into()])),
            Reply::Response(0, Some(vec!["file:///tmp/file#fragment".into()])),
            Reply::Response(0, Some(vec!["file:///tmp/%00".into()])),
            Reply::WrongHandle,
            Reply::Error,
        ] {
            let fixture = Fixture::new(reply);
            let (chooser, _) = fixture.start(false);
            assert!(
                result(&chooser).is_err(),
                "invalid portal response became a replacement path"
            );
            fixture
                .opened
                .try_recv()
                .expect("error occurred before the portal response was exercised");
        }
    }
}

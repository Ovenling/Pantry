//! Error reporting independent of the renderer, clipboard worker and save worker.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

const DELIVERY_TIMEOUT: Duration = Duration::from_secs(2);
const REPEAT_WINDOW: Duration = Duration::from_secs(5);
const BURST_WINDOW: Duration = Duration::from_secs(10);
const MAX_BURST: usize = 4;
const MAX_DETAIL: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Transfer,
    DownloadImage,
    RollingPin,
    Import,
    Save,
    Storage,
    Startup,
}
impl Problem {
    fn title(self) -> &'static str {
        match self {
            Self::Transfer => "Transfer failed",
            Self::DownloadImage => "Couldn’t use linked image",
            Self::RollingPin => "Couldn’t pin image",
            Self::Import => "Couldn’t add items",
            Self::Save => "Couldn’t save changes",
            Self::Storage => "Storage needs attention",
            Self::Startup => "Couldn’t open Pantry",
        }
    }
    fn advice(self, detail: &str) -> &'static str {
        if detail.contains("queued")
            || detail.contains("queue overflowed")
            || detail.contains("concurrency limit")
        {
            return "Wait for the current transfers and saves to finish, then retry.";
        }
        if matches!(self, Self::Transfer | Self::Import) {
            let lower = detail.to_lowercase();
            if lower.contains("no such file") || lower.contains("not found") {
                return "The original file may have moved or been deleted. Restore it, or add it from its new location.";
            }
            if lower.contains("permission denied") {
                return "Check that you can read the original file, then retry.";
            }
        }
        match self {
            Self::DownloadImage => {
                "Check that the link opens a PNG, JPEG, WebP, JPEG XL, or AVIF image."
            }
            Self::RollingPin => {
                "Check that Rolling Pin is installed and available as rolling-pin on PATH, then retry."
            }
            Self::Save => {
                "Check free disk space and permissions in Pantry’s data directory, then retry."
            }
            Self::Storage => "Check free disk space and permissions in Pantry’s data directory.",
            Self::Import => "Try text, a CSS color, a PNG image, or a local file or folder.",
            Self::Startup => "Check the reported path or desktop service and try again.",
            Self::Transfer if detail.contains("clipboard") || detail.contains("Clipboard") => {
                "Copy the item in its source application, then try pasting again."
            }
            Self::Transfer => {
                "Try copying in the source application and pasting into the destination."
            }
        }
    }
}

#[derive(Default)]
struct Gate(VecDeque<(Problem, String, Instant)>);
impl Gate {
    fn admit(&mut self, problem: Problem, detail: &str, now: Instant) -> bool {
        self.0
            .retain(|(_, _, at)| now.duration_since(*at) < BURST_WINDOW);
        if self.0.len() == MAX_BURST
            || self.0.iter().any(|(p, d, at)| {
                *p == problem && d == detail && now.duration_since(*at) < REPEAT_WINDOW
            })
        {
            return false;
        }
        self.0.push_back((problem, detail.into(), now));
        true
    }
}

struct Notice {
    summary: String,
    body: String,
    created: Instant,
}
enum Message {
    Notice(Notice),
    Flush(mpsc::SyncSender<()>),
    Wake,
}

/// Default is deliberately silent; unit tests and unsupported platforms need no desktop bus.
#[derive(Clone, Default)]
pub struct Notifier {
    sender: Option<mpsc::SyncSender<Message>>,
    gate: Arc<Mutex<Gate>>,
    pantry: Arc<str>,
}
impl Notifier {
    pub fn report(&self, problem: Problem, detail: impl AsRef<str>) {
        let detail = detail.as_ref();
        // Retain every diagnostic even when a popup is suppressed. Never include payloads.
        eprintln!("pantry: {detail}");
        // Shutdown cancellation is an expected lifecycle event, not a failed user action.
        if detail.contains("cancelled during shutdown") {
            return;
        }
        let Some(sender) = &self.sender else { return };
        let detail = plain(detail, MAX_DETAIL);
        let now = Instant::now();
        let mut gate = self.gate.lock().unwrap();
        if !gate.admit(problem, &detail, now) {
            return;
        }
        let notice = Notice {
            summary: format!("Pantry · {} — {}", self.pantry, problem.title()),
            body: format!("{detail}\n\n{}", problem.advice(&detail)),
            created: now,
        };
        // A slow desktop must never hold up a transfer, a save, or an egui frame.
        if sender.try_send(Message::Notice(notice)).is_err() {
            gate.0.pop_back();
        }
    }

    pub fn native_failure(&self) -> pantry_platform::FailureHandler {
        let notifier = self.clone();
        Arc::new(move |error| notifier.report(Problem::Transfer, error))
    }
}

pub struct Notifications {
    pub notifier: Notifier,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Notifications {
    pub fn start(pantry: &str) -> Self {
        let (sender, receiver) = mpsc::sync_channel(8);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = std::thread::Builder::new()
            .name("pantry-notifications".into())
            .spawn(move || {
                while let Ok(message) = receiver.recv() {
                    if stopping.load(Ordering::Relaxed) {
                        break;
                    }
                    match message {
                        Message::Notice(notice) if notice.created.elapsed() < BURST_WINDOW => {
                            if let Err(error) = deliver(&notice) {
                                // No recursive notification when the notification service fails.
                                eprintln!("pantry: Desktop notification unavailable: {error}");
                            }
                        }
                        Message::Flush(reply) => {
                            let _ = reply.try_send(());
                        }
                        _ => {}
                    }
                }
            });
        let worker = match worker {
            Ok(worker) => Some(worker),
            Err(error) => {
                eprintln!("pantry: Cannot start desktop notification worker: {error}");
                None
            }
        };
        Self {
            notifier: Notifier {
                sender: worker.as_ref().map(|_| sender),
                gate: Arc::default(),
                pantry: plain(pantry, 64).into(),
            },
            stop,
            worker,
        }
    }

    /// Give startup failures a bounded chance to reach the desktop before the CLI exits.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::sync_channel(1);
        if let Some(sender) = &self.notifier.sender
            && sender.try_send(Message::Flush(tx)).is_ok()
        {
            let _ = rx.recv_timeout(DELIVERY_TIMEOUT + Duration::from_millis(100));
        }
    }
}
impl Drop for Notifications {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(sender) = &self.notifier.sender {
            let _ = sender.try_send(Message::Wake);
        }
        // Best-effort notifications must not extend the flush deadline. An in-flight
        // call finishes within its own deadline; detach it instead of delaying exit.
        // Save workers, unlike this notification worker, are always joined separately.
        if let Some(worker) = self.worker.take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }
    }
}

fn plain(text: &str, limit: usize) -> String {
    let mut chars = text.chars().filter(|c| !c.is_control() || *c == '\n');
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}
#[cfg(any(target_os = "linux", test))]
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(target_os = "linux")]
fn deliver(notice: &Notice) -> Result<(), String> {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    futures_lite::future::block_on(futures_lite::future::or(
        async {
            // The outer deadline also covers connecting/authenticating to the session bus.
            // Connect per failure: no idle work, and a restarted desktop service recovers naturally.
            let connection = zbus::connection::Builder::session()
                .map_err(|e| e.to_string())?
                .method_timeout(DELIVERY_TIMEOUT)
                .build()
                .await
                .map_err(|e| e.to_string())?;
            let hints = HashMap::from([
                ("desktop-entry", Value::from("ing.ovenl.pantry")),
                ("urgency", Value::from(1u8)),
                ("suppress-sound", Value::from(true)),
            ]);
            let reply = connection
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        "Pantry",
                        0u32,
                        "ing.ovenl.pantry",
                        &notice.summary,
                        escape(&notice.body),
                        Vec::<String>::new(),
                        hints,
                        -1i32,
                    ),
                )
                .await
                .map_err(|e| e.to_string())?;
            let id: u32 = reply.body().deserialize().map_err(|e| e.to_string())?;
            if id == 0 {
                return Err("The desktop returned an invalid notification ID.".into());
            }
            Ok(())
        },
        async {
            async_io::Timer::after(DELIVERY_TIMEOUT).await;
            Err("Delivery timed out after 2 seconds.".into())
        },
    ))
}
#[cfg(windows)]
fn deliver(notice: &Notice) -> Result<(), String> {
    pantry_windows::notice::show(&notice.summary, &notice.body).map_err(|error| error.to_string())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn deliver(notice: &Notice) -> Result<(), String> {
    let _ = (&notice.summary, &notice.body);
    Err("Desktop notifications are not implemented on this platform yet.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeat_and_burst_limits_expire_without_suppressing_other_pantries() {
        let now = Instant::now();
        let mut gate = Gate::default();
        assert!(gate.admit(Problem::Import, "bad PNG", now));
        assert!(!gate.admit(Problem::Import, "bad PNG", now + Duration::from_secs(4)));
        assert!(gate.admit(Problem::Import, "bad PNG", now + REPEAT_WINDOW));
        assert!(gate.admit(Problem::Save, "permission denied", now + REPEAT_WINDOW));
        assert!(gate.admit(Problem::Transfer, "empty", now + REPEAT_WINDOW));
        assert!(!gate.admit(Problem::Transfer, "missing file", now + REPEAT_WINDOW));
        assert!(Gate::default().admit(Problem::Transfer, "empty", now + REPEAT_WINDOW));
        assert!(gate.admit(Problem::Transfer, "missing file", now + BURST_WINDOW));
    }
    #[test]
    fn untrusted_details_are_bounded_unicode_and_escaped_as_body_text() {
        assert_eq!(plain("ab\0\u{1b}\nвгд", 5), "ab\nвг…");
        assert_eq!(
            escape("<b>name & file</b>"),
            "&lt;b&gt;name &amp; file&lt;/b&gt;"
        );
    }
    #[test]
    fn reporting_is_nonblocking_and_preserves_space_for_retry_when_full() {
        let (tx, rx) = mpsc::sync_channel(1);
        let notifier = Notifier {
            sender: Some(tx),
            pantry: "test".into(),
            ..Default::default()
        };
        notifier.report(Problem::Import, "first");
        notifier.report(Problem::Save, "second");
        assert_eq!(notifier.gate.lock().unwrap().0.len(), 1);
        assert!(matches!(rx.try_recv(), Ok(Message::Notice(_))));
        notifier.report(Problem::Save, "second");
        let Message::Notice(notice) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert!(notice.summary.contains("test — Couldn’t save changes"));
        assert!(notice.body.contains("permissions"));
        notifier.report(Problem::Transfer, "Transfer cancelled during shutdown");
        assert!(rx.try_recv().is_err());
    }
}

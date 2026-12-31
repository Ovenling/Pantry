//! Optional native desktop controls for Pantry's own Wayland windows.
use crate::placement::{self, Monitor, Placement};
use std::{
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use winit::window::Window;

mod gnome;
mod kwin;
mod mango;
mod wayfire;
mod wlroots;

#[derive(Clone, Debug)]
pub(super) struct Snapshot {
    pub id: String,
    pub at: [i32; 2],
    pub size: [i32; 2],
    pub monitor: i64,
    pub monitors: Vec<Monitor>,
}

pub(super) trait Backend: Send {
    /// Intended logical viewport before the compositor's initial tiled allocation.
    /// Backends may use it once when changing that allocation to floating.
    fn initial_size(&mut self, _: [i32; 2]) {}
    fn snapshot(&mut self, pid: u32, title: &str) -> Result<Option<Snapshot>, String>;
    fn configure(&mut self, id: &str, monitor: i64, at: Option<[i32; 2]>) -> Result<(), String>;
}

fn configure_map(
    backend: &mut dyn Backend,
    pid: u32,
    title: &str,
    current: Snapshot,
) -> Result<Option<Snapshot>, String> {
    backend.configure(&current.id, current.monitor, None)?;
    let refreshed = backend.snapshot(pid, title)?;
    if refreshed.as_ref().is_some_and(|s| s.id != current.id) {
        return Err("Pantry's native window identity changed".into());
    }
    Ok(refreshed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    Hyprland,
    Sway,
    Niri,
    Gnome,
    Kwin,
    Mango,
    Wayfire,
    Labwc,
    Unknown,
}

fn select_desktop(
    current: &str,
    sway: bool,
    niri: bool,
    hyprland: bool,
    mango: bool,
    wayfire: bool,
) -> Desktop {
    for name in current.split(':').map(str::trim) {
        match name.to_ascii_lowercase().as_str() {
            "sway" => return Desktop::Sway,
            "niri" => return Desktop::Niri,
            "gnome" | "gnome-classic" | "ubuntu" => return Desktop::Gnome,
            "kde" | "plasma" => return Desktop::Kwin,
            "hyprland" if hyprland => return Desktop::Hyprland,
            "mango" | "mangowc" => return Desktop::Mango,
            "wayfire" => return Desktop::Wayfire,
            "labwc" => return Desktop::Labwc,
            _ => {}
        }
    }
    if mango {
        Desktop::Mango
    } else if wayfire {
        Desktop::Wayfire
    } else if niri {
        Desktop::Niri
    } else if sway {
        Desktop::Sway
    } else if hyprland {
        Desktop::Hyprland
    } else {
        Desktop::Unknown
    }
}

fn socket_exists(path: &Path) -> bool {
    path.is_absolute() && path.metadata().is_ok_and(|m| m.file_type().is_socket())
}

fn hyprland_path() -> Option<PathBuf> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let signature = Path::new(&signature);
    if signature.components().count() != 1
        || !matches!(
            signature.components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return None;
    }
    let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?)
        .join("hypr")
        .join(signature)
        .join(".socket.sock");
    socket_exists(&path).then_some(path)
}

fn environment_desktop() -> Desktop {
    let current = std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("XDG_SESSION_DESKTOP"))
        .or_else(|_| std::env::var("DESKTOP_SESSION"))
        .unwrap_or_default();
    let has_socket = |name| std::env::var_os(name).is_some_and(|p| socket_exists(Path::new(&p)));
    select_desktop(
        &current,
        has_socket("SWAYSOCK"),
        has_socket("NIRI_SOCKET"),
        hyprland_path().is_some(),
        has_socket("MANGO_INSTANCE_SIGNATURE"),
        has_socket("WAYFIRE_SOCKET"),
    )
}

// Wayland server decorations are outside the surface geometry reported by winit.
pub(super) fn desktop_has_title_bar() -> bool {
    matches!(
        environment_desktop(),
        Desktop::Sway | Desktop::Kwin | Desktop::Labwc | Desktop::Wayfire
    )
}

pub(super) fn hyprland_socket() -> Option<PathBuf> {
    (environment_desktop() == Desktop::Hyprland)
        .then(hyprland_path)
        .flatten()
}

fn connect() -> Result<Box<dyn Backend>, String> {
    match environment_desktop() {
        Desktop::Sway | Desktop::Niri => wlroots::connect(),
        Desktop::Kwin => kwin::connect(),
        Desktop::Gnome => gnome::connect(),
        Desktop::Mango => mango::connect(),
        Desktop::Wayfire => wayfire::connect(),
        Desktop::Labwc => Err("LabWC supports native shelves and optional window rules; remembered absolute placement has no available API".into()),
        _ => Err("No optional window-management integration for this desktop".into()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Geometry {
    monitor: i64,
    at: [i32; 2],
    size: [i32; 2],
}

impl From<&Snapshot> for Geometry {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            monitor: snapshot.monitor,
            at: snapshot.at,
            size: snapshot.size,
        }
    }
}

fn matches_target(snapshot: &Snapshot, target: (i64, [i32; 2])) -> bool {
    snapshot.monitor == target.0
        && snapshot
            .at
            .iter()
            .zip(target.1)
            .all(|(a, b)| a.abs_diff(b) <= 1)
}

#[derive(Default)]
struct Tracker {
    anchor: Option<Placement>,
    previous: Option<Geometry>,
    pending: Option<(i64, [i32; 2])>,
    pending_since: Option<Instant>,
}

struct Observation {
    move_to: Option<(i64, [i32; 2])>,
    placement: Option<Placement>,
}

impl Tracker {
    fn observe(&mut self, current: &Snapshot) -> Observation {
        let mut observation = Observation {
            move_to: None,
            placement: None,
        };
        let Some(captured) =
            placement::capture(&current.monitors, current.monitor, current.at, current.size)
        else {
            return observation;
        };
        if let Some(anchor) = &self.anchor {
            let resize = self
                .previous
                .is_some_and(|previous| previous.size != current.size);
            let follows_resize = self.previous.is_some_and(|previous| {
                previous.monitor == current.monitor
                    && (previous.at == current.at
                        || (resize
                            && (0..2).all(|axis| {
                                let old_center = f64::from(previous.at[axis])
                                    + f64::from(previous.size[axis]) / 2.0;
                                let new_center = f64::from(current.at[axis])
                                    + f64::from(current.size[axis]) / 2.0;
                                (old_center - new_center).abs() <= 1.0
                            })))
            });
            if self.pending.is_some() || self.previous.is_none() || follows_resize {
                if let Some(target) = placement::restore(anchor, &current.monitors, current.size) {
                    if !matches_target(current, target) {
                        if self.pending == Some(target)
                            && self
                                .pending_since
                                .is_some_and(|since| since.elapsed() >= Duration::from_secs(2))
                        {
                            // A compositor may constrain an accepted move.
                            // Accept actual geometry after the startup grace
                            // period so future user moves are captured too.
                            self.anchor = None;
                            self.pending = None;
                            self.pending_since = None;
                        } else {
                            if self.pending != Some(target) {
                                observation.move_to = Some(target);
                                self.pending_since = Some(Instant::now());
                            }
                            self.pending = Some(target);
                            self.previous = Some(current.into());
                            return observation;
                        }
                    } else {
                        self.pending = None;
                        self.pending_since = None;
                        self.anchor = Some(captured.clone());
                    }
                }
            } else {
                // A user move changes the center; future layout changes belong
                // to that position and must not restore the old saved anchor.
                self.anchor = None;
            }
        }
        self.previous = Some(current.into());
        observation.placement = Some(captured);
        observation
    }
}

enum Message {
    Capture(Arc<AtomicBool>),
    Stop,
}

#[derive(Default)]
pub(super) struct Integration {
    stop: Option<Arc<AtomicBool>>,
    ready: Option<Arc<AtomicBool>>,
    sender: Option<mpsc::SyncSender<Message>>,
    closing: Option<(Instant, Arc<AtomicBool>)>,
}

impl Integration {
    pub(super) fn attach(
        window: &Arc<Window>,
        title: &str,
        session: crate::session::Client,
        wake: Arc<dyn Fn() + Send + Sync>,
        requested_size: [i32; 2],
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::sync_channel(2);
        let worker = Worker {
            window: Arc::downgrade(window),
            title: title.into(),
            session,
            stop: stop.clone(),
            ready: ready.clone(),
            receiver,
            wake,
            // winit's current inner_size may already be a tiled allocation;
            // the owner keeps its intended logical viewport separately.
            initial_size: requested_size,
        };
        let spawned = std::thread::Builder::new()
            .name("pantry-desktop".into())
            .spawn(move || {
                if let Err(error) = worker.run() {
                    eprintln!("pantry: Window integration: {error}.");
                }
                worker.ready.store(true, Ordering::Release);
                (worker.wake)();
            });
        if spawned.is_err() {
            return Self::default();
        }
        Self {
            stop: Some(stop),
            ready: Some(ready),
            sender: Some(sender),
            closing: None,
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.ready
            .as_ref()
            .is_none_or(|ready| ready.load(Ordering::Acquire))
    }

    pub(super) fn ready_to_close(&mut self) -> bool {
        let Some(sender) = &self.sender else {
            return true;
        };
        if self.closing.is_none() {
            let done = Arc::new(AtomicBool::new(false));
            if let Err(mpsc::TrySendError::Disconnected(_)) =
                sender.try_send(Message::Capture(done.clone()))
            {
                return true;
            }
            self.closing = Some((Instant::now(), done));
        }
        let (started, done) = self.closing.as_ref().unwrap();
        done.load(Ordering::Acquire) || started.elapsed() >= Duration::from_millis(1200)
    }
    pub(super) fn cancel_close(&mut self) {
        self.closing = None;
    }
}

impl Drop for Integration {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Release);
        }
        if let Some(sender) = &self.sender {
            let _ = sender.try_send(Message::Stop);
        }
    }
}

struct Worker {
    window: Weak<Window>,
    title: String,
    session: crate::session::Client,
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Message>,
    wake: Arc<dyn Fn() + Send + Sync>,
    initial_size: [i32; 2],
}

impl Worker {
    fn run(&self) -> Result<(), String> {
        // Connecting may perform socket/D-Bus round trips; none belongs on the
        // UI thread. Every backend bounds both reply size and request lifetime.
        let mut backend = connect()?;
        backend.initial_size(self.initial_size);
        let map_deadline = Instant::now() + Duration::from_secs(30);
        let mut configured: Option<(String, Instant)> = None;
        let mut tracker = Tracker {
            anchor: self.session.placement(),
            ..Tracker::default()
        };
        let mut previous = None;
        let mut changed = Instant::now();
        while !self.stop.load(Ordering::Acquire) && self.window.strong_count() > 0 {
            let interval = if self.ready.load(Ordering::Acquire) {
                500
            } else {
                16
            };
            let capture = match self.receiver.recv_timeout(Duration::from_millis(interval)) {
                Ok(Message::Capture(done)) => Some(done),
                Ok(Message::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            };
            let visible = self
                .window
                .upgrade()
                .is_some_and(|window| window.is_visible().unwrap_or(true));
            let result = (|| {
                if self.stop.load(Ordering::Acquire) || !visible {
                    return Ok(());
                }
                let Some(mut current) = backend.snapshot(std::process::id(), &self.title)? else {
                    if configured.is_none() && Instant::now() >= map_deadline {
                        return Err("Pantry window did not map within 30 seconds".into());
                    }
                    return Ok(());
                };
                if let Some((id, _)) = &configured {
                    if current.id != *id {
                        return Err("Pantry's native window identity changed".into());
                    }
                } else {
                    let id = current.id.clone();
                    let refreshed =
                        configure_map(&mut *backend, std::process::id(), &self.title, current)?;
                    configured = Some((id, Instant::now()));
                    let Some(refreshed) = refreshed else {
                        return Ok(());
                    };
                    current = refreshed;
                }
                let observed = tracker.observe(&current);
                if let Some((monitor, at)) = observed.move_to {
                    if !self.stop.load(Ordering::Acquire) {
                        backend.configure(&current.id, monitor, Some(at))?;
                    }
                    previous = None;
                    changed = Instant::now();
                } else if let Some(placement) = observed.placement {
                    let sample = (placement.clone(), current.size);
                    if previous.as_ref() != Some(&sample) {
                        previous = Some(sample);
                        changed = Instant::now();
                    }
                    if !self.stop.load(Ordering::Acquire)
                        && (capture.is_some() || changed.elapsed() >= Duration::from_millis(350))
                    {
                        self.session.remember(placement);
                    }
                }
                Ok::<_, String>(())
            })();
            if !self.ready.load(Ordering::Acquire)
                && configured.as_ref().is_some_and(|(_, started)| {
                    started.elapsed() >= Duration::from_secs(2)
                        || (previous.is_some()
                            && tracker.pending.is_none()
                            && changed.elapsed() >= Duration::from_millis(60))
                })
            {
                // A desktop may defer placement while locked. The bounded
                // startup gate still releases when snapshots are temporarily
                // absent; provisional/pending positions are never captured.
                self.ready.store(true, Ordering::Release);
                (self.wake)();
            }
            if let Some(done) = capture {
                done.store(true, Ordering::Release);
                (self.wake)();
            }
            result?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placement::Placement;

    fn snapshot(at: [i32; 2], size: [i32; 2]) -> Snapshot {
        Snapshot {
            id: "42".into(),
            at,
            size,
            monitor: 0,
            monitors: vec![Monitor {
                id: 0,
                name: "DP-1".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale: 1.0,
                transform: 0,
                reserved: [0; 4],
                focused: true,
                disabled: false,
                mirror_of: String::new(),
            }],
        }
    }

    #[test]
    fn explicit_desktop_prevents_inherited_hyprland_and_outer_sway_selection() {
        assert_eq!(
            select_desktop("niri", true, true, true, true, true),
            Desktop::Niri
        );
        assert_eq!(
            select_desktop("GNOME:GNOME", true, true, true, true, true),
            Desktop::Gnome
        );
        assert_eq!(
            select_desktop("KDE", true, true, true, true, true),
            Desktop::Kwin
        );
        assert_eq!(
            select_desktop("sway", true, false, true, true, true),
            Desktop::Sway
        );
        assert_eq!(
            select_desktop("", false, false, false, false, false),
            Desktop::Unknown
        );
        assert_eq!(
            select_desktop("", true, false, true, false, false),
            Desktop::Sway
        );
        assert_eq!(
            select_desktop("", true, false, true, true, false),
            Desktop::Mango
        );
        assert_eq!(
            select_desktop("", true, false, true, false, true),
            Desktop::Wayfire
        );
        assert_eq!(
            select_desktop("Hyprland", false, false, true, true, true),
            Desktop::Hyprland
        );
    }

    #[test]
    fn added_desktops_override_inherited_parent_sockets() {
        for (name, expected) in [
            ("mango", "Mango"),
            ("MangoWC:wlroots", "Mango"),
            ("Wayfire", "Wayfire"),
            ("LabWC", "Labwc"),
        ] {
            assert_eq!(
                format!("{:?}", select_desktop(name, true, true, true, true, true)),
                expected
            );
        }
    }

    #[test]
    fn saved_center_waits_for_acknowledgement_and_survives_late_layout_resize() {
        let mut tracker = Tracker {
            anchor: Some(Placement {
                version: 1,
                monitor: "DP-1".into(),
                center: [860.0, 440.0],
            }),
            ..Tracker::default()
        };
        let first = tracker.observe(&snapshot([0, 0], [720, 80]));
        assert_eq!(first.move_to, Some((0, [500, 400])));
        assert!(first.placement.is_none());
        assert!(
            tracker
                .observe(&snapshot([0, 0], [720, 80]))
                .placement
                .is_none()
        );
        let applied = tracker.observe(&snapshot([500, 400], [720, 80]));
        assert_eq!(applied.placement.unwrap().center, [860.0, 440.0]);
        let resized = tracker.observe(&snapshot([500, 400], [720, 240]));
        assert_eq!(resized.move_to, Some((0, [500, 320])));
        assert_eq!(
            tracker
                .observe(&snapshot([500, 320], [720, 240]))
                .placement
                .unwrap()
                .center,
            [860.0, 440.0]
        );
    }

    #[test]
    fn a_user_move_releases_the_saved_center_before_later_resize() {
        let mut tracker = Tracker {
            anchor: Some(Placement {
                version: 1,
                monitor: "DP-1".into(),
                center: [860.0, 440.0],
            }),
            ..Tracker::default()
        };
        tracker.observe(&snapshot([500, 320], [720, 240]));
        let moved = tracker.observe(&snapshot([600, 420], [720, 240]));
        assert_eq!(moved.placement.unwrap().center, [960.0, 540.0]);
        let resized = tracker.observe(&snapshot([600, 420], [720, 400]));
        assert!(resized.move_to.is_none());
        assert_eq!(resized.placement.unwrap().center, [960.0, 620.0]);
    }

    #[test]
    fn removed_monitor_and_growing_shelf_stay_inside_available_workarea() {
        let mut tracker = Tracker {
            anchor: Some(Placement {
                version: 1,
                monitor: "missing".into(),
                center: [1800.0, 1000.0],
            }),
            ..Tracker::default()
        };
        let mut current = snapshot([0, 0], [720, 80]);
        current.monitors[0].reserved = [0, 30, 0, 40];
        assert_eq!(tracker.observe(&current).move_to, Some((0, [1200, 960])));
        current.at = [1200, 960];
        tracker.observe(&current);
        current.size = [720, 400];
        assert_eq!(tracker.observe(&current).move_to, Some((0, [1200, 640])));
    }

    #[test]
    fn close_waits_for_worker_capture_and_cancellation_starts_a_fresh_capture() {
        let (sender, receiver) = mpsc::sync_channel(2);
        let mut integration = Integration {
            sender: Some(sender),
            stop: None,
            ready: None,
            closing: None,
        };
        assert!(!integration.ready_to_close());
        let Message::Capture(first) = receiver.try_recv().unwrap() else {
            panic!("expected placement capture");
        };
        integration.cancel_close();
        assert!(!integration.ready_to_close());
        let Message::Capture(second) = receiver.try_recv().unwrap() else {
            panic!("expected a fresh placement capture");
        };
        first.store(true, Ordering::Release);
        assert!(!integration.ready_to_close());
        second.store(true, Ordering::Release);
        assert!(integration.ready_to_close());
    }

    #[test]
    fn a_broken_or_stalled_worker_cannot_prevent_close() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut integration = Integration {
            sender: Some(sender),
            stop: None,
            ready: None,
            closing: None,
        };
        assert!(!integration.ready_to_close());
        integration.closing.as_mut().unwrap().0 = Instant::now() - Duration::from_millis(1201);
        assert!(integration.ready_to_close());
        drop(receiver);
        integration.cancel_close();
        assert!(integration.ready_to_close());
    }

    #[test]
    fn initial_float_refreshes_geometry_before_restoring_or_capturing_placement() {
        struct Compositor;
        impl Backend for Compositor {
            fn snapshot(&mut self, _: u32, _: &str) -> Result<Option<Snapshot>, String> {
                Ok(Some(snapshot([320, 250], [640, 400])))
            }
            fn configure(
                &mut self,
                id: &str,
                monitor: i64,
                at: Option<[i32; 2]>,
            ) -> Result<(), String> {
                assert_eq!(id, "42");
                assert_eq!(monitor, 0);
                assert_eq!(at, None);
                Ok(())
            }
        }
        let mut backend = Compositor;
        let mapped = configure_map(
            &mut backend,
            12,
            "Pantry · Main Shelf",
            snapshot([0, 0], [1280, 900]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(mapped.at, [320, 250]);
        assert_eq!(mapped.size, [640, 400]);
    }

    #[test]
    fn an_adjusted_restore_target_eventually_accepts_actual_geometry_and_user_moves() {
        let mut tracker = Tracker {
            anchor: Some(Placement {
                version: 1,
                monitor: "DP-1".into(),
                center: [860.0, 440.0],
            }),
            ..Tracker::default()
        };
        assert_eq!(
            tracker.observe(&snapshot([0, 0], [720, 240])).move_to,
            Some((0, [500, 320]))
        );
        tracker.pending_since = Some(Instant::now() - Duration::from_secs(3));
        let adjusted = tracker.observe(&snapshot([500, 330], [720, 240]));
        assert!(adjusted.move_to.is_none());
        assert_eq!(adjusted.placement.unwrap().center, [860.0, 450.0]);
        let moved = tracker.observe(&snapshot([600, 430], [720, 240]));
        assert!(moved.move_to.is_none());
        assert_eq!(moved.placement.unwrap().center, [960.0, 550.0]);
    }
}

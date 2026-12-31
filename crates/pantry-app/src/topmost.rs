//! Native desktop stacking and remembered placement. Winit cannot set Wayland stacking
//! or absolute position. This adapter addresses only this process's own window,
//! and observes it only while shown; a parked window retains its renderer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Parking {
    Unavailable,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Pending,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Parked,
    Visible,
    Failed,
}
#[cfg(target_os = "linux")]
mod linux {
    use super::Parking;
    use crate::{
        placement::{self, Monitor},
        session,
    };
    use serde::Deserialize;
    use std::{
        os::unix::net::UnixStream,
        path::Path,
        sync::{
            Arc, Weak,
            atomic::{AtomicBool, AtomicU8, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };
    use winit::window::Window;

    const PARK_UNAVAILABLE: u8 = 0;
    const PARK_VISIBLE: u8 = 1;
    const PARKING: u8 = 2;
    const PARKED: u8 = 3;
    const REVEALING: u8 = 4;
    const PARK_FAILED: u8 = 5;

    fn integration_failed(park_state: &AtomicU8) {
        // Only an interrupted park/reveal can leave the native window hidden.
        // Placement errors on a visible window disable this optimization;
        // recreating would repeat the same error indefinitely on every map.
        let state = match park_state.load(Ordering::Acquire) {
            PARKING | PARKED | REVEALING | PARK_FAILED => PARK_FAILED,
            _ => PARK_UNAVAILABLE,
        };
        park_state.store(state, Ordering::Release);
    }

    #[derive(Deserialize)]
    struct Client {
        address: String,
        pid: i64,
        class: String,
        title: String,
        #[serde(default)]
        mapped: bool,
        floating: bool,
        pinned: bool,
        #[serde(default)]
        at: [i32; 2],
        #[serde(default)]
        size: [i32; 2],
        #[serde(default)]
        monitor: i64,
        #[serde(default)]
        workspace: Workspace,
    }
    #[derive(Default, Deserialize)]
    struct Workspace {
        // Hyprland 0.57 special workspaces have a name but no numeric ID.
        #[serde(default)]
        id: i64,
        #[serde(default)]
        name: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WorkspaceView {
        #[serde(flatten)]
        output: Monitor,
        active_workspace: Workspace,
        #[serde(default)]
        special_workspace: Workspace,
    }

    fn workspace_views(socket: &Path) -> Result<Vec<WorkspaceView>, String> {
        serde_json::from_slice(&request(socket, "j/monitors")?)
            .map_err(|_| "Invalid monitor workspace response".into())
    }

    impl WorkspaceView {
        fn shows(&self, client: &Client, parking_workspace: &str) -> bool {
            let workspace = &client.workspace;
            client.pinned
                && client.monitor == self.output.id
                && workspace.name != parking_workspace
                && ((workspace.id > 0 && workspace.id == self.active_workspace.id)
                    || (!workspace.name.is_empty()
                        && workspace.name == self.special_workspace.name))
        }
    }

    fn own_client(bytes: &[u8], pid: u32, title: &str) -> Result<Option<Client>, String> {
        let clients: Vec<Client> =
            serde_json::from_slice(bytes).map_err(|_| "Invalid compositor response")?;
        Ok(clients.into_iter().find(|client| {
            client.mapped
                && client.pid == i64::from(pid)
                && client.class == "ing.ovenl.pantry"
                && client.title == title
                && client.address.strip_prefix("0x").is_some_and(|hex| {
                    (1..=16).contains(&hex.len()) && hex.bytes().all(|c| c.is_ascii_hexdigit())
                })
        }))
    }
    fn request(socket: &Path, command: &str) -> Result<Vec<u8>, String> {
        use futures_lite::{AsyncReadExt, AsyncWriteExt};
        futures_lite::future::block_on(futures_lite::future::or(
            async {
                let mut stream = async_io::Async::<UnixStream>::connect(socket)
                    .await
                    .map_err(|_| "Cannot connect to Hyprland")?;
                stream
                    .write_all(command.as_bytes())
                    .await
                    .map_err(|_| "Compositor request failed")?;
                let mut response = Vec::new();
                stream
                    .take(1024 * 1024 + 1)
                    .read_to_end(&mut response)
                    .await
                    .map_err(|_| "Compositor response failed")?;
                if response.len() > 1024 * 1024 {
                    return Err("Compositor response exceeds limit".into());
                }
                Ok(response)
            },
            async {
                async_io::Timer::after(Duration::from_millis(500)).await;
                Err("Compositor request timed out".into())
            },
        ))
    }
    fn apply(
        socket: &Path,
        window: &Weak<Window>,
        stop: &AtomicBool,
        title: &str,
    ) -> Result<Option<(Client, bool)>, String> {
        let version: serde_json::Value = serde_json::from_slice(&request(socket, "j/version")?)
            .map_err(|_| "Invalid compositor version")?;
        let version = version["version"]
            .as_str()
            .or_else(|| version["tag"].as_str())
            .unwrap_or("")
            .trim_start_matches('v');
        let mut parts = version.split('.').filter_map(|s| s.parse::<u32>().ok());
        let major = parts.next().unwrap_or(0);
        let minor = parts.next().unwrap_or(0);
        let lua = major > 0 || minor >= 56;
        let no_blur = if major > 0 || minor >= 53 {
            "no_blur"
        } else {
            "noblur"
        };
        let no_anim = if major > 0 || minor >= 53 {
            "no_anim"
        } else {
            "noanim"
        };
        // First-frame artwork preparation can exceed five seconds on a cold or
        // debug launch. Keep waiting for the map without blocking the UI; each
        // request and hide/quit capture still has its own short deadline.
        let started = Instant::now();
        let deadline = started + Duration::from_secs(30);
        while !stop.load(Ordering::Relaxed)
            && window.strong_count() > 0
            && Instant::now() < deadline
        {
            if let Some(client) =
                own_client(&request(socket, "j/clients")?, std::process::id(), title)?
            {
                let selector = format!("address:{}", client.address);
                let mut commands = Vec::new();
                if !client.floating {
                    commands.push(if lua { format!("/dispatch hl.dsp.window.float({{window=\"{selector}\",action=\"enable\"}})") } else { format!("/dispatch setfloating {selector}") });
                }
                if !client.pinned {
                    commands.push(if lua { format!("/dispatch hl.dsp.window.pin({{window=\"{selector}\",action=\"enable\"}})") } else { format!("/dispatch pin {selector}") });
                }
                // Blur affects even fully transparent framebuffer pixels, leaving
                // a frosted rectangle around a receding shelf until resize ends.
                // Pantry also animates its own geometry and opacity. A second
                // compositor resize tween lags/rebounds after the shelf ends.
                // Disable these compositor effects only on our own surface,
                // including each remap; the in-app animations remain active.
                for (property, value) in [
                    ("decorate", "0"),
                    ("rounding", "0"),
                    (no_blur, "1"),
                    (no_anim, "1"),
                ] {
                    commands.push(if lua { format!("/dispatch hl.dsp.window.set_prop({{window=\"{selector}\",prop=\"{property}\",value=\"{value}\"}})") } else { format!("/dispatch setprop {selector} {property} {value}") });
                }
                for command in commands {
                    if stop.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    if request(socket, &command)?.trim_ascii() != b"ok" {
                        return Err(format!(
                            "Hyprland rejected {}",
                            command
                                .split_whitespace()
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" ")
                        ));
                    }
                }
                if stop.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                let applied =
                    own_client(&request(socket, "j/clients")?, std::process::id(), title)?
                        .filter(|w| w.address == client.address && w.floating && w.pinned)
                        .ok_or("Hyprland did not apply the shelf stacking state")?;
                eprintln!(
                    "pantry: Hyprland shelf is floating and always on top across workspaces."
                );
                return Ok(Some((applied, lua)));
            }
            // The Wayland window is recreated on each show. Poll at frame
            // cadence for a warm reopen, then back off for a stalled map.
            let interval = if started.elapsed() < Duration::from_secs(1) {
                16
            } else {
                100
            };
            std::thread::sleep(Duration::from_millis(interval));
        }
        if !stop.load(Ordering::Relaxed) && window.strong_count() > 0 {
            return Err("Pantry window did not map within 30 seconds".into());
        }
        Ok(None)
    }
    fn monitors(socket: &Path) -> Result<Vec<Monitor>, String> {
        serde_json::from_slice(&request(socket, "j/monitors")?)
            .map_err(|_| "Invalid monitor response".into())
    }
    fn dispatch(socket: &Path, command: &str, stop: &AtomicBool) -> Result<(), String> {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let reply = request(socket, command)?;
        if reply.trim_ascii() != b"ok" {
            let reason: String = String::from_utf8_lossy(&reply)
                .trim()
                .chars()
                .take(256)
                .collect();
            return Err(format!("Hyprland rejected window placement: {reason}"));
        }
        Ok(())
    }
    fn release_opacity_gate(
        socket: &Path,
        selector: &str,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        dispatch(
            socket,
            &format!(
                "/dispatch hl.dsp.window.tag({{window=\"{selector}\",tag=\"+pantry-placed\"}})"
            ),
            stop,
        )
    }
    fn restore_position(
        socket: &Path,
        client: &Client,
        title: &str,
        saved: &placement::Placement,
        stop: &AtomicBool,
    ) -> Result<Option<placement::Placement>, String> {
        let outputs = monitors(socket)?;
        let Some((monitor, at)) = placement::restore(saved, &outputs, client.size) else {
            return Ok(None);
        };
        let selector = format!("address:{}", client.address);
        if client.monitor != monitor {
            dispatch(
                socket,
                &format!(
                    "/dispatch hl.dsp.window.move({{window=\"{selector}\",monitor=\"{monitor}\",follow=false}})"
                ),
                stop,
            )?;
        }
        dispatch(
            socket,
            &format!(
                "/dispatch hl.dsp.window.move({{window=\"{selector}\",x={},y={},relative=false}})",
                at[0], at[1]
            ),
            stop,
        )?;
        // The dispatcher can acknowledge before the compositor reports the
        // new geometry. Keep the shelf transparent until two observations agree.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut matched = false;
        while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
            let current = own_client(&request(socket, "j/clients")?, std::process::id(), title)?
                .filter(|c| c.address == client.address);
            if let Some(current) = current
                && let Some((target_monitor, target_at)) =
                    placement::restore(saved, &outputs, current.size)
                && current.monitor == target_monitor
                && current
                    .at
                    .iter()
                    .zip(target_at)
                    .all(|(actual, target)| actual.abs_diff(target) <= 1)
            {
                if matched {
                    return Ok(placement::capture(
                        &monitors(socket)?,
                        current.monitor,
                        current.at,
                        current.size,
                    ));
                }
                matched = true;
            } else {
                matched = false;
            }
            std::thread::sleep(Duration::from_millis(34));
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        Err("Hyprland did not report the restored window position".into())
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "one worker entry point receives its compositor and session context"
    )]
    fn track(
        socket: &Path,
        client: Client,
        title: &str,
        session: session::Client,
        stop: &AtomicBool,
        window: Weak<Window>,
        receiver: mpsc::Receiver<Message>,
        ready: &AtomicBool,
        wake: &Arc<dyn Fn() + Send + Sync>,
        park_state: &AtomicU8,
    ) -> Result<(), String> {
        let selector = format!("address:{}", client.address);
        let mut restored = None;
        if let Some(saved) = session.placement() {
            restored = restore_position(socket, &client, title, &saved, stop)?;
            if restored.is_some() {
                eprintln!("pantry: Window position restored.");
            }
        }
        // The optional compositor opacity rule hides even first-map frames
        // that Pantry's own egui opacity cannot cover. Release it only after
        // Hyprland reports the saved geometry.
        ready.store(true, Ordering::Release);
        wake();
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        release_opacity_gate(socket, &selector, stop)?;
        park_state.store(PARK_VISIBLE, Ordering::Release);
        let mut previous = None;
        let mut changed = Instant::now();
        let parking_workspace = format!("special:pantry-park-{}", std::process::id());
        let mut parked: Option<placement::Placement> = None;
        while !stop.load(Ordering::Relaxed) && window.strong_count() > 0 {
            let message = if parked.is_some() {
                receiver
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            } else {
                receiver.recv_timeout(Duration::from_millis(500))
            };
            let capture = match message {
                Ok(Message::Capture(done)) => Some(done),
                Ok(Message::Park) => {
                    let current =
                        own_client(&request(socket, "j/clients")?, std::process::id(), title)?
                            .filter(|c| c.address == client.address)
                            .ok_or("Pantry window disappeared before parking")?;
                    if !current.pinned || current.workspace.name == parking_workspace {
                        return Err("Pantry window is not ready to park".into());
                    }
                    let saved = placement::capture(
                        &monitors(socket)?,
                        current.monitor,
                        current.at,
                        current.size,
                    )
                    .ok_or("Cannot capture Pantry position before parking")?;
                    dispatch(
                        socket,
                        &format!(
                            "/dispatch hl.dsp.window.pin({{window=\"{selector}\",action=\"disable\"}})"
                        ),
                        stop,
                    )?;
                    dispatch(
                        socket,
                        &format!(
                            "/dispatch hl.dsp.window.move({{window=\"{selector}\",workspace=\"{parking_workspace}\",follow=false}})"
                        ),
                        stop,
                    )?;
                    let deadline = Instant::now() + Duration::from_secs(1);
                    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                        let current =
                            own_client(&request(socket, "j/clients")?, std::process::id(), title)?
                                .filter(|c| c.address == client.address);
                        if current
                            .is_some_and(|c| c.workspace.name == parking_workspace && !c.pinned)
                        {
                            parked = Some(saved);
                            park_state.store(PARKED, Ordering::Release);
                            eprintln!("pantry: Window parked with renderer retained.");
                            // A show request can arrive while parking is in flight.
                            // Wake the host so it can reveal the now parked window.
                            wake();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(16));
                    }
                    if parked.is_none() && !stop.load(Ordering::Relaxed) {
                        return Err("Hyprland did not park the Pantry window".into());
                    }
                    continue;
                }
                Ok(Message::Reveal) => {
                    let Some(saved) = parked.take() else {
                        continue;
                    };
                    // Target the current regular workspace on the saved output.
                    // Pinning may then put the shelf on its visible special workspace.
                    let views = workspace_views(socket)?;
                    let workspace = views
                        .iter()
                        .filter(|view| view.output.valid() && view.active_workspace.id > 0)
                        .min_by_key(|view| {
                            (view.output.name != saved.monitor, !view.output.focused)
                        })
                        .ok_or("No active workspace for Pantry")?
                        .active_workspace
                        .id;
                    dispatch(
                        socket,
                        &format!(
                            "/dispatch hl.dsp.window.move({{window=\"{selector}\",workspace=\"{workspace}\",follow=false}})"
                        ),
                        stop,
                    )?;
                    dispatch(
                        socket,
                        &format!(
                            "/dispatch hl.dsp.window.pin({{window=\"{selector}\",action=\"enable\"}})"
                        ),
                        stop,
                    )?;
                    let deadline = Instant::now() + Duration::from_secs(1);
                    let (current, outputs) = loop {
                        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                            return Err("Hyprland did not reveal the parked Pantry window".into());
                        }
                        let current =
                            own_client(&request(socket, "j/clients")?, std::process::id(), title)?
                                .filter(|c| c.address == client.address);
                        if let Some(current) = current.filter(|client| client.pinned) {
                            let views = workspace_views(socket)?;
                            if views
                                .iter()
                                .any(|view| view.shows(&current, &parking_workspace))
                            {
                                let outputs: Vec<_> =
                                    views.into_iter().map(|view| view.output).collect();
                                break (current, outputs);
                            }
                        }
                        std::thread::sleep(Duration::from_millis(16));
                    };
                    restored = if placement::restore(&saved, &outputs, current.size).is_some_and(
                        |(monitor, at)| {
                            current.monitor == monitor
                                && current
                                    .at
                                    .iter()
                                    .zip(at)
                                    .all(|(actual, target)| actual.abs_diff(target) <= 1)
                        },
                    ) {
                        // Moving a mapped window back usually restores its exact
                        // geometry. Avoid a second move and two delayed samples.
                        placement::capture(&outputs, current.monitor, current.at, current.size)
                    } else {
                        restore_position(socket, &current, title, &saved, stop)?
                    };
                    previous = None;
                    changed = Instant::now();
                    ready.store(true, Ordering::Release);
                    park_state.store(PARK_VISIBLE, Ordering::Release);
                    eprintln!("pantry: Parked window revealed without renderer restart.");
                    wake();
                    continue;
                }
                Ok(Message::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            };
            let result = (|| {
                let Some(current) =
                    own_client(&request(socket, "j/clients")?, std::process::id(), title)?
                        .filter(|c| c.address == client.address)
                else {
                    return Ok(());
                };
                let outputs = monitors(socket)?;
                let Some(mut placement) =
                    placement::capture(&outputs, current.monitor, current.at, current.size)
                else {
                    return Ok(());
                };
                if let Some(anchor) = &restored {
                    // The initial map can still be one level high. Keep the
                    // restored center reachable as its real layout arrives,
                    // including when it grows at the edge of a smaller monitor.
                    // A user move changes the center: relinquish it immediately.
                    if anchor.monitor != placement.monitor
                        || anchor
                            .center
                            .iter()
                            .zip(placement.center)
                            .any(|(a, b)| (a - b).abs() > 1.0)
                    {
                        restored = None;
                    } else if let Some((_, at)) =
                        placement::restore(&placement, &outputs, current.size)
                        && at != current.at
                    {
                        dispatch(
                            socket,
                            &format!(
                                "/dispatch hl.dsp.window.move({{window=\"{selector}\",x={},y={},relative=false}})",
                                at[0], at[1]
                            ),
                            stop,
                        )?;
                        if let Some(adjusted) =
                            placement::capture(&outputs, current.monitor, at, current.size)
                        {
                            restored = Some(adjusted.clone());
                            placement = adjusted;
                        }
                    }
                }
                let sample = (placement.clone(), current.size);
                if previous.as_ref() != Some(&sample) {
                    previous = Some(sample);
                    changed = Instant::now();
                }
                if !stop.load(Ordering::Relaxed)
                    && (capture.is_some() || changed.elapsed() >= Duration::from_millis(350))
                {
                    session.remember(placement);
                }
                Ok::<_, String>(())
            })();
            if let Some(done) = capture {
                done.store(true, Ordering::Release);
                wake();
            }
            // Fail closed on a broken compositor connection instead of polling it
            // forever. The last saved placement remains available for the next map.
            result?;
        }
        Ok(())
    }
    enum Message {
        Capture(Arc<AtomicBool>),
        Park,
        Reveal,
        Stop,
    }
    #[derive(Default)]
    pub struct Topmost {
        native: Option<super::NativePlacement>,
        desktop: Option<crate::desktop::Integration>,
        stop: Option<Arc<AtomicBool>>,
        ready: Option<Arc<AtomicBool>>,
        sender: Option<mpsc::SyncSender<Message>>,
        closing: Option<(Instant, Arc<AtomicBool>)>,
        park_state: Option<Arc<AtomicU8>>,
    }
    impl Topmost {
        pub fn attach(
            window: &Arc<Window>,
            title: &str,
            session: session::Client,
            wake: Arc<dyn Fn() + Send + Sync>,
            requested_size: [i32; 2],
        ) -> Self {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if window.window_handle().is_ok_and(|h| {
                matches!(
                    h.as_raw(),
                    RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)
                )
            }) {
                return Self {
                    native: Some(super::NativePlacement::attach(
                        window,
                        title,
                        session,
                        wake,
                        requested_size,
                    )),
                    desktop: None,
                    stop: None,
                    ready: None,
                    sender: None,
                    closing: None,
                    park_state: None,
                };
            }
            let Some(socket) = crate::desktop::hyprland_socket() else {
                return Self {
                    native: None,
                    desktop: Some(crate::desktop::Integration::attach(
                        window,
                        title,
                        session,
                        wake,
                        requested_size,
                    )),
                    stop: None,
                    ready: None,
                    sender: None,
                    closing: None,
                    park_state: None,
                };
            };
            let stop = Arc::new(AtomicBool::new(false));
            let ready = Arc::new(AtomicBool::new(false));
            let park_state = Arc::new(AtomicU8::new(PARK_UNAVAILABLE));
            let (sender, receiver) = mpsc::sync_channel(2);
            let cancelled = stop.clone();
            let reveal = ready.clone();
            let worker_park_state = park_state.clone();
            let window = Arc::downgrade(window);
            let worker_wake = wake.clone();
            let title = title.to_owned();
            let spawned = std::thread::Builder::new()
                .name("pantry-window".into())
                .spawn(move || {
                    let result = apply(&socket, &window, &cancelled, &title).and_then(|ready| {
                        match ready {
                            Some((client, true)) => track(
                                &socket,
                                client,
                                &title,
                                session,
                                &cancelled,
                                window,
                                receiver,
                                &reveal,
                                &worker_wake,
                                &worker_park_state,
                            ),
                            // Hyprland 0.55 has Lua window rules and tags but
                            // no supported placement integration here.
                            Some((client, false)) => release_opacity_gate(
                                &socket,
                                &format!("address:{}", client.address),
                                &cancelled,
                            ),
                            None => Ok(()),
                        }
                    });
                    if let Err(error) = result {
                        integration_failed(&worker_park_state);
                        // A broken placement path should not leave a window
                        // permanently invisible when the compositor still
                        // accepts commands.
                        if !cancelled.load(Ordering::Relaxed)
                            && let Ok(bytes) = request(&socket, "j/clients")
                            && let Ok(Some(client)) = own_client(&bytes, std::process::id(), &title)
                        {
                            let selector = format!("address:{}", client.address);
                            let _ = release_opacity_gate(&socket, &selector, &cancelled);
                        }
                        eprintln!("pantry: Window integration: {error}.");
                    }
                    reveal.store(true, Ordering::Release);
                    worker_wake();
                });
            if spawned.is_err() {
                return Self::default();
            }
            Self {
                native: None,
                desktop: None,
                stop: Some(stop),
                ready: Some(ready),
                sender: Some(sender),
                closing: None,
                park_state: Some(park_state),
            }
        }
        pub fn ready(&self) -> bool {
            if let Some(desktop) = &self.desktop {
                return desktop.ready();
            }
            self.ready
                .as_ref()
                .is_none_or(|ready| ready.load(Ordering::Acquire))
        }
        pub fn parking(&self) -> Parking {
            match self
                .park_state
                .as_ref()
                .map_or(PARK_UNAVAILABLE, |state| state.load(Ordering::Acquire))
            {
                PARK_VISIBLE => Parking::Visible,
                PARKING | REVEALING => Parking::Pending,
                PARKED => Parking::Parked,
                PARK_FAILED => Parking::Failed,
                _ => Parking::Unavailable,
            }
        }
        pub fn park(&mut self) -> Parking {
            if self.parking() != Parking::Visible {
                return self.parking();
            }
            let (Some(sender), Some(state), Some(ready)) =
                (&self.sender, &self.park_state, &self.ready)
            else {
                return Parking::Unavailable;
            };
            ready.store(false, Ordering::Release);
            state.store(PARKING, Ordering::Release);
            if sender.try_send(Message::Park).is_err() {
                state.store(PARK_VISIBLE, Ordering::Release);
                ready.store(true, Ordering::Release);
                return Parking::Unavailable;
            }
            eprintln!("pantry: Parking window for fast reopen.");
            Parking::Pending
        }
        pub fn reveal(&mut self) -> Parking {
            if self.parking() != Parking::Parked {
                return self.parking();
            }
            let (Some(sender), Some(state)) = (&self.sender, &self.park_state) else {
                return Parking::Unavailable;
            };
            // The worker can fail between reading PARKED and sending Reveal.
            // Preserve its failure signal so the host can recreate the window.
            if state
                .compare_exchange(PARKED, REVEALING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return self.parking();
            }
            match sender.try_send(Message::Reveal) {
                Ok(()) => eprintln!("pantry: Revealing parked window."),
                Err(mpsc::TrySendError::Full(_)) => {
                    let _ = state.compare_exchange(
                        REVEALING,
                        PARKED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    state.store(PARK_FAILED, Ordering::Release);
                }
            }
            self.parking()
        }
        pub fn remember(&self) {
            if let Some(native) = &self.native {
                native.remember();
            }
        }
        pub fn ready_to_close(&mut self) -> bool {
            self.remember();
            if let Some(desktop) = &mut self.desktop {
                return desktop.ready_to_close();
            }
            if self.parking() == Parking::Parked {
                return true;
            }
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
        pub fn cancel_close(&mut self) {
            if let Some(desktop) = &mut self.desktop {
                desktop.cancel_close();
            }
            self.closing = None;
        }
    }
    impl Drop for Topmost {
        fn drop(&mut self) {
            if let Some(stop) = &self.stop {
                stop.store(true, Ordering::Relaxed);
            }
            if let Some(sender) = &self.sender {
                let _ = sender.try_send(Message::Stop);
            }
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn disconnected_worker_cannot_leave_a_window_permanently_parked() {
            let (sender, receiver) = mpsc::sync_channel(2);
            drop(receiver);
            let mut topmost = Topmost {
                native: None,
                desktop: None,
                stop: None,
                ready: None,
                sender: Some(sender),
                closing: None,
                park_state: Some(Arc::new(AtomicU8::new(PARKED))),
            };
            assert!(topmost.reveal() == Parking::Failed);
            assert!(topmost.ready_to_close());
        }

        #[test]
        fn full_worker_queue_keeps_a_parked_window_available_for_retry() {
            let (sender, _receiver) = mpsc::sync_channel(2);
            assert!(sender.try_send(Message::Park).is_ok());
            assert!(sender.try_send(Message::Park).is_ok());
            let mut topmost = Topmost {
                native: None,
                desktop: None,
                stop: None,
                ready: None,
                sender: Some(sender),
                closing: None,
                park_state: Some(Arc::new(AtomicU8::new(PARKED))),
            };
            assert!(topmost.reveal() == Parking::Parked);
        }

        #[test]
        fn placement_failure_does_not_request_visible_window_recreation() {
            for initial in [PARK_UNAVAILABLE, PARK_VISIBLE] {
                let state = Arc::new(AtomicU8::new(initial));
                let mut topmost = Topmost {
                    native: None,
                    desktop: None,
                    stop: None,
                    ready: None,
                    sender: None,
                    closing: None,
                    park_state: Some(state.clone()),
                };
                integration_failed(&state);
                assert!(
                    topmost.reveal() == Parking::Unavailable,
                    "Placement failure must disable parking without recreating a visible window"
                );
                assert!(topmost.park() == Parking::Unavailable);
                assert!(topmost.ready_to_close());
            }
        }

        #[test]
        fn parking_failure_requests_recovery_of_a_hidden_window() {
            for initial in [PARKING, PARKED, REVEALING, PARK_FAILED] {
                let state = Arc::new(AtomicU8::new(initial));
                let mut topmost = Topmost {
                    native: None,
                    desktop: None,
                    stop: None,
                    ready: None,
                    sender: None,
                    closing: None,
                    park_state: Some(state.clone()),
                };
                integration_failed(&state);
                assert!(topmost.reveal() == Parking::Failed);
            }
        }

        #[test]
        fn compositor_adapter_only_selects_its_own_valid_pantry_window() {
            let bytes = r#"[{"address":"0xabc","pid":12,"class":"browser","title":"Pantry · Main Shelf","mapped":true,"floating":true,"pinned":false},{"address":"0xdef","pid":13,"class":"ing.ovenl.pantry","title":"Pantry · Main Shelf","mapped":true,"floating":true,"pinned":false},{"address":"0x456","pid":12,"class":"ing.ovenl.pantry","title":"Pantry · Main Shelf","mapped":false,"floating":true,"pinned":false},{"address":"0x789","pid":12,"class":"ing.ovenl.pantry","title":"Pantry · g3","mapped":true,"floating":true,"pinned":false},{"address":"0x123","pid":12,"class":"ing.ovenl.pantry","title":"Pantry · Main Shelf","mapped":true,"floating":true,"pinned":false}]"#.as_bytes();
            assert_eq!(
                own_client(bytes, 12, "Pantry · Main Shelf")
                    .unwrap()
                    .unwrap()
                    .address,
                "0x123"
            );
            assert_eq!(
                own_client(bytes, 12, "Pantry · g3")
                    .unwrap()
                    .unwrap()
                    .address,
                "0x789"
            );
            assert!(
                own_client(bytes, 99, "Pantry · Main Shelf")
                    .unwrap()
                    .is_none()
            );
            let invalid = r#"[{"address":"0x123;other command","pid":12,"class":"ing.ovenl.pantry","title":"Pantry · Main Shelf","mapped":true,"floating":true,"pinned":false}]"#.as_bytes();
            assert!(
                own_client(invalid, 12, "Pantry · Main Shelf")
                    .unwrap()
                    .is_none()
            );
        }

        #[test]
        fn special_workspaces_without_numeric_ids_do_not_break_shelf_window_setup() {
            let bytes = r#"[
                {"address":"0xabc","pid":34,"class":"other","title":"Other window","mapped":true,"floating":true,"pinned":false,"workspace":{"address":"0x234","type":"special","name":"special:other"}},
                {"address":"0x123","pid":12,"class":"ing.ovenl.pantry","title":"Pantry · Main Shelf","mapped":true,"floating":true,"pinned":true,"workspace":{"id":5,"name":"5"}}
            ]"#.as_bytes();
            let shelf = own_client(bytes, 12, "Pantry · Main Shelf")
                .expect("another application's special workspace must not break Pantry")
                .unwrap();
            assert_eq!(shelf.address, "0x123");
            assert_eq!(shelf.workspace.id, 5);
        }

        #[test]
        fn reveal_tracks_visible_workspaces_on_the_shelf_monitor() {
            let mut view: WorkspaceView = serde_json::from_str(
                r#"{
                "id":1,"name":"DP-1","x":0,"y":0,"width":1920,"height":1080,
                "scale":1,"transform":0,"reserved":[0,0,0,0],"focused":true,
                "activeWorkspace":{"id":2,"name":"2"},
                "specialWorkspace":{"name":"special:chat"}
            }"#,
            )
            .unwrap();
            let mut shelf = own_client(
                br#"[{
                "address":"0x123","pid":12,"class":"ing.ovenl.pantry","title":"Pantry",
                "mapped":true,"floating":true,"pinned":true,"monitor":1,
                "workspace":{"id":2,"name":"2"}
            }]"#,
                12,
                "Pantry",
            )
            .unwrap()
            .unwrap();
            let parking = "special:pantry-park-12";
            assert!(view.shows(&shelf, parking));
            view.active_workspace.id = 3;
            assert!(!view.shows(&shelf, parking));
            shelf.workspace = Workspace {
                id: 0,
                name: "special:chat".into(),
            };
            assert!(view.shows(&shelf, parking));
            shelf.pinned = false;
            assert!(!view.shows(&shelf, parking));
            shelf.pinned = true;
            shelf.monitor = 2;
            assert!(!view.shows(&shelf, parking));
            shelf.monitor = 1;
            view.special_workspace.name = "special:other".into();
            assert!(!view.shows(&shelf, parking));
            shelf.workspace.name = parking.into();
            view.special_workspace.name = parking.into();
            assert!(!view.shows(&shelf, parking));
        }

        #[test]
        fn parked_shelf_can_be_observed_without_a_numeric_special_workspace_id() {
            let bytes = r#"[
                {"address":"0x123","pid":12,"class":"ing.ovenl.pantry","title":"Pantry · Main Shelf","mapped":true,"floating":true,"pinned":false,"workspace":{"address":"0x234","type":"special","name":"special:pantry-park-12"}}
            ]"#.as_bytes();
            let shelf = own_client(bytes, 12, "Pantry · Main Shelf")
                .expect("Hyprland's parked workspace is identified by name")
                .unwrap();
            assert_eq!(shelf.workspace.name, "special:pantry-park-12");
            assert!(!shelf.pinned);
        }
    }
}
#[cfg(not(target_os = "linux"))]
pub use NativePlacement as Topmost;
#[cfg(target_os = "linux")]
pub use linux::Topmost;
#[derive(Default)]
pub struct NativePlacement {
    window: std::sync::Weak<winit::window::Window>,
    session: Option<crate::session::Client>,
}

impl NativePlacement {
    pub fn attach(
        window: &std::sync::Arc<winit::window::Window>,
        _: &str,
        session: crate::session::Client,
        _: std::sync::Arc<dyn Fn() + Send + Sync>,
        _: [i32; 2],
    ) -> Self {
        window.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
        if let Some(saved) = session.placement()
            && let Some(monitor) = window
                .available_monitors()
                .find(|m| m.name().as_ref() == Some(&saved.monitor))
                .or_else(|| window.current_monitor())
        {
            let origin = monitor.position();
            let size = monitor.size();
            let frame = window.outer_size();
            let scale = monitor.scale_factor();
            let offset = |coordinate: f64, screen: u32, extent: u32| {
                (coordinate * scale - f64::from(extent) / 2.)
                    .round()
                    .clamp(0., f64::from(screen.saturating_sub(extent))) as i32
            };
            window.set_outer_position(winit::dpi::PhysicalPosition::new(
                origin.x + offset(saved.center[0], size.width, frame.width),
                origin.y + offset(saved.center[1], size.height, frame.height),
            ));
        }
        Self {
            window: std::sync::Arc::downgrade(window),
            session: Some(session),
        }
    }
    pub fn remember(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if window.is_minimized() == Some(true) {
            return;
        }
        if let (Some(session), Ok(pos), Some(monitor)) = (
            &self.session,
            window.outer_position(),
            window.current_monitor(),
        ) && let Some(name) = monitor.name()
        {
            let origin = monitor.position();
            let size = window.outer_size();
            let scale = monitor.scale_factor();
            session.remember(crate::placement::Placement {
                version: 1,
                monitor: name,
                center: [
                    (f64::from(pos.x - origin.x) + f64::from(size.width) / 2.) / scale,
                    (f64::from(pos.y - origin.y) + f64::from(size.height) / 2.) / scale,
                ],
            });
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl NativePlacement {
    pub fn ready(&self) -> bool {
        true
    }
    pub fn ready_to_close(&mut self) -> bool {
        self.remember();
        true
    }
    pub fn parking(&self) -> Parking {
        Parking::Unavailable
    }
    pub fn park(&mut self) -> Parking {
        Parking::Unavailable
    }
    pub fn reveal(&mut self) -> Parking {
        Parking::Unavailable
    }
    pub fn cancel_close(&mut self) {}
}

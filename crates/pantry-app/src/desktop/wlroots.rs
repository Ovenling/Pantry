//! Sway's framed IPC and Niri's line-delimited JSON IPC.
use super::Snapshot;
use crate::placement::Monitor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
enum Protocol {
    Sway,
    Niri,
}

#[derive(Clone)]
struct Identity {
    pid: u32,
    title: String,
    id: String,
}

struct Ipc {
    socket: PathBuf,
    protocol: Protocol,
    own: Option<Identity>,
    last: Option<Snapshot>,
    workspaces: Value,
    floating: bool,
    initial_size: Option<[i32; 2]>,
    configured: bool,
}

impl Ipc {
    fn observe(&mut self, pid: u32, title: &str) -> Result<Option<Snapshot>, String> {
        match self.protocol {
            Protocol::Sway => {
                let tree = sway_request(&self.socket, 4, "")?;
                let outputs = sway_request(&self.socket, 3, "")?;
                self.floating = sway_window(&tree, None, pid, title, false)
                    .is_some_and(|(_, _, floating)| floating);
                sway_snapshot(&tree, &outputs, pid, title)
            }
            Protocol::Niri => {
                let windows = niri_request(&self.socket, &json!("Windows"))?;
                let outputs = niri_request(&self.socket, &json!("Outputs"))?;
                let workspaces = niri_request(&self.socket, &json!("Workspaces"))?;
                let snapshot = niri_snapshot(
                    &windows["Windows"],
                    &outputs["Outputs"],
                    &workspaces["Workspaces"],
                    pid,
                    title,
                )?;
                self.floating = snapshot.as_ref().is_some_and(|s| {
                    windows["Windows"].as_array().is_some_and(|windows| {
                        windows.iter().any(|w| {
                            w["id"].as_u64().is_some_and(|id| id.to_string() == s.id)
                                && w["is_floating"] == true
                        })
                    })
                });
                self.workspaces = workspaces["Workspaces"].clone();
                if self.configured && !self.floating {
                    // An initial tiled observation can authenticate the first
                    // float, but is never placement evidence if the user later
                    // returns a managed shelf to the tiling layout.
                    return Ok(None);
                }
                Ok(snapshot)
            }
        }
    }

    fn niri_action(&self, request: &Value) -> Result<(), String> {
        if niri_request(&self.socket, request)? != "Handled" {
            return Err("Niri did not acknowledge the window action".into());
        }
        Ok(())
    }

    fn own_snapshot(&mut self, own: &Identity) -> Result<Snapshot, String> {
        self.observe(own.pid, &own.title)?
            .filter(|s| s.id == own.id)
            .ok_or_else(|| "Pantry window is no longer mapped on this desktop".into())
    }

    fn resize_initial(&self, own: &Identity, size: [i32; 2]) -> Result<(), String> {
        let id = window_id(&own.id)?;
        match self.protocol {
            Protocol::Sway => sway_dispatch(
                &self.socket,
                &format!(
                    "[con_id={id}] resize set width {} px height {} px",
                    size[0], size[1]
                ),
            ),
            Protocol::Niri => {
                self.niri_action(
                    &json!({"Action":{"SetWindowWidth":{"id":id,"change":{"SetFixed":size[0]}}}}),
                )?;
                self.niri_action(
                    &json!({"Action":{"SetWindowHeight":{"id":id,"change":{"SetFixed":size[1]}}}}),
                )
            }
        }
    }

    fn settle_initial_size(&mut self, own: &Identity, size: [i32; 2]) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut matched = None;
        loop {
            let current = self.own_snapshot(own)?;
            match size_ack(&mut matched, size, current.size, Instant::now()) {
                SizeAck::Ready => return Ok(()),
                SizeAck::Resize => {
                    // A desktop can acknowledge its floating rectangle before
                    // an older tiled buffer is committed. Retarget only this
                    // initial transition; normal resizes remain user-owned.
                    self.resize_initial(own, size)?;
                }
                SizeAck::Wait => {}
            }
            if Instant::now() >= deadline {
                return Err("Compositor did not acknowledge Pantry's initial floating size".into());
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }
}

impl super::Backend for Ipc {
    fn initial_size(&mut self, size: [i32; 2]) {
        self.initial_size = size.iter().all(|n| (1..=65536).contains(n)).then_some(size);
    }

    fn snapshot(&mut self, pid: u32, title: &str) -> Result<Option<Snapshot>, String> {
        let snapshot = self.observe(pid, title)?;
        if let Some(snapshot) = &snapshot {
            self.own = Some(Identity {
                pid,
                title: title.into(),
                id: snapshot.id.clone(),
            });
            self.last = Some(snapshot.clone());
        }
        Ok(snapshot)
    }

    fn configure(&mut self, id: &str, monitor: i64, at: Option<[i32; 2]>) -> Result<(), String> {
        let own = self
            .own
            .clone()
            .filter(|own| own.id == id)
            .ok_or("Window has not been authenticated by this observer")?;
        let target_name = self
            .last
            .as_ref()
            .and_then(|s| s.monitors.iter().find(|m| m.id == monitor))
            .map(|m| m.name.clone())
            .ok_or("Unknown Pantry target monitor")?;
        let mut current = self.own_snapshot(&own)?;
        if !current.monitors.iter().any(|m| m.name == target_name) {
            return Err("Pantry target monitor was disconnected".into());
        }
        match self.protocol {
            Protocol::Sway => {
                let initial_size = (at.is_none() && !self.floating)
                    .then_some(self.initial_size)
                    .flatten();
                let command = if at.is_none() {
                    sway_initial_command(id, self.floating, self.initial_size)?
                } else {
                    sway_command(id, at)?
                };
                sway_dispatch(&self.socket, &command)?;
                if let Some(size) = initial_size {
                    self.settle_initial_size(&own, size)?;
                }
            }
            Protocol::Niri => {
                let numeric_id = window_id(id)?;
                if !self.floating {
                    self.niri_action(
                        &json!({"Action":{"MoveWindowToFloating":{"id":numeric_id}}}),
                    )?;
                    if let Some(size) = self.initial_size {
                        self.resize_initial(&own, size)?;
                    }
                    let deadline = Instant::now() + Duration::from_millis(700);
                    loop {
                        if let Some(observed) = self.observe(own.pid, &own.title)? {
                            if observed.id != own.id {
                                return Err("Pantry's native window identity changed".into());
                            }
                            current = observed;
                            if self.floating {
                                break;
                            }
                        }
                        if Instant::now() >= deadline {
                            return Err("Niri did not float the Pantry window".into());
                        }
                        std::thread::sleep(Duration::from_millis(16));
                    }
                    if let Some(size) = self.initial_size {
                        self.settle_initial_size(&own, size)?;
                        current = self.own_snapshot(&own)?;
                    }
                }
                let current_name = current
                    .monitors
                    .iter()
                    .find(|m| m.id == current.monitor)
                    .map(|m| &m.name);
                if current_name != Some(&target_name) {
                    let workspace = self
                        .workspaces
                        .as_array()
                        .and_then(|workspaces| {
                            workspaces
                                .iter()
                                .find(|w| w["output"] == target_name && w["is_active"] == true)
                        })
                        .and_then(|w| w["id"].as_u64())
                        .ok_or("Niri target monitor has no active workspace")?;
                    // Unlike MoveWindowToMonitor, this action explicitly keeps
                    // focus on the original workspace when moving a focused shelf.
                    self.niri_action(&json!({"Action":{"MoveWindowToWorkspace":{
                        "window_id":numeric_id,"reference":{"Id":workspace},"focus":false}}}))?;
                    current = self.own_snapshot(&own)?;
                }
                if let Some(at) = at {
                    self.niri_action(&niri_move(id, current.at, at)?)?;
                }
            }
        }
        self.configured = true;
        Ok(())
    }
}

pub(super) fn connect() -> Result<Box<dyn super::Backend>, String> {
    let (variable, protocol) = if super::environment_desktop() == super::Desktop::Niri {
        ("NIRI_SOCKET", Protocol::Niri)
    } else {
        ("SWAYSOCK", Protocol::Sway)
    };
    let socket = std::env::var_os(variable)
        .map(PathBuf::from)
        .ok_or("Desktop IPC socket is unavailable")?;
    match protocol {
        Protocol::Sway => {
            let version = sway_request(&socket, 7, "")?;
            if version["human_readable"].as_str().is_none() || version["variant"] == "i3" {
                return Err("The IPC socket does not belong to Sway".into());
            }
        }
        Protocol::Niri => {
            if niri_request(&socket, &json!("Version"))?["Version"]
                .as_str()
                .is_none()
            {
                return Err("The IPC socket does not belong to Niri".into());
            }
        }
    }
    Ok(Box::new(Ipc {
        socket,
        protocol,
        own: None,
        last: None,
        workspaces: Value::Null,
        floating: false,
        initial_size: None,
        configured: false,
    }))
}

const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_millis(350);

#[derive(Debug, PartialEq, Eq)]
enum SizeAck {
    Resize,
    Wait,
    Ready,
}

fn size_ack(
    matched: &mut Option<Instant>,
    desired: [i32; 2],
    actual: [i32; 2],
    now: Instant,
) -> SizeAck {
    if desired != actual {
        *matched = None;
        return SizeAck::Resize;
    }
    let since = matched.get_or_insert(now);
    if now.saturating_duration_since(*since) >= Duration::from_millis(100) {
        SizeAck::Ready
    } else {
        SizeAck::Wait
    }
}

fn sway_dispatch(socket: &Path, command: &str) -> Result<(), String> {
    let reply = sway_request(socket, 0, command)?;
    let commands = reply
        .as_array()
        .ok_or("Invalid Sway command acknowledgement")?;
    if commands.is_empty() || commands.iter().any(|c| c["success"] != true) {
        return Err("Sway rejected Pantry's floating, sticky, or placement state".into());
    }
    Ok(())
}

fn sway_request(socket: &Path, kind: u32, command: &str) -> Result<Value, String> {
    use futures_lite::{AsyncReadExt, AsyncWriteExt};
    futures_lite::future::block_on(futures_lite::future::or(
        async {
            let mut stream = async_io::Async::<UnixStream>::connect(socket)
                .await
                .map_err(|_| "Cannot connect to Sway")?;
            let mut request = Vec::with_capacity(14 + command.len());
            request.extend_from_slice(b"i3-ipc");
            request.extend_from_slice(&(command.len() as u32).to_ne_bytes());
            request.extend_from_slice(&kind.to_ne_bytes());
            request.extend_from_slice(command.as_bytes());
            stream
                .write_all(&request)
                .await
                .map_err(|_| "Sway request failed")?;
            let mut header = [0; 14];
            stream
                .read_exact(&mut header)
                .await
                .map_err(|_| "Sway reply failed")?;
            if &header[..6] != b"i3-ipc"
                || u32::from_ne_bytes(header[10..14].try_into().unwrap()) != kind
            {
                return Err("Invalid Sway reply header".into());
            }
            let length = u32::from_ne_bytes(header[6..10].try_into().unwrap()) as usize;
            if length > MAX_RESPONSE {
                return Err("Sway reply exceeds limit".into());
            }
            let mut bytes = vec![0; length];
            stream
                .read_exact(&mut bytes)
                .await
                .map_err(|_| "Sway reply failed")?;
            serde_json::from_slice(&bytes).map_err(|_| "Invalid Sway JSON reply".into())
        },
        async {
            async_io::Timer::after(IPC_TIMEOUT).await;
            Err("Sway request timed out".into())
        },
    ))
}

fn niri_request(socket: &Path, request: &Value) -> Result<Value, String> {
    use futures_lite::{AsyncReadExt, AsyncWriteExt};
    futures_lite::future::block_on(futures_lite::future::or(
        async {
            let mut stream = async_io::Async::<UnixStream>::connect(socket)
                .await
                .map_err(|_| "Cannot connect to Niri")?;
            let mut request = serde_json::to_vec(request).map_err(|_| "Invalid Niri request")?;
            request.push(b'\n');
            stream
                .write_all(&request)
                .await
                .map_err(|_| "Niri request failed")?;
            let mut response = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let count = stream
                    .read(&mut chunk)
                    .await
                    .map_err(|_| "Niri reply failed")?;
                if count == 0 {
                    return Err("Niri closed without a reply".into());
                }
                let newline = chunk[..count].iter().position(|b| *b == b'\n');
                response.extend_from_slice(&chunk[..newline.unwrap_or(count)]);
                if response.len() > MAX_RESPONSE {
                    return Err("Niri reply exceeds limit".into());
                }
                if newline.is_some() {
                    break;
                }
            }
            let mut reply: Value =
                serde_json::from_slice(&response).map_err(|_| "Invalid Niri JSON reply")?;
            if let Some(reason) = reply["Err"].as_str() {
                return Err(format!(
                    "Niri rejected request: {}",
                    reason.chars().take(256).collect::<String>()
                ));
            }
            reply
                .as_object_mut()
                .and_then(|reply| reply.remove("Ok"))
                .ok_or_else(|| "Invalid Niri reply".into())
        },
        async {
            async_io::Timer::after(IPC_TIMEOUT).await;
            Err("Niri request timed out".into())
        },
    ))
}

const APP_ID: &str = "ing.ovenl.pantry";

#[derive(Clone, Copy, Deserialize)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    fn valid(self) -> bool {
        [self.x, self.y]
            .iter()
            .all(|n| n.unsigned_abs() <= 1_000_000)
            && [self.width, self.height]
                .iter()
                .all(|n| (1..=65536).contains(n))
    }
}

fn rect(value: &Value) -> Option<Rect> {
    serde_json::from_value(value.clone())
        .ok()
        .filter(|r: &Rect| r.valid())
}

// These IPCs already report rotated/scaled logical rectangles. Normalize them
// before passing them into the placement model, which otherwise applies those
// conversions to physical output metadata.
fn monitor(id: usize, name: &str, r: Rect, focused: bool, reserved: [i32; 4]) -> Option<Monitor> {
    let monitor = Monitor {
        id: i64::try_from(id).ok()?,
        name: name.into(),
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
        scale: 1.0,
        transform: 0,
        reserved,
        focused,
        disabled: false,
        mirror_of: String::new(),
    };
    monitor.valid().then_some(monitor)
}

fn find_node<'a>(node: &'a Value, test: &impl Fn(&Value) -> bool) -> Option<&'a Value> {
    if test(node) {
        return Some(node);
    }
    ["nodes", "floating_nodes"].into_iter().find_map(|key| {
        node[key]
            .as_array()?
            .iter()
            .find_map(|child| find_node(child, test))
    })
}

fn sway_window<'a>(
    node: &'a Value,
    output: Option<&'a str>,
    pid: u32,
    title: &str,
    floating: bool,
) -> Option<(&'a Value, &'a str, bool)> {
    let output = if node["type"] == "output" {
        node["name"].as_str()
    } else {
        output
    };
    if node["pid"].as_u64() == Some(u64::from(pid))
        && node["app_id"] == APP_ID
        && node["name"] == title
        && node["shell"] == "xdg_shell"
        && node["visible"] == true
        && node["id"].as_u64().is_some_and(|id| id > 0)
    {
        return Some((node, output?, floating));
    }
    ["nodes", "floating_nodes"].into_iter().find_map(|key| {
        node[key].as_array()?.iter().find_map(|child| {
            sway_window(
                child,
                output,
                pid,
                title,
                floating || key == "floating_nodes",
            )
        })
    })
}

fn sway_snapshot(
    tree: &Value,
    outputs: &Value,
    pid: u32,
    title: &str,
) -> Result<Option<Snapshot>, String> {
    let mut outputs: Vec<&Value> = outputs
        .as_array()
        .ok_or("Invalid Sway outputs")?
        .iter()
        .filter(|o| {
            o["active"] == true && o["name"].as_str().is_some() && rect(&o["rect"]).is_some()
        })
        .collect();
    outputs.sort_by_key(|o| o["name"].as_str().unwrap());
    let monitors: Vec<Monitor> = outputs
        .into_iter()
        .enumerate()
        .filter_map(|(id, o)| {
            let name = o["name"].as_str()?;
            let r = rect(&o["rect"])?;
            let node = find_node(tree, &|n| n["type"] == "output" && n["name"] == name);
            let focused = node.is_some_and(|n| find_node(n, &|n| n["focused"] == true).is_some());
            let workarea = node
                .and_then(|n| {
                    find_node(n, &|n| {
                        n["type"] == "workspace" && n["name"] == o["current_workspace"]
                    })
                })
                .and_then(|n| rect(&n["rect"]));
            let reserved = workarea.map_or([0; 4], |work| {
                [
                    (work.x - r.x).clamp(0, r.width),
                    (work.y - r.y).clamp(0, r.height),
                    (r.x + r.width - work.x - work.width).clamp(0, r.width),
                    (r.y + r.height - work.y - work.height).clamp(0, r.height),
                ]
            });
            monitor(id, name, r, focused, reserved)
        })
        .collect();
    let Some((own, output, _)) = sway_window(tree, None, pid, title, false) else {
        return Ok(None);
    };
    let Some(r) = rect(&own["rect"]) else {
        return Ok(None);
    };
    let Some(monitor) = monitors.iter().find(|m| m.name == output).map(|m| m.id) else {
        return Ok(None);
    };
    Ok(Some(Snapshot {
        id: own["id"].as_u64().unwrap().to_string(),
        at: [r.x, r.y],
        size: [r.width, r.height],
        monitor,
        monitors,
    }))
}

fn niri_snapshot(
    windows: &Value,
    outputs: &Value,
    workspaces: &Value,
    pid: u32,
    title: &str,
) -> Result<Option<Snapshot>, String> {
    let windows = windows.as_array().ok_or("Invalid Niri windows")?;
    let workspaces = workspaces.as_array().ok_or("Invalid Niri workspaces")?;
    let mut outputs: Vec<_> = outputs
        .as_object()
        .ok_or("Invalid Niri outputs")?
        .iter()
        .filter(|(_, o)| rect(&o["logical"]).is_some())
        .collect();
    outputs.sort_by_key(|(name, _)| *name);
    let monitors: Vec<Monitor> = outputs
        .into_iter()
        .enumerate()
        .filter_map(|(id, (name, o))| {
            let r = rect(&o["logical"])?;
            let focused = workspaces
                .iter()
                .any(|w| w["output"] == *name && w["is_focused"] == true);
            // Niri does not export layer-shell exclusive zones in its output IPC.
            // MoveFloatingWindow uses relative deltas so this missing work-area
            // origin cannot accumulate on every restore.
            monitor(id, name, r, focused, [0; 4])
        })
        .collect();
    let Some(own) = windows.iter().find(|w| {
        w["pid"].as_u64() == Some(u64::from(pid))
            && w["app_id"] == APP_ID
            && w["title"] == title
            && w["id"].as_u64().is_some()
    }) else {
        return Ok(None);
    };
    let Some(workspace) = workspaces
        .iter()
        .find(|w| w["id"] == own["workspace_id"] && w["is_active"] == true)
    else {
        return Ok(None);
    };
    let Some(output) = workspace["output"].as_str() else {
        return Ok(None);
    };
    let Some(monitor) = monitors.iter().find(|m| m.name == output) else {
        return Ok(None);
    };
    let layout = &own["layout"];
    let size = serde_json::from_value::<[i32; 2]>(layout["window_size"].clone())
        .ok()
        .filter(|size| size.iter().all(|s| (1..=65536).contains(s)));
    let mut tile =
        serde_json::from_value::<[f64; 2]>(layout["tile_pos_in_workspace_view"].clone()).ok();
    let offset = serde_json::from_value::<[f64; 2]>(layout["window_offset_in_tile"].clone()).ok();
    if tile.is_none() && own["is_floating"] == false {
        // A mapped tiled Niri window can have no position at all. This
        // provisional origin is used only to authenticate and perform the
        // first float. The coordinator refreshes after configure and never
        // captures or restores from this tiled observation.
        tile = offset.map(|offset| [-offset[0], -offset[1]]);
    }
    let (Some(size), Some(tile), Some(offset)) = (size, tile, offset) else {
        return Ok(None);
    };
    let at = [
        f64::from(monitor.x) + tile[0] + offset[0],
        f64::from(monitor.y) + tile[1] + offset[1],
    ];
    if at.iter().any(|v| !v.is_finite() || v.abs() > 1_000_000.0) {
        return Ok(None);
    }
    Ok(Some(Snapshot {
        id: own["id"].as_u64().unwrap().to_string(),
        at: at.map(|v| v.round() as i32),
        size,
        monitor: monitor.id,
        monitors,
    }))
}

fn window_id(id: &str) -> Result<u64, String> {
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid compositor window ID".into());
    }
    id.parse()
        .map_err(|_| "Invalid compositor window ID".into())
}

fn sway_command(id: &str, at: Option<[i32; 2]>) -> Result<String, String> {
    let id = window_id(id)?;
    if id == 0 {
        return Err("Invalid Sway container ID".into());
    }
    let mut command = format!("[con_id={id}] floating enable, sticky enable, border none");
    if let Some([x, y]) = at {
        if [x, y].iter().any(|n| n.unsigned_abs() > 1_000_000) {
            return Err("Invalid window position".into());
        }
        command.push_str(&format!(", move absolute position {x} px {y} px"));
    }
    Ok(command)
}

fn sway_initial_command(
    id: &str,
    floating: bool,
    size: Option<[i32; 2]>,
) -> Result<String, String> {
    let mut command = sway_command(id, None)?;
    if !floating && let Some([width, height]) = size {
        if [width, height].iter().any(|n| !(1..=65536).contains(n)) {
            return Err("Invalid requested viewport size".into());
        }
        command.push_str(&format!(", resize set width {width} px height {height} px"));
    }
    Ok(command)
}

fn niri_move(id: &str, current: [i32; 2], at: [i32; 2]) -> Result<Value, String> {
    let id = window_id(id)?;
    if current
        .iter()
        .chain(&at)
        .any(|n| n.unsigned_abs() > 1_000_000)
    {
        return Err("Invalid window position".into());
    }
    Ok(json!({"Action":{"MoveFloatingWindow":{"id":id,
        "x":{"AdjustFixed":f64::from(at[0])-f64::from(current[0])},
        "y":{"AdjustFixed":f64::from(at[1])-f64::from(current[1])}}}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        path::PathBuf,
        time::{Duration, Instant},
    };

    struct SocketFixture {
        path: PathBuf,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl SocketFixture {
        fn new(reply: impl FnOnce(UnixStream) + Send + 'static) -> Self {
            let path =
                std::env::temp_dir().join(format!("pantry-desktop-{}.sock", uuid::Uuid::new_v4()));
            let listener = UnixListener::bind(&path).unwrap();
            listener.set_nonblocking(true).unwrap();
            let worker = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            stream
                                .set_read_timeout(Some(Duration::from_secs(1)))
                                .unwrap();
                            reply(stream);
                            return;
                        }
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => panic!("IPC fixture did not receive a connection: {error}"),
                    }
                }
            });
            Self {
                path,
                worker: Some(worker),
            }
        }
        fn finish(mut self) {
            self.worker.take().unwrap().join().unwrap();
        }
    }

    impl Drop for SocketFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn sway_ipc_frames_the_request_and_reads_only_its_matching_reply() {
        let socket = SocketFixture::new(|mut stream| {
            let mut header = [0; 14];
            stream.read_exact(&mut header).unwrap();
            assert_eq!(&header[..6], b"i3-ipc");
            assert_eq!(u32::from_ne_bytes(header[6..10].try_into().unwrap()), 4);
            assert_eq!(u32::from_ne_bytes(header[10..].try_into().unwrap()), 0);
            let mut payload = [0; 4];
            stream.read_exact(&mut payload).unwrap();
            assert_eq!(&payload, b"test");
            let payload = b"[{\"success\":true}]";
            stream.write_all(b"i3-ipc").unwrap();
            stream
                .write_all(&(payload.len() as u32).to_ne_bytes())
                .unwrap();
            stream.write_all(&0_u32.to_ne_bytes()).unwrap();
            stream.write_all(payload).unwrap();
        });
        assert_eq!(
            sway_request(&socket.path, 0, "test").unwrap(),
            json!([{"success":true}])
        );
        socket.finish();
    }

    #[test]
    fn niri_ipc_reads_one_json_line_without_waiting_for_socket_close() {
        let socket = SocketFixture::new(|mut stream| {
            let mut request = [0; 10];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"\"Windows\"\n");
            stream.write_all(b"{\"Ok\":{\"Windows\":[]}}\n").unwrap();
            std::thread::sleep(Duration::from_millis(600));
        });
        let started = Instant::now();
        assert_eq!(
            niri_request(&socket.path, &json!("Windows")).unwrap(),
            json!({"Windows":[]})
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        socket.finish();
    }

    #[test]
    fn compositor_ipc_rejects_oversized_frames_and_negative_replies() {
        let socket = SocketFixture::new(|mut stream| {
            let mut request = [0; 14];
            stream.read_exact(&mut request).unwrap();
            stream.write_all(b"i3-ipc").unwrap();
            stream
                .write_all(&(2 * 1024 * 1024 + 1_u32).to_ne_bytes())
                .unwrap();
            stream.write_all(&4_u32.to_ne_bytes()).unwrap();
        });
        assert!(sway_request(&socket.path, 4, "").is_err());
        socket.finish();
        let socket = SocketFixture::new(|mut stream| {
            let mut request = [0; 10];
            stream.read_exact(&mut request).unwrap();
            stream
                .write_all(b"{\"Err\":\"permission denied\"}\n")
                .unwrap();
        });
        assert!(niri_request(&socket.path, &json!("Windows")).is_err());
        socket.finish();
    }

    #[test]
    fn compositor_ipc_deadline_does_not_depend_on_server_progress() {
        let socket = SocketFixture::new(|mut stream| {
            let mut request = [0; 14];
            stream.read_exact(&mut request).unwrap();
            std::thread::sleep(Duration::from_millis(700));
        });
        let started = Instant::now();
        assert!(sway_request(&socket.path, 4, "").is_err());
        assert!(started.elapsed() < Duration::from_millis(650));
        socket.finish();
    }

    fn sway_fixture() -> (Value, Value) {
        (
            json!({"type":"root","nodes":[{"type":"output","name":"DP-2","nodes":[
                {"type":"workspace","name":"2","rect":{"x":-1280,"y":30,"width":1280,"height":670},
                 "nodes":[{"type":"con","id":6,"pid":12,"app_id":"other","name":"Pantry · Main Shelf",
                           "visible":true,"shell":"xdg_shell","rect":{"x":-999,"y":99,"width":720,"height":240}}],
                 "floating_nodes":[{"type":"floating_con","nodes":[
                     {"type":"con","id":42,"pid":12,"app_id":"ing.ovenl.pantry","name":"Pantry · Main Shelf",
                      "visible":true,"focused":true,"shell":"xdg_shell","rect":{"x":-1000,"y":200,"width":720,"height":240}}
                 ]}]}
            ]}]}),
            json!([
                {"name":"DP-2","active":true,"scale":1.5,"transform":"90","current_workspace":"2",
                 "rect":{"x":-1280,"y":0,"width":1280,"height":720}},
                {"name":"DP-1","active":true,"scale":1.0,"transform":"normal","current_workspace":"1",
                 "rect":{"x":0,"y":0,"width":1920,"height":1080}}
            ]),
        )
    }

    #[test]
    fn sway_matches_only_own_native_window_and_normalizes_logical_output_workarea() {
        let (tree, outputs) = sway_fixture();
        let own = sway_snapshot(&tree, &outputs, 12, "Pantry · Main Shelf")
            .unwrap()
            .expect("the native own shelf is mapped");
        assert_eq!(own.id, "42");
        assert_eq!(own.at, [-1000, 200]);
        assert_eq!(own.size, [720, 240]);
        assert_eq!(own.monitor, 1);
        let output = &own.monitors[1];
        assert_eq!(output.name, "DP-2");
        assert_eq!((output.width, output.height), (1280, 720));
        assert_eq!(output.scale, 1.0);
        assert_eq!(output.transform, 0);
        assert_eq!(output.reserved, [0, 30, 0, 20]);
        assert!(output.focused);
        assert!(
            sway_snapshot(&tree, &outputs, 13, "Pantry · Main Shelf")
                .unwrap()
                .is_none()
        );
        assert!(
            sway_snapshot(&tree, &outputs, 12, "Pantry · Other")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sway_does_not_select_xwayland_or_unmapped_windows() {
        let (mut tree, outputs) = sway_fixture();
        let own = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][0]["nodes"][0];
        own["shell"] = json!("xwayland");
        assert!(
            sway_snapshot(&tree, &outputs, 12, "Pantry · Main Shelf")
                .unwrap()
                .is_none()
        );
        tree["nodes"][0]["nodes"][0]["floating_nodes"][0]["nodes"][0]["shell"] = json!("xdg_shell");
        tree["nodes"][0]["nodes"][0]["floating_nodes"][0]["nodes"][0]["visible"] = json!(false);
        assert!(
            sway_snapshot(&tree, &outputs, 12, "Pantry · Main Shelf")
                .unwrap()
                .is_none()
        );
    }

    fn niri_fixture() -> (Value, Value, Value) {
        (
            json!([
                {"id":5,"pid":13,"app_id":"ing.ovenl.pantry","title":"Pantry · Main Shelf","workspace_id":9,
                 "is_focused":false,"is_floating":true,"layout":{"tile_pos_in_workspace_view":[9.0,9.0],"window_offset_in_tile":[0.0,0.0],"window_size":[720,240]}},
                {"id":42,"pid":12,"app_id":"ing.ovenl.pantry","title":"Pantry · Main Shelf","workspace_id":9,
                 "is_focused":true,"is_floating":true,"layout":{"pos_in_scrolling_layout":null,"tile_size":[728.0,248.0],
                 "tile_pos_in_workspace_view":[200.0,100.0],"window_offset_in_tile":[4.0,4.0],"window_size":[720,240]}}
            ]),
            json!({"DP-2":{"name":"DP-2","logical":{"x":-1280,"y":0,"width":1280,"height":720,"scale":1.5,"transform":"90"}},
                   "DP-1":{"name":"DP-1","logical":{"x":0,"y":0,"width":1920,"height":1080,"scale":1.0,"transform":"Normal"}}}),
            json!([{"id":9,"idx":1,"name":null,"output":"DP-2","is_active":true,"is_focused":true,"active_window_id":42}]),
        )
    }

    #[test]
    fn niri_matches_own_window_and_combines_output_tile_and_geometry_offsets() {
        let (windows, outputs, workspaces) = niri_fixture();
        let own = niri_snapshot(&windows, &outputs, &workspaces, 12, "Pantry · Main Shelf")
            .unwrap()
            .expect("own shelf is mapped");
        assert_eq!(own.id, "42");
        assert_eq!(own.at, [-1076, 104]);
        assert_eq!(own.size, [720, 240]);
        assert_eq!(own.monitor, 1);
        assert_eq!(own.monitors[1].name, "DP-2");
        assert_eq!((own.monitors[1].width, own.monitors[1].height), (1280, 720));
        assert_eq!(own.monitors[1].scale, 1.0);
        assert_eq!(own.monitors[1].transform, 0);
        assert!(
            niri_snapshot(&windows, &outputs, &workspaces, 12, "Other")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn niri_skips_windows_without_known_geometry_or_visible_workspace() {
        let (mut windows, outputs, mut workspaces) = niri_fixture();
        windows[1]["layout"]["tile_pos_in_workspace_view"] = Value::Null;
        assert!(
            niri_snapshot(&windows, &outputs, &workspaces, 12, "Pantry · Main Shelf")
                .unwrap()
                .is_none()
        );
        windows[1]["layout"]["tile_pos_in_workspace_view"] = json!([200.0, 100.0]);
        workspaces[0]["is_active"] = json!(false);
        assert!(
            niri_snapshot(&windows, &outputs, &workspaces, 12, "Pantry · Main Shelf")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn sway_commands_target_numeric_container_and_preserve_focus() {
        assert_eq!(
            sway_command("42", Some([-1000, 200])).unwrap(),
            "[con_id=42] floating enable, sticky enable, border none, move absolute position -1000 px 200 px"
        );
        assert!(sway_command("42] kill;", None).is_err());
        assert!(sway_command("0", None).is_err());
    }

    #[test]
    fn niri_move_uses_deltas_to_avoid_unknown_panel_workarea_offsets() {
        assert_eq!(
            niri_move("42", [-1076, 104], [-1000, 200]).unwrap(),
            json!({"Action":{"MoveFloatingWindow":{"id":42,"x":{"AdjustFixed":76.0},"y":{"AdjustFixed":96.0}}}})
        );
        assert!(niri_move("42;", [0, 0], [0, 0]).is_err());
    }

    #[test]
    fn niri_can_bootstrap_tiled_windows_without_a_position_before_the_first_float() {
        // Niri 26.04 exports a usable position only after this tiled window
        // becomes floating. Exact ownership must still permit that first float.
        let (mut windows, outputs, workspaces) = niri_fixture();
        windows[1]["is_floating"] = json!(false);
        windows[1]["layout"]["tile_pos_in_workspace_view"] = Value::Null;
        windows[1]["layout"]["window_size"] = json!([616, 868]);
        let own = niri_snapshot(&windows, &outputs, &workspaces, 12, "Pantry · Main Shelf")
            .unwrap()
            .expect("exact owned tiled window must be eligible for floating");
        assert_eq!(own.id, "42");
        assert_eq!(own.at, [-1280, 0]);
        assert_eq!(own.size, [616, 868]);
    }

    #[test]
    fn a_newly_floating_shelf_uses_its_requested_viewport_once() {
        assert_eq!(
            sway_initial_command("42", false, Some([640, 400])).unwrap(),
            "[con_id=42] floating enable, sticky enable, border none, resize set width 640 px height 400 px"
        );
        assert_eq!(
            sway_initial_command("42", true, Some([640, 400])).unwrap(),
            "[con_id=42] floating enable, sticky enable, border none"
        );
        assert!(sway_initial_command("42", false, Some([0, 400])).is_err());
    }

    #[test]
    fn a_late_tiled_commit_resets_the_initial_floating_size_acknowledgement() {
        let now = Instant::now();
        let mut matched = None;
        assert_eq!(
            size_ack(&mut matched, [640, 400], [1280, 900], now),
            SizeAck::Resize
        );
        assert_eq!(
            size_ack(
                &mut matched,
                [640, 400],
                [640, 400],
                now + Duration::from_millis(16)
            ),
            SizeAck::Wait
        );
        assert_eq!(
            size_ack(
                &mut matched,
                [640, 400],
                [1280, 900],
                now + Duration::from_millis(32)
            ),
            SizeAck::Resize
        );
        assert_eq!(
            size_ack(
                &mut matched,
                [640, 400],
                [640, 400],
                now + Duration::from_millis(64)
            ),
            SizeAck::Wait
        );
        assert_eq!(
            size_ack(
                &mut matched,
                [640, 400],
                [640, 400],
                now + Duration::from_millis(100)
            ),
            SizeAck::Wait
        );
        assert_eq!(
            size_ack(
                &mut matched,
                [640, 400],
                [640, 400],
                now + Duration::from_millis(180)
            ),
            SizeAck::Ready
        );
    }
}

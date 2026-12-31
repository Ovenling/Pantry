//! Optional Wayfire IPC integration.
use super::Snapshot;
use crate::placement::Monitor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

const APP_ID: &str = "ing.ovenl.pantry";
const MAX_RESPONSE: usize = 1024 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_millis(350);

#[derive(Clone)]
struct Identity {
    pid: u32,
    title: String,
    id: String,
}

struct Ipc {
    socket: PathBuf,
    own: Option<Identity>,
    last: Option<Snapshot>,
}

pub(super) fn connect() -> Result<Box<dyn super::Backend>, String> {
    let socket = std::env::var_os("WAYFIRE_SOCKET")
        .map(PathBuf::from)
        .filter(|p| super::socket_exists(p))
        .ok_or("Wayfire IPC socket is unavailable; enable the ipc plugin")?;
    let methods = request(&socket, "list-methods", json!({}))?;
    let methods = methods["methods"]
        .as_array()
        .ok_or("Invalid Wayfire method list")?;
    for method in [
        "window-rules/list-views",
        "window-rules/list-outputs",
        "window-rules/configure-view",
        "wm-actions/set-always-on-top",
    ] {
        if !methods.iter().any(|v| v.as_str() == Some(method)) {
            return Err(format!(
                "Wayfire IPC method {method} is unavailable; enable ipc-rules and wm-actions"
            ));
        }
    }
    Ok(Box::new(Ipc {
        socket,
        own: None,
        last: None,
    }))
}

impl Ipc {
    fn observe(&self, pid: u32, title: &str) -> Result<Option<Snapshot>, String> {
        let views = request(&self.socket, "window-rules/list-views", json!({}))?;
        let outputs = request(&self.socket, "window-rules/list-outputs", json!({}))?;
        snapshot(&views, &outputs, pid, title)
    }
    fn authenticated(&self, own: &Identity) -> Result<Snapshot, String> {
        self.observe(own.pid, &own.title)?
            .filter(|s| s.id == own.id)
            .ok_or_else(|| {
                "Pantry's native window is no longer mapped or its identity changed".into()
            })
    }
    fn mutate(&self, own: &Identity, method: &str, data: Value) -> Result<(), String> {
        self.authenticated(own)?;
        let reply = request(&self.socket, method, data)?;
        if reply["result"] != "ok" {
            return Err("Wayfire did not acknowledge the window action".into());
        }
        Ok(())
    }
}
impl super::Backend for Ipc {
    fn snapshot(&mut self, pid: u32, title: &str) -> Result<Option<Snapshot>, String> {
        let found = self.observe(pid, title)?;
        if let Some(s) = &found {
            self.own = Some(Identity {
                pid,
                title: title.into(),
                id: s.id.clone(),
            });
            self.last = Some(s.clone());
        }
        Ok(found)
    }
    fn configure(&mut self, id: &str, monitor: i64, at: Option<[i32; 2]>) -> Result<(), String> {
        let own = self
            .own
            .clone()
            .filter(|o| o.id == id)
            .ok_or("Window has not been authenticated by this observer")?;
        let target = self
            .last
            .as_ref()
            .and_then(|s| s.monitors.iter().find(|m| m.id == monitor))
            .map(|m| m.name.clone())
            .ok_or("Unknown Pantry target monitor")?;
        let current = self.authenticated(&own)?;
        let output = current
            .monitors
            .iter()
            .find(|m| m.id == monitor && m.name == target)
            .ok_or("Pantry target monitor was disconnected")?;
        let numeric_id: u64 = id.parse().map_err(|_| "Invalid Wayfire window id")?;
        if let Some(at) = at {
            let x = at[0]
                .checked_sub(output.x)
                .ok_or("Invalid Wayfire position")?;
            let y = at[1]
                .checked_sub(output.y)
                .ok_or("Invalid Wayfire position")?;
            let geometry = json!({"x":x,"y":y,"width":current.size[0],"height":current.size[1]});
            self.mutate(
                &own,
                "window-rules/configure-view",
                json!({"id":numeric_id,"output_id":monitor,"geometry":geometry}),
            )?;
        } else {
            self.mutate(
                &own,
                "window-rules/configure-view",
                json!({"id":numeric_id,"sticky":true}),
            )?;
            self.mutate(
                &own,
                "wm-actions/set-always-on-top",
                json!({"view_id":numeric_id,"state":true}),
            )?;
        }
        Ok(())
    }
}

fn request(socket: &Path, method: &str, data: Value) -> Result<Value, String> {
    use futures_lite::{AsyncReadExt, AsyncWriteExt};
    futures_lite::future::block_on(futures_lite::future::or(
        async {
            let mut stream = async_io::Async::<UnixStream>::connect(socket)
                .await
                .map_err(|_| "Cannot connect to Wayfire")?;
            let payload = serde_json::to_vec(&json!({"method":method,"data":data}))
                .map_err(|_| "Invalid Wayfire request")?;
            if payload.len() > MAX_RESPONSE - 4 {
                return Err("Wayfire request exceeds limit".into());
            }
            let mut frame = (payload.len() as u32).to_ne_bytes().to_vec();
            frame.extend_from_slice(&payload);
            stream
                .write_all(&frame)
                .await
                .map_err(|_| "Wayfire request failed")?;
            let mut header = [0; 4];
            stream
                .read_exact(&mut header)
                .await
                .map_err(|_| "Wayfire reply failed")?;
            let length = u32::from_ne_bytes(header) as usize;
            if length > MAX_RESPONSE {
                return Err("Wayfire reply exceeds limit".into());
            }
            let mut body = vec![0; length];
            stream
                .read_exact(&mut body)
                .await
                .map_err(|_| "Wayfire reply failed")?;
            let reply: Value =
                serde_json::from_slice(&body).map_err(|_| "Invalid Wayfire JSON reply")?;
            if let Some(error) = reply.get("error") {
                return Err(format!(
                    "Wayfire rejected request: {}",
                    error
                        .as_str()
                        .unwrap_or("unknown error")
                        .chars()
                        .take(256)
                        .collect::<String>()
                ));
            }
            Ok(reply)
        },
        async {
            async_io::Timer::after(IPC_TIMEOUT).await;
            Err("Wayfire request timed out".into())
        },
    ))
}

#[derive(Clone, Copy, Deserialize)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}
fn rect(v: &Value) -> Option<Rect> {
    let r: Rect = serde_json::from_value(v.clone()).ok()?;
    ([r.x, r.y].iter().all(|n| n.unsigned_abs() <= 1_000_000)
        && [r.width, r.height].iter().all(|n| (1..=65536).contains(n)))
    .then_some(r)
}
fn snapshot(
    views: &Value,
    outputs: &Value,
    pid: u32,
    title: &str,
) -> Result<Option<Snapshot>, String> {
    let views = views.as_array().ok_or("Invalid Wayfire view list")?;
    let mut matches = views.iter().filter(|v| {
        v["pid"].as_u64() == Some(u64::from(pid))
            && v["app-id"] == APP_ID
            && v["title"] == title
            && v["mapped"] == true
            && v["role"] == "toplevel"
    });
    let Some(view) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err("Ambiguous Pantry window identity".into());
    }
    // Wayfire 0.10 cannot request untile via configure-view. Do not save or
    // reposition tiled/fullscreen geometry as though it were floating.
    if view["tiled-edges"].as_i64().unwrap_or(0) != 0 || view["fullscreen"] == true {
        return Err("Wayfire cannot restore placement for tiled or fullscreen shelves".into());
    }
    let id = view["id"].as_u64().ok_or("Invalid Wayfire window id")?;
    let output_id = view["output-id"]
        .as_i64()
        .ok_or("Invalid Wayfire output id")?;
    let mut monitors = Vec::new();
    for output in outputs.as_array().ok_or("Invalid Wayfire output list")? {
        let Some(id) = output["id"].as_i64() else {
            continue;
        };
        let Some(name) = output["name"].as_str().filter(|n| !n.is_empty()) else {
            continue;
        };
        let (Some(g), Some(w)) = (rect(&output["geometry"]), rect(&output["workarea"])) else {
            continue;
        };
        if w.x < 0
            || w.y < 0
            || i64::from(w.x) + i64::from(w.width) > i64::from(g.width)
            || i64::from(w.y) + i64::from(w.height) > i64::from(g.height)
        {
            continue;
        }
        let monitor = Monitor {
            id,
            name: name.into(),
            x: g.x,
            y: g.y,
            width: g.width,
            height: g.height,
            scale: 1.0,
            transform: 0,
            reserved: [w.x, w.y, g.width - w.x - w.width, g.height - w.y - w.height],
            focused: false,
            disabled: false,
            mirror_of: String::new(),
        };
        if monitor.valid() {
            monitors.push(monitor);
        }
    }
    let Some(output) = monitors.iter().find(|m| m.id == output_id) else {
        return Ok(None);
    };
    // base-geometry is the current surface root in output coordinates;
    // `geometry` is pending transaction state and may precede client commit.
    let Some(base) = rect(&view["base-geometry"]) else {
        return Ok(None);
    };
    let Some(x) = output.x.checked_add(base.x) else {
        return Ok(None);
    };
    let Some(y) = output.y.checked_add(base.y) else {
        return Ok(None);
    };
    Ok(Some(Snapshot {
        id: id.to_string(),
        at: [x, y],
        size: [base.width, base.height],
        monitor: output_id,
        monitors,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_own_mapped_view_and_uses_applied_geometry_and_output_workarea() {
        let views = json!([
            {"id": 6, "pid": 12, "app-id": "other", "title": "Pantry · Main Shelf", "mapped": true, "role": "toplevel", "output-id": 2},
            {"id": 42, "pid": 12, "app-id": "ing.ovenl.pantry", "title": "Pantry · Main Shelf", "mapped": true, "role": "toplevel", "output-id": 2,
             "geometry": {"x": 250, "y": 400, "width": 720, "height": 240},
             "base-geometry": {"x": 200, "y": 120, "width": 720, "height": 240}}
        ]);
        let outputs = json!([{"id": 2, "name": "DP-2", "geometry": {"x": -1000, "y": 0, "width": 1000, "height": 800},
            "workarea": {"x": 0, "y": 30, "width": 1000, "height": 750}}]);
        let found = snapshot(&views, &outputs, 12, "Pantry · Main Shelf")
            .unwrap()
            .unwrap();
        assert_eq!(found.id, "42");
        assert_eq!(found.at, [-800, 120]);
        assert_eq!(found.size, [720, 240]);
        assert_eq!(found.monitor, 2);
        assert_eq!(found.monitors[0].reserved, [0, 30, 0, 20]);
    }

    fn fixture() -> (Value, Value) {
        (
            json!([{ "id":42, "pid":12, "app-id":APP_ID, "title":"Shelf", "mapped":true,
            "role":"toplevel", "output-id":2, "tiled-edges":0, "fullscreen":false,
            "base-geometry":{"x":200,"y":120,"width":720,"height":240} }]),
            json!([{ "id":2, "name":"DP-2", "geometry":{"x":-1000,"y":0,"width":1000,"height":800},
            "workarea":{"x":0,"y":30,"width":1000,"height":750} }]),
        )
    }

    #[test]
    fn rejects_ambiguous_or_tiled_views_and_skips_unmapped_views() {
        let (mut views, outputs) = fixture();
        let duplicate = views[0].clone();
        views.as_array_mut().unwrap().push(duplicate);
        assert!(snapshot(&views, &outputs, 12, "Shelf").is_err());
        views.as_array_mut().unwrap().pop();
        views[0]["mapped"] = json!(false);
        assert!(snapshot(&views, &outputs, 12, "Shelf").unwrap().is_none());
        views[0]["mapped"] = json!(true);
        views[0]["tiled-edges"] = json!(15);
        assert!(snapshot(&views, &outputs, 12, "Shelf").is_err());
        views[0]["tiled-edges"] = json!(0);
        views[0]["pid"] = json!(13);
        assert!(snapshot(&views, &outputs, 12, "Shelf").unwrap().is_none());
    }

    #[test]
    fn mapped_unsupported_states_fail_promptly_instead_of_waiting_for_mapping() {
        for fullscreen in [false, true] {
            let (mut views, outputs) = fixture();
            views[0]["tiled-edges"] = json!(if fullscreen { 0 } else { 15 });
            views[0]["fullscreen"] = json!(fullscreen);
            assert!(
                snapshot(&views, &outputs, 12, "Shelf")
                    .unwrap_err()
                    .contains("placement")
            );
        }
    }

    #[test]
    fn rejects_invalid_geometry_and_workarea() {
        let (mut views, mut outputs) = fixture();
        views[0]["base-geometry"]["width"] = json!(0);
        assert!(snapshot(&views, &outputs, 12, "Shelf").unwrap().is_none());
        views[0]["base-geometry"]["width"] = json!(720);
        outputs[0]["workarea"]["width"] = json!(1001);
        assert!(snapshot(&views, &outputs, 12, "Shelf").unwrap().is_none());
        assert!(snapshot(&json!({}), &outputs, 12, "Shelf").is_err());
    }

    fn socket_fixture(
        reply: impl FnOnce(std::os::unix::net::UnixStream) + Send + 'static,
    ) -> (PathBuf, std::thread::JoinHandle<()>) {
        use std::os::unix::net::UnixListener;
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "pantry-wf-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let listener = UnixListener::bind(&path).unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            reply(stream);
        });
        (path, handle)
    }

    #[test]
    fn ipc_frames_and_reads_a_response_without_waiting_for_close() {
        use std::io::{Read, Write};
        let (path, thread) = socket_fixture(|mut stream| {
            let mut header = [0; 4];
            stream.read_exact(&mut header).unwrap();
            let mut body = vec![0; u32::from_ne_bytes(header) as usize];
            stream.read_exact(&mut body).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"method":"list-methods","data":{}})
            );
            let reply = br#"{"methods":[]}"#;
            stream
                .write_all(&(reply.len() as u32).to_ne_bytes())
                .unwrap();
            stream.write_all(reply).unwrap();
        });
        assert_eq!(
            request(&path, "list-methods", json!({})).unwrap(),
            json!({"methods":[]})
        );
        thread.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn ipc_rejects_oversized_malformed_and_error_replies() {
        use std::io::{Read, Write};
        for body in [
            None,
            Some(b"not-json".as_slice()),
            Some(br#"{"error":"denied"}"#.as_slice()),
        ] {
            let (path, thread) = socket_fixture(move |mut stream| {
                let mut header = [0; 4];
                stream.read_exact(&mut header).unwrap();
                let mut request = vec![0; u32::from_ne_bytes(header) as usize];
                stream.read_exact(&mut request).unwrap();
                let len = body.map_or(MAX_RESPONSE + 1, |b| b.len());
                stream.write_all(&(len as u32).to_ne_bytes()).unwrap();
                if let Some(b) = body {
                    stream.write_all(b).unwrap();
                }
            });
            assert!(request(&path, "test", json!({})).is_err());
            thread.join().unwrap();
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn ipc_deadline_is_absolute_even_if_server_stalls_mid_reply() {
        use std::io::{Read, Write};
        let (path, thread) = socket_fixture(|mut stream| {
            let mut header = [0; 4];
            stream.read_exact(&mut header).unwrap();
            let mut request = vec![0; u32::from_ne_bytes(header) as usize];
            stream.read_exact(&mut request).unwrap();
            stream.write_all(&100_u32.to_ne_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(600));
        });
        let started = std::time::Instant::now();
        assert!(
            request(&path, "test", json!({}))
                .unwrap_err()
                .contains("timed out")
        );
        assert!(started.elapsed() < Duration::from_millis(550));
        thread.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn mutations_reauthenticate_and_never_request_focus() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        let (views, outputs) = fixture();
        let initial = snapshot(&views, &outputs, 12, "Shelf").unwrap().unwrap();
        let path = std::env::temp_dir().join(format!("pantry-wf-mutate-{}", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            let mut methods = Vec::new();
            for _ in 0..8 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut hdr = [0; 4];
                stream.read_exact(&mut hdr).unwrap();
                let mut bytes = vec![0; u32::from_ne_bytes(hdr) as usize];
                stream.read_exact(&mut bytes).unwrap();
                let msg: Value = serde_json::from_slice(&bytes).unwrap();
                let method = msg["method"].as_str().unwrap();
                let response = match method {
                    "window-rules/list-views" => views.clone(),
                    "window-rules/list-outputs" => outputs.clone(),
                    "window-rules/configure-view" => {
                        assert_eq!(msg["data"], json!({"id":42,"sticky":true}));
                        json!({"result":"ok"})
                    }
                    "wm-actions/set-always-on-top" => {
                        assert_eq!(msg["data"], json!({"view_id":42,"state":true}));
                        json!({"result":"ok"})
                    }
                    _ => panic!("unexpected method {method}"),
                };
                methods.push(method.to_string());
                let body = serde_json::to_vec(&response).unwrap();
                stream
                    .write_all(&(body.len() as u32).to_ne_bytes())
                    .unwrap();
                stream.write_all(&body).unwrap();
            }
            methods
        });
        let mut ipc = Ipc {
            socket: path.clone(),
            own: Some(Identity {
                pid: 12,
                title: "Shelf".into(),
                id: "42".into(),
            }),
            last: Some(initial),
        };
        super::super::Backend::configure(&mut ipc, "42", 2, None).unwrap();
        let methods = worker.join().unwrap();
        assert_eq!(
            methods
                .iter()
                .filter(|m| m.as_str() == "window-rules/list-views")
                .count(),
            3
        );
        assert!(!methods.iter().any(|m| m.contains("focus")));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn stale_identity_prevents_mutation() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        let (mut views, outputs) = fixture();
        let initial = snapshot(&views, &outputs, 12, "Shelf").unwrap().unwrap();
        views[0]["id"] = json!(99);
        let path = std::env::temp_dir().join(format!("pantry-wf-stale-{}", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            for response in [views, outputs] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut hdr = [0; 4];
                stream.read_exact(&mut hdr).unwrap();
                let mut body = vec![0; u32::from_ne_bytes(hdr) as usize];
                stream.read_exact(&mut body).unwrap();
                let bytes = serde_json::to_vec(&response).unwrap();
                stream
                    .write_all(&(bytes.len() as u32).to_ne_bytes())
                    .unwrap();
                stream.write_all(&bytes).unwrap();
            }
        });
        let mut ipc = Ipc {
            socket: path.clone(),
            own: Some(Identity {
                pid: 12,
                title: "Shelf".into(),
                id: "42".into(),
            }),
            last: Some(initial),
        };
        assert!(super::super::Backend::configure(&mut ipc, "42", 2, None).is_err());
        worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

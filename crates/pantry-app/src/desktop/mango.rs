//! Mango 0.16's targeted, line-oriented JSON IPC.
use super::{Backend, Snapshot};
use crate::placement::Monitor;
use serde_json::Value;
use std::{
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

const APP_ID: &str = "ing.ovenl.pantry";
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_millis(350);

struct Mango {
    socket: PathBuf,
    own: Option<(u32, String, String)>,
}

pub(super) fn connect() -> Result<Box<dyn Backend>, String> {
    let socket = std::env::var_os("MANGO_INSTANCE_SIGNATURE")
        .map(PathBuf::from)
        .ok_or("Mango IPC socket is unavailable")?;
    if !super::socket_exists(&socket) {
        return Err("Mango IPC socket is unavailable".into());
    }
    let version = request(&socket, "get version")?;
    if !version["version"].as_str().is_some_and(safe_version) {
        return Err("Mango 0.16.2 or newer is required for safe targeted commands".into());
    }
    Ok(Box::new(Mango { socket, own: None }))
}

// 0.16.0 falls back to the focused client if a target disappears between
// observation and dispatch. 0.16.2 rejects a missing target instead.
fn safe_version(version: &str) -> bool {
    // Upstream meson reports releases as "0.16.2(release)" and Git builds
    // as "0.16.2(<short commit>)". Reject unknown/prerelease metadata.
    let version = if let Some((version, build)) = version.split_once('(') {
        let Some(build) = build.strip_suffix(')') else {
            return false;
        };
        if build != "release"
            && !((7..=40).contains(&build.len()) && build.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return false;
        }
        version
    } else {
        version
    };
    let mut parts = version.trim_start_matches('v').split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Ok(major), Ok(minor), Ok(patch)) = (
        major.parse::<u32>(),
        minor.parse::<u32>(),
        patch.parse::<u32>(),
    ) else {
        return false;
    };
    (major, minor, patch) >= (0, 16, 2)
}

fn request(socket: &Path, command: &str) -> Result<Value, String> {
    use futures_lite::{AsyncReadExt, AsyncWriteExt};
    futures_lite::future::block_on(futures_lite::future::or(
        async {
            let mut stream = async_io::Async::<UnixStream>::connect(socket)
                .await
                .map_err(|_| "Cannot connect to Mango")?;
            stream
                .write_all(format!("{command}\n").as_bytes())
                .await
                .map_err(|_| "Mango request failed")?;
            let mut response = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let n = stream
                    .read(&mut chunk)
                    .await
                    .map_err(|_| "Mango reply failed")?;
                if n == 0 {
                    return Err("Incomplete Mango reply".into());
                }
                let end = chunk[..n].iter().position(|b| *b == b'\n').unwrap_or(n);
                if response.len() + end > MAX_RESPONSE {
                    return Err("Mango reply exceeds limit".into());
                }
                response.extend_from_slice(&chunk[..end]);
                if end < n {
                    break;
                }
            }
            let value: Value =
                serde_json::from_slice(&response).map_err(|_| "Invalid Mango JSON reply")?;
            if value.get("error").is_some() {
                return Err("Mango rejected the request".into());
            }
            Ok(value)
        },
        async {
            async_io::Timer::after(TIMEOUT).await;
            Err("Mango request timed out".into())
        },
    ))
}

fn client_id(id: &str) -> Result<i32, String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid Mango client ID".into());
    }
    id.parse::<i32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "Invalid Mango client ID".into())
}

fn select_client<'a>(
    clients: &'a Value,
    pid: u32,
    title: &str,
) -> Result<Option<&'a Value>, String> {
    let clients = clients["clients"]
        .as_array()
        .ok_or("Invalid Mango clients")?;
    let mut matched = clients.iter().filter(|c| {
        c["pid"].as_u64() == Some(u64::from(pid))
            && c["appid"] == APP_ID
            && c["title"] == title
            && c["is_xwayland"] == false
            && c["is_visible"] == true
            && c["is_minimized"] == false
    });
    let first = matched.next();
    if matched.next().is_some() {
        return Err("Ambiguous Mango window identity".into());
    }
    Ok(first)
}

fn number(v: &Value, name: &str) -> Option<i32> {
    i32::try_from(v[name].as_i64()?).ok()
}

fn parse_snapshot(
    clients: &Value,
    monitors: &Value,
    pid: u32,
    title: &str,
) -> Result<Option<Snapshot>, String> {
    let Some(c) = select_client(clients, pid, title)? else {
        return Ok(None);
    };
    let Some(id) = c["id"]
        .as_u64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n > 0)
    else {
        return Ok(None);
    };
    let Some(name) = c["monitor"].as_str() else {
        return Ok(None);
    };
    let all = monitors["monitors"]
        .as_array()
        .ok_or("Invalid Mango monitors")?;
    let mut matching = all.iter().filter(|m| m["name"] == name);
    let Some(m) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some() {
        return Err("Ambiguous Mango monitor".into());
    }
    let Some((x, y, width, height)) = number(m, "x")
        .zip(number(m, "y"))
        .zip(number(m, "width").zip(number(m, "height")))
        .map(|((x, y), (w, h))| (x, y, w, h))
    else {
        return Ok(None);
    };
    // Mango exports logical output geometry, but neither workarea nor frame extents.
    // Exposing just the current output prevents a restore using focus-changing tagmon.
    let monitor = Monitor {
        id: 0,
        name: name.into(),
        x,
        y,
        width,
        height,
        scale: 1.0,
        transform: 0,
        reserved: [0; 4],
        focused: true,
        disabled: false,
        mirror_of: String::new(),
    };
    if !monitor.valid() {
        return Ok(None);
    }
    let Some((x, y, w, h)) = number(c, "x")
        .zip(number(c, "y"))
        .zip(number(c, "width").zip(number(c, "height")))
        .map(|((x, y), (w, h))| (x, y, w, h))
    else {
        return Ok(None);
    };
    if x.unsigned_abs() > 1_000_000
        || y.unsigned_abs() > 1_000_000
        || !(1..=65536).contains(&w)
        || !(1..=65536).contains(&h)
    {
        return Ok(None);
    }
    Ok(Some(Snapshot {
        id: id.to_string(),
        at: [x, y],
        size: [w, h],
        monitor: 0,
        monitors: vec![monitor],
    }))
}

fn move_command(id: &str, from: [i32; 2], to: [i32; 2]) -> Result<String, String> {
    let id = client_id(id)?;
    if from.iter().chain(&to).any(|v| v.unsigned_abs() > 1_000_000) {
        return Err("Invalid Mango position".into());
    }
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    Ok(format!("dispatch movewin,{dx:+},{dy:+} client,{id}"))
}

impl Mango {
    fn observe(&self, pid: u32, title: &str) -> Result<(Option<Snapshot>, Value), String> {
        let clients = request(&self.socket, "get all-clients")?;
        let monitors = request(&self.socket, "get all-monitors")?;
        let snapshot = parse_snapshot(&clients, &monitors, pid, title)?;
        Ok((snapshot, clients))
    }
    fn current(&self, id: &str) -> Result<(Snapshot, Value), String> {
        let (pid, title, own_id) = self
            .own
            .as_ref()
            .ok_or("Mango window identity unavailable")?;
        if id != own_id {
            return Err("Mango window identity changed".into());
        }
        let (snapshot, clients) = self.observe(*pid, title)?;
        let s = snapshot
            .filter(|s| s.id == id)
            .ok_or("Mango window is no longer mapped")?;
        let c = select_client(&clients, *pid, title)?
            .ok_or("Mango window is no longer mapped")?
            .clone();
        if c["is_fullscreen"] != false || c["is_maximized"] != false {
            return Err("Mango window cannot be managed in its current state".into());
        }
        Ok((s, c))
    }
    fn action(&self, command: &str) -> Result<(), String> {
        if request(&self.socket, command)?["success"] != true {
            return Err("Mango did not acknowledge the action".into());
        }
        Ok(())
    }
}

impl Backend for Mango {
    fn snapshot(&mut self, pid: u32, title: &str) -> Result<Option<Snapshot>, String> {
        let (s, _) = self.observe(pid, title)?;
        if let Some(s) = &s {
            self.own = Some((pid, title.into(), s.id.clone()));
        }
        Ok(s)
    }
    fn configure(&mut self, id: &str, monitor: i64, at: Option<[i32; 2]>) -> Result<(), String> {
        client_id(id)?;
        for (field, command) in [
            ("is_floating", "togglefloating"),
            ("is_global", "toggleglobal"),
            ("is_overlay", "toggleoverlay"),
        ] {
            let (_, c) = self.current(id)?;
            match c[field].as_bool() {
                Some(true) => {}
                Some(false) => {
                    self.action(&format!("dispatch {command} client,{id}"))?;
                    let (_, updated) = self.current(id)?;
                    if updated[field] != true {
                        return Err(format!("Mango did not set {field}"));
                    }
                }
                None => return Err("Invalid Mango window state".into()),
            }
        }
        if let Some(at) = at {
            let (s, _) = self.current(id)?;
            let m = &s.monitors[0];
            if monitor != s.monitor
                || at[0] < m.x
                || at[1] < m.y
                || i64::from(at[0]) > i64::from(m.x) + i64::from((m.width - s.size[0]).max(0))
                || i64::from(at[1]) > i64::from(m.y) + i64::from((m.height - s.size[1]).max(0))
            {
                return Err("Mango target is outside the current output".into());
            }
            if at != s.at {
                self.action(&move_command(id, s.at, at)?)?;
            }
        } else if monitor != 0 {
            return Err("Invalid Mango monitor".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upstream_release_and_commit_metadata_preserve_the_fixed_version_guard() {
        for version in ["0.16.2(release)", "v0.16.2(abcdef0)"] {
            assert!(safe_version(version), "Rejected fixed version: {version}");
        }
        for version in [
            "0.16.0(release)",
            "0.16.1(abcdef0)",
            "0.16.2(rc1)",
            "0.16.2-rc1",
        ] {
            assert!(
                !safe_version(version),
                "Accepted unsafe/unknown version: {version}"
            );
        }
    }
    use std::{
        io::{Read, Write},
        os::unix::net::UnixListener,
        time::Instant,
    };

    fn fixture() -> (Value, Value) {
        (
            json!({"clients":[{"id":42,"pid":12,"appid":"ing.ovenl.pantry",
            "title":"Pantry · Main Shelf","monitor":"DP-2","is_xwayland":false,
            "is_visible":true,"is_minimized":false,"is_fullscreen":false,
            "is_maximized":false,"is_floating":true,"is_global":true,"is_overlay":true,
            "x":-1000,"y":200,"width":720,"height":240}]}),
            json!({"monitors":[{"name":"DP-2","active":true,"x":-1280,"y":0,
             "width":1280,"height":720,"scale":1.5},
             {"name":"DP-1","active":false,"x":0,"y":0,"width":1920,"height":1080}]}),
        )
    }
    #[test]
    fn rejects_versions_that_can_dispatch_to_the_wrong_client() {
        assert!(!safe_version("0.16.0"));
        assert!(!safe_version("0.16.1"));
        assert!(!safe_version("0.16.2-dev"));
        assert!(safe_version("0.16.2"));
        assert!(safe_version("0.17.0"));
    }
    #[test]
    fn snapshot_identifies_the_owned_visible_native_window() {
        let (clients, monitors) = fixture();
        let s = parse_snapshot(&clients, &monitors, 12, "Pantry · Main Shelf")
            .unwrap()
            .expect("owned window");
        assert_eq!(s.id, "42");
        assert_eq!(s.at, [-1000, 200]);
        assert_eq!(s.size, [720, 240]);
        assert_eq!(s.monitors.len(), 1);
        assert_eq!(s.monitors[0].name, "DP-2");
        assert_eq!(s.monitors[0].scale, 1.0);
    }
    #[test]
    fn movement_uses_signed_deltas_and_an_explicit_client() {
        assert_eq!(
            move_command("42", [-1000, 200], [-1100, 300]).unwrap(),
            "dispatch movewin,-100,+100 client,42"
        );
        assert!(move_command("42;kill", [0, 0], [1, 1]).is_err());
        assert!(move_command("2147483648", [0, 0], [1, 1]).is_err());
    }
    #[test]
    fn rejects_wrong_identity_hidden_ambiguous_and_invalid_geometry() {
        let (clients, monitors) = fixture();
        for (key, value) in [
            ("pid", json!(13)),
            ("appid", json!("other")),
            ("title", json!("other")),
            ("is_xwayland", json!(true)),
            ("is_visible", json!(false)),
            ("is_minimized", json!(true)),
            ("id", json!(0)),
            ("width", json!(0)),
            ("x", json!(1000001)),
        ] {
            let mut changed = clients.clone();
            changed["clients"][0][key] = value;
            assert!(
                parse_snapshot(&changed, &monitors, 12, "Pantry · Main Shelf")
                    .unwrap()
                    .is_none(),
                "{key}"
            );
        }
        let mut changed = clients.clone();
        changed["clients"]
            .as_array_mut()
            .unwrap()
            .push(clients["clients"][0].clone());
        assert!(parse_snapshot(&changed, &monitors, 12, "Pantry · Main Shelf").is_err());
    }
    fn socket(
        reply: impl FnOnce(UnixStream) + Send + 'static,
    ) -> (PathBuf, std::thread::JoinHandle<()>) {
        let path = std::env::temp_dir().join(format!("pantry-mango-{}.sock", uuid::Uuid::new_v4()));
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            reply(stream);
        });
        (path, worker)
    }
    #[test]
    fn request_reads_one_line_and_rejects_errors_and_oversize() {
        let (path, worker) = socket(|mut s| {
            let mut b = [0; 16];
            s.read_exact(&mut b).unwrap();
            assert_eq!(&b, b"get all-clients\n");
            s.write_all(b"{\"clients\":[]}\n").unwrap();
            std::thread::sleep(Duration::from_millis(500));
        });
        let start = Instant::now();
        assert_eq!(
            request(&path, "get all-clients").unwrap(),
            json!({"clients":[]})
        );
        assert!(start.elapsed() < Duration::from_millis(450));
        worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
        let (path, worker) = socket(|mut s| {
            let mut b = [0; 12];
            s.read_exact(&mut b).unwrap();
            s.write_all(b"{\"error\":\"bad\"}\n").unwrap();
        });
        assert!(request(&path, "get version").is_err());
        worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
        let (path, worker) = socket(|mut s| {
            let mut b = [0; 12];
            s.read_exact(&mut b).unwrap();
            let _ = s.write_all(&vec![b'x'; MAX_RESPONSE + 1]);
        });
        assert!(request(&path, "get version").is_err());
        worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn request_has_an_absolute_deadline() {
        let (path, worker) = socket(|mut s| {
            let mut b = [0; 12];
            s.read_exact(&mut b).unwrap();
            for _ in 0..10 {
                if s.write_all(b" ").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(90));
            }
        });
        let start = Instant::now();
        assert!(request(&path, "get version").is_err());
        assert!(start.elapsed() < Duration::from_millis(650));
        worker.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn configure_refreshes_identity_and_uses_only_targeted_nonfocus_actions() {
        use std::io::{BufRead, BufReader};
        let path = std::env::temp_dir().join(format!("pantry-mango-{}.sock", uuid::Uuid::new_v4()));
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut clients, monitors) = fixture();
            for field in ["is_floating", "is_global", "is_overlay"] {
                clients["clients"][0][field] = json!(false);
            }
            let mut actions = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut command = String::new();
                BufReader::new(&stream).read_line(&mut command).unwrap();
                let response = match command.trim() {
                    "get all-clients" => clients.clone(),
                    "get all-monitors" => monitors.clone(),
                    cmd => {
                        actions.push(cmd.to_string());
                        let field = if cmd == "dispatch togglefloating client,42" {
                            "is_floating"
                        } else if cmd == "dispatch toggleglobal client,42" {
                            "is_global"
                        } else if cmd == "dispatch toggleoverlay client,42" {
                            "is_overlay"
                        } else {
                            panic!("unexpected command {cmd}")
                        };
                        clients["clients"][0][field] = json!(true);
                        json!({"success":true})
                    }
                };
                writeln!(stream, "{response}").unwrap();
                if actions.len() == 3
                    && clients["clients"][0]["is_overlay"] == true
                    && command.trim() == "get all-monitors"
                {
                    break;
                }
            }
            actions
        });
        let mut mango = Mango {
            socket: path.clone(),
            own: Some((12, "Pantry · Main Shelf".into(), "42".into())),
        };
        assert!(mango.configure("43", 0, None).is_err());
        mango.configure("42", 0, None).unwrap();
        assert_eq!(
            worker.join().unwrap(),
            vec![
                "dispatch togglefloating client,42",
                "dispatch toggleglobal client,42",
                "dispatch toggleoverlay client,42"
            ]
        );
        std::fs::remove_file(path).unwrap();
    }
}

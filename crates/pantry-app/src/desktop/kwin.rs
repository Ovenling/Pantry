//! KWin's temporary native scripting API, scoped to this process's shelf windows.

use crate::placement::Monitor;
use serde::Deserialize;
use serde_json::json;
use std::{
    fs::{self, DirBuilder, OpenOptions},
    future::Future,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_millis(500);
const RESPONSE_LIMIT: usize = 1024 * 1024;
const REPLY_PATH: &str = "/ing/ovenl/pantry/kwin";
const REPLY_INTERFACE: &str = "ing.ovenl.pantry.kwin";
const SCRIPT: &str = include_str!("kwin.js");

#[derive(Deserialize)]
struct Client {
    id: String,
    pid: u32,
    app: String,
    title: String,
    managed: bool,
    deleted: bool,
    at: [i32; 2],
    size: [i32; 2],
    monitor: i64,
}

#[derive(Deserialize)]
struct SnapshotReply {
    client: Option<Client>,
    monitors: Vec<Monitor>,
}

fn parse_snapshot(text: &str, pid: u32, title: &str) -> Result<Option<super::Snapshot>, String> {
    if text.len() > RESPONSE_LIMIT {
        return Err("KWin response exceeds limit".into());
    }
    let reply: SnapshotReply =
        serde_json::from_str(text).map_err(|_| "Invalid KWin window response")?;
    let Some(client) = reply.client else {
        return Ok(None);
    };
    if client.pid != pid
        || client.app != "ing.ovenl.pantry"
        || client.title != title
        || !client.managed
        || client.deleted
        || !(client.id.len() == 36 || client.id.len() == 38)
        || uuid::Uuid::try_parse(&client.id).is_err()
        || client
            .at
            .iter()
            .any(|value| value.unsigned_abs() > 1_000_000)
        || client.size.iter().any(|value| !(1..=65536).contains(value))
        || reply.monitors.len() > 64
        || !reply.monitors.iter().any(|monitor| {
            monitor.valid()
                && monitor.id == client.monitor
                && monitor.scale == 1.0
                && monitor.transform == 0
        })
    {
        return Ok(None);
    }
    Ok(Some(super::Snapshot {
        id: client.id,
        at: client.at,
        size: client.size,
        monitor: client.monitor,
        monitors: reply.monitors,
    }))
}

fn accept_reply(
    owner: &str,
    expected: &str,
    sender: Option<&str>,
    token: &str,
    text: &str,
) -> bool {
    sender == Some(owner) && expected == token && text.len() <= RESPONSE_LIMIT
}

struct Pending {
    token: String,
    sender: mpsc::SyncSender<String>,
}
type Callback = Arc<Mutex<Option<Pending>>>;

struct Reply {
    owner: String,
    pending: Callback,
}

#[zbus::interface(name = "ing.ovenl.pantry.kwin")]
impl Reply {
    fn reply(
        &self,
        token: &str,
        text: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let guard = self
            .pending
            .lock()
            .map_err(|_| zbus::fdo::Error::Failed("KWin callback unavailable".into()))?;
        let pending = guard
            .as_ref()
            .ok_or_else(|| zbus::fdo::Error::AccessDenied("No pending KWin request".into()))?;
        if !accept_reply(
            &self.owner,
            &pending.token,
            header.sender().map(|sender| sender.as_str()),
            token,
            text,
        ) {
            return Err(zbus::fdo::Error::AccessDenied(
                "Invalid KWin callback".into(),
            ));
        }
        pending
            .sender
            .try_send(text.to_owned())
            .map_err(|_| zbus::fdo::Error::Failed("KWin callback already received".into()))
    }
}

fn bounded<T>(future: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    futures_lite::future::block_on(futures_lite::future::or(future, async {
        async_io::Timer::after(TIMEOUT).await;
        Err("KWin request timed out".into())
    }))
}

struct TemporaryScript {
    directory: PathBuf,
    path: PathBuf,
}

impl TemporaryScript {
    fn new(source: &str) -> Result<Self, String> {
        let directory =
            std::env::temp_dir().join(format!("ing.ovenl.pantry.kwin-{}", uuid::Uuid::new_v4()));
        DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|_| "Cannot create private KWin script directory")?;
        let temporary = Self {
            path: directory.join("request.js"),
            directory,
        };
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary.path)
            .and_then(|mut file| file.write_all(source.as_bytes()))
            .map_err(|_| "Cannot write private KWin script")?;
        Ok(temporary)
    }
}

impl Drop for TemporaryScript {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.directory);
    }
}

struct KWin {
    connection: zbus::Connection,
    owner: String,
    pending: Callback,
    current: Option<(String, String, Vec<Monitor>)>,
}

impl KWin {
    fn request(&self, operation: &str) -> Result<serde_json::Value, String> {
        let token = uuid::Uuid::new_v4().to_string();
        let name = format!("pantry_{}", token.replace('-', "_"));
        let destination = self
            .connection
            .unique_name()
            .ok_or("KWin callback bus has no name")?;
        let callback = serde_json::to_string(&json!([
            destination.as_str(),
            REPLY_PATH,
            REPLY_INTERFACE,
            "Reply",
            token,
        ]))
        .map_err(|_| "Cannot encode KWin callback")?;
        let source = format!(
            "{SCRIPT}\n(function() {{ var result; try {{ result = {{ok:true,value:(function(){{{operation}}})()}}; }} catch(error) {{ result = {{ok:false,error:String(error)}}; }} var args = {callback}; args.push(JSON.stringify(result)); callDBus.apply(null,args); }})();"
        );
        let temporary = TemporaryScript::new(&source)?;
        let path = temporary
            .path
            .to_str()
            .ok_or("Invalid temporary KWin script path")?;
        let (sender, receiver) = mpsc::sync_channel(1);
        *self
            .pending
            .lock()
            .map_err(|_| "KWin callback unavailable")? = Some(Pending { token, sender });
        let result = bounded(async {
            let message = self
                .connection
                .call_method(
                    Some(self.owner.as_str()),
                    "/Scripting",
                    Some("org.kde.kwin.Scripting"),
                    "loadScript",
                    &(path, name.as_str()),
                )
                .await
                .map_err(|_| "Cannot load temporary KWin script")?;
            let id: i32 = message
                .body()
                .deserialize()
                .map_err(|_| "Invalid KWin script identifier")?;
            if id < 0 {
                return Err("KWin refused the temporary script".into());
            }
            self.connection
                .call_method(
                    Some(self.owner.as_str()),
                    format!("/Scripting/Script{id}"),
                    Some("org.kde.kwin.Script"),
                    "run",
                    &(),
                )
                .await
                .map_err(|_| "Cannot run temporary KWin script")?;
            loop {
                match receiver.try_recv() {
                    Ok(text) => return Ok(text),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err("KWin callback disconnected".into());
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        async_io::Timer::after(Duration::from_millis(2)).await;
                    }
                }
            }
        });
        // Always unload by our random name, including a timed-out load/run. No
        // user scripts or persistent KWin configuration are changed.
        let _ = bounded(async {
            self.connection
                .call_method(
                    Some(self.owner.as_str()),
                    "/Scripting",
                    Some("org.kde.kwin.Scripting"),
                    "unloadScript",
                    &(name.as_str()),
                )
                .await
                .map(|_| ())
                .map_err(|_| "Cannot unload temporary KWin script".into())
        });
        *self
            .pending
            .lock()
            .map_err(|_| "KWin callback unavailable")? = None;
        let reply: serde_json::Value =
            serde_json::from_str(&result?).map_err(|_| "Invalid KWin script response")?;
        if reply.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
            return Err("KWin window operation failed".into());
        }
        Ok(reply
            .get("value")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }
}

impl super::Backend for KWin {
    fn snapshot(&mut self, pid: u32, title: &str) -> Result<Option<super::Snapshot>, String> {
        if pid != std::process::id() || title.is_empty() || title.len() > 1024 {
            return Err("Invalid Pantry window identity".into());
        }
        let query = json!({"pid": pid, "title": title});
        let reply = self.request(&format!("return pantrySnapshot({query});"))?;
        let snapshot = parse_snapshot(&reply.to_string(), pid, title)?;
        self.current = snapshot.as_ref().map(|snapshot| {
            (
                snapshot.id.clone(),
                title.to_owned(),
                snapshot.monitors.clone(),
            )
        });
        Ok(snapshot)
    }

    fn configure(&mut self, id: &str, monitor: i64, at: Option<[i32; 2]>) -> Result<(), String> {
        let (current_id, title, monitors) =
            self.current.as_ref().ok_or("KWin window is unavailable")?;
        if current_id != id
            || at.is_some_and(|at| at.iter().any(|value| value.unsigned_abs() > 1_000_000))
        {
            return Err("Invalid KWin placement target".into());
        }
        let output = monitors
            .iter()
            .find(|output| output.valid() && output.id == monitor)
            .ok_or("KWin output is unavailable")?;
        let query = json!({"id": id, "pid": std::process::id(), "title": title,
            "monitor": output.name, "at": at});
        if self.request(&format!("return pantryConfigure({query});"))? != json!(true) {
            return Err("KWin window disappeared before placement".into());
        }
        Ok(())
    }
}

pub(super) fn connect() -> Result<Box<dyn super::Backend>, String> {
    bounded(async {
        let connection = zbus::connection::Builder::session()
            .map_err(|_| "Cannot connect to the desktop session bus")?
            .method_timeout(TIMEOUT)
            .build()
            .await
            .map_err(|_| "Cannot connect to the desktop session bus")?;
        let message = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &("org.kde.KWin"),
            )
            .await
            .map_err(|_| "KWin scripting is unavailable")?;
        let owner: String = message
            .body()
            .deserialize()
            .map_err(|_| "Invalid KWin bus owner")?;
        let pending: Callback = Arc::default();
        connection
            .object_server()
            .at(
                REPLY_PATH,
                Reply {
                    owner: owner.clone(),
                    pending: pending.clone(),
                },
            )
            .await
            .map_err(|_| "Cannot register KWin callback")?;
        Ok(Box::new(KWin {
            connection,
            owner,
            pending,
            current: None,
        }) as Box<dyn super::Backend>)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn reply() -> Value {
        json!({
            "client": {"id": "{6d880caa-9526-4f52-8a0b-3479f024b418}",
                "pid": 42, "app": "ing.ovenl.pantry", "title": "Pantry — Home",
                "managed": true, "deleted": false, "at": [-1200, 75],
                "size": [720, 300], "monitor": 0},
            "monitors": [{"id": 0, "name": "DP-2", "x": -1280, "y": 0,
                "width": 1280, "height": 720, "scale": 1.0, "transform": 0,
                "reserved": [0, 30, 0, 0], "focused": true}]
        })
    }

    #[test]
    fn kwin_snapshot_keeps_normalized_logical_geometry() {
        let snapshot = parse_snapshot(&reply().to_string(), 42, "Pantry — Home")
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.at, [-1200, 75]);
        assert_eq!(snapshot.size, [720, 300]);
        let saved = crate::placement::capture(
            &snapshot.monitors,
            snapshot.monitor,
            snapshot.at,
            snapshot.size,
        )
        .unwrap();
        assert_eq!(saved.monitor, "DP-2");
        assert_eq!(saved.center, [440.0, 225.0]);
        assert_eq!(
            crate::placement::restore(&saved, &snapshot.monitors, [720, 300]),
            Some((0, [-1200, 75]))
        );
    }

    #[test]
    fn kwin_snapshot_refuses_other_processes_apps_titles_and_malformed_ids() {
        for (field, value) in [
            ("pid", json!(43)),
            ("app", json!("ing.ovenl.Other")),
            ("title", json!("Pantry — Other")),
            ("id", json!("'; throw new Error('bad');")),
            ("managed", json!(false)),
            ("deleted", json!(true)),
        ] {
            let mut value_reply = reply();
            value_reply["client"][field] = value;
            assert!(
                parse_snapshot(&value_reply.to_string(), 42, "Pantry — Home")
                    .unwrap()
                    .is_none(),
                "accepted invalid {field}"
            );
        }
    }

    #[test]
    fn kwin_snapshot_rejects_invalid_and_oversized_geometry() {
        for (field, value) in [
            ("at", json!([1_000_001, 0])),
            ("size", json!([0, 300])),
            ("monitor", json!(99)),
        ] {
            let mut value_reply = reply();
            value_reply["client"][field] = value;
            assert!(
                parse_snapshot(&value_reply.to_string(), 42, "Pantry — Home")
                    .unwrap()
                    .is_none(),
                "accepted invalid {field}"
            );
        }
    }

    #[test]
    fn kwin_callback_rejects_other_senders_and_stale_request_tokens() {
        assert!(!accept_reply(
            ":1.9",
            "request-a",
            Some(":1.8"),
            "request-a",
            "{}"
        ));
        assert!(!accept_reply(
            ":1.9",
            "request-a",
            Some(":1.9"),
            "request-b",
            "{}"
        ));
        assert!(accept_reply(
            ":1.9",
            "request-a",
            Some(":1.9"),
            "request-a",
            "{}"
        ));
        assert!(!accept_reply(
            ":1.9",
            "request-a",
            Some(":1.9"),
            "request-a",
            &" ".repeat(RESPONSE_LIMIT + 1),
        ));
    }

    #[test]
    fn kwin_temporary_script_is_private_and_removed_after_use() {
        use std::os::unix::fs::PermissionsExt;
        let path;
        let directory;
        {
            let script = TemporaryScript::new("var value = 42;").unwrap();
            path = script.path.clone();
            directory = script.directory.clone();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), "var value = 42;");
        }
        assert!(!path.exists());
        assert!(!directory.exists());
    }

    #[test]
    fn kwin_stalled_request_is_bounded() {
        let started = std::time::Instant::now();
        let result = bounded(std::future::pending::<Result<(), String>>());
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

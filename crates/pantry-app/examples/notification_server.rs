//! Mock desktop service. Refuses any bus outside this fixture's private runtime directory.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        collections::HashMap,
        io::{BufRead, Write},
        path::PathBuf,
        sync::{
            Mutex,
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };
    use zbus::zvariant::OwnedValue;
    struct Server {
        log: Mutex<std::fs::File>,
        mode: PathBuf,
        next: AtomicU32,
    }
    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Server {
        #[allow(clippy::too_many_arguments)] // Signature defined by the desktop notification protocol.
        async fn notify(
            &self,
            app_name: String,
            replaces_id: u32,
            app_icon: String,
            summary: String,
            body: String,
            actions: Vec<String>,
            hints: HashMap<String, OwnedValue>,
            expire_timeout: i32,
        ) -> zbus::fdo::Result<u32> {
            {
                let mut log = self.log.lock().unwrap();
                let data = serde_json::json!({
                    "app_name": app_name, "replaces_id": replaces_id, "app_icon": app_icon,
                    "summary": summary, "body": body, "actions": actions,
                    "desktop_entry": hints.get("desktop-entry").and_then(|v| <&str>::try_from(v).ok()),
                    "urgency": hints.get("urgency").and_then(|v| u8::try_from(v).ok()),
                    "suppress_sound": hints.get("suppress-sound").and_then(|v| bool::try_from(v).ok()),
                    "expire_timeout": expire_timeout,
                });
                writeln!(log, "{data}").unwrap();
                log.flush().unwrap();
            }
            match std::fs::read_to_string(&self.mode)
                .unwrap_or_default()
                .trim()
            {
                "hang" => {
                    async_io::Timer::after(Duration::from_secs(30)).await;
                }
                "reject" => return Err(zbus::fdo::Error::Failed("Fixture rejection".into())),
                "zero" => return Ok(0),
                _ => {}
            }
            Ok(self.next.fetch_add(1, Ordering::Relaxed))
        }
    }
    let root = PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?);
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")?;
    if !root.to_string_lossy().starts_with("/tmp/pantry-native-")
        || address != format!("unix:path={}/bus", root.display())
    {
        return Err("Use only the private notification fixture bus".into());
    }
    let server = Server {
        log: Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("notifications.jsonl"))?,
        ),
        mode: root.join("notification-mode"),
        next: AtomicU32::new(1),
    };
    let _connection = zbus::blocking::connection::Builder::address(address.as_str())?
        .serve_at("/org/freedesktop/Notifications", server)?
        .name("org.freedesktop.Notifications")?
        .build()?;
    println!("ready");
    std::io::stdout().flush()?;
    for line in std::io::stdin().lock().lines() {
        if line? == "quit" {
            break;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This notification fixture requires Linux.");
}

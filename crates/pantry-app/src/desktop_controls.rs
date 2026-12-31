//! Tray and modifier/motion triggers. Platform callbacks only wake the owner.
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
#[cfg(target_os = "linux")]
static SHAKE_AVAILABLE: AtomicBool = AtomicBool::new(false);

pub fn shake_supported() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        ovenling_hotkeys::x11_session() || SHAKE_AVAILABLE.load(Ordering::Acquire)
    }
}

#[cfg(windows)]
pub use pantry_windows::tray::Event as Action;
#[cfg(target_os = "linux")]
pub enum Action {
    Toggle,
    Settings,
    About,
    Quit,
    Shake(u8),
}
pub struct Controls {
    pub events: mpsc::Receiver<Action>,
    #[cfg(windows)]
    tray: pantry_windows::tray::Tray,
    #[cfg(target_os = "linux")]
    enable: mpsc::Sender<bool>,
    #[cfg(target_os = "linux")]
    _tray: ovenling_tray::Tray,
}
impl Controls {
    pub fn start(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, events) = mpsc::channel();
        let send = move |action| {
            if tx.send(action).is_ok() {
                wake();
            }
        };
        #[cfg(windows)]
        {
            Self {
                events,
                tray: pantry_windows::tray::Tray::start(send),
            }
        }
        #[cfg(target_os = "linux")]
        {
            let (enable, receiver) = mpsc::channel();
            let notify = send.clone();
            let tray = ovenling_tray::Tray::start(
                "Pantry",
                "ing.ovenl.pantry",
                "Toggle Main Shelf",
                include_bytes!("../../../assets/icons/32x32/ing.ovenl.pantry.png"),
                move |event| {
                    use ovenling_tray::Action as Event;
                    notify(match event {
                        Event::Primary => Action::Toggle,
                        Event::Settings => Action::Settings,
                        Event::About => Action::About,
                        Event::Quit => Action::Quit,
                    });
                },
            );
            std::thread::spawn(move || {
                if ovenling_hotkeys::x11_session() {
                    if let Err(error) = x11::start(send, receiver) {
                        eprintln!("pantry: X11 gesture tracking failed: {error}");
                    }
                } else if let Err(error) = linux::start(Arc::new(send), receiver) {
                    eprintln!("pantry: desktop gesture integration unavailable: {error}");
                }
            });
            Self {
                events,
                enable,
                _tray: tray,
            }
        }
    }
    pub fn enable_shake(&self, value: bool) {
        #[cfg(windows)]
        self.tray.enable(value);
        #[cfg(target_os = "linux")]
        let _ = self.enable.send(value);
    }
}

#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use zbus::blocking::{Connection, Proxy, connection::Builder};
    #[cfg(test)]
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";
    const GNOME: &str = "ing.ovenl.pantry.gnome";
    const GESTURES: &str = "ing.ovenl.pantry.Shake";
    type SendAction = Arc<dyn Fn(Action) + Send + Sync>;
    fn listen(bus: Connection, send: SendAction) -> zbus::Result<()> {
        let proxy = Proxy::new(&bus, GNOME, "/ing/ovenl/pantry/gnome", GNOME)?;
        let signals = proxy.receive_signal("MouseShake")?;
        for signal in signals {
            if let Ok(mask) = signal.body().deserialize::<u8>() {
                send(Action::Shake(mask));
            }
        }
        Ok(())
    }

    fn watch(bus: Connection) -> zbus::Result<()> {
        let proxy = Proxy::new(
            &bus,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )?;
        let signals = proxy.receive_signal("NameOwnerChanged")?;

        let available = || {
            let support = bus
                .call_method(
                    Some(GNOME),
                    "/ing/ovenl/pantry/gnome",
                    Some(GNOME),
                    "SupportsShake",
                    &(),
                )
                .is_ok();
            SHAKE_AVAILABLE.store(support, Ordering::Release);
        };
        available();
        for message in signals {
            if let Ok((name, _, _)) = message.body().deserialize::<(String, String, String)>()
                && name == GNOME
            {
                available();
            }
        }
        Ok(())
    }
    pub(super) fn start(send: SendAction, receiver: mpsc::Receiver<bool>) -> zbus::Result<()> {
        let bus = Builder::session()?
            .method_timeout(std::time::Duration::from_secs(2))
            .build()?;
        let clone = bus.clone();
        std::thread::spawn(move || {
            let _ = watch(clone);
        });
        let clone = bus.clone();
        std::thread::spawn(move || {
            let _ = listen(clone, send);
        });
        let mut enabled = false;
        for requested in receiver {
            if requested == enabled {
                continue;
            }
            if requested {
                if bus.request_name(GESTURES).is_ok() {
                    enabled = true;
                }
            } else {
                let _ = bus.release_name(GESTURES);
                enabled = false;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        struct Watcher(mpsc::Sender<String>);
        #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
        impl Watcher {
            fn register_status_notifier_item(
                &self,
                path: &str,
                #[zbus(header)] header: zbus::message::Header<'_>,
            ) {
                assert_eq!(path, "/StatusNotifierItem");
                self.0.send(header.sender().unwrap().to_string()).unwrap();
            }
        }
        struct Companion;
        #[zbus::interface(name = "ing.ovenl.pantry.gnome")]
        impl Companion {
            fn supports_shake(&self) {}
        }
        #[test]
        fn tray_and_mouse_shakes_reach_the_owner_on_a_private_bus() {
            const FLAG: &str = "PANTRY_PRIVATE_TRAY_TEST";
            if std::env::var_os(FLAG).is_none() {
                let directory = crate::storage::tests::Directory::new();
                let config = directory.session_bus_config();
                assert!(
                    std::process::Command::new("dbus-run-session")
                        .arg(format!("--config-file={}", config.display()))
                        .arg("--")
                        .arg(std::env::current_exe().unwrap())
                        .arg("tray_and_mouse_shakes_reach_the_owner_on_a_private_bus")
                        .env(FLAG, "1")
                        .status()
                        .unwrap()
                        .success()
                );
                return;
            }
            let (tx, rx) = mpsc::channel();
            let bus = Builder::session()
                .unwrap()
                .name(WATCHER)
                .unwrap()
                .name(GNOME)
                .unwrap()
                .serve_at("/StatusNotifierWatcher", Watcher(tx))
                .unwrap()
                .serve_at("/ing/ovenl/pantry/gnome", Companion)
                .unwrap()
                .build()
                .unwrap();
            let controls = Controls::start(Arc::new(|| {}));
            controls.enable_shake(true);
            let timeout = Duration::from_secs(4);
            let owner = rx.recv_timeout(timeout).unwrap();
            let item = Proxy::new(
                &bus,
                owner.as_str(),
                "/StatusNotifierItem",
                "org.kde.StatusNotifierItem",
            )
            .unwrap();
            let icon: Vec<(i32, i32, Vec<u8>)> = item.get_property("IconPixmap").unwrap();
            assert_eq!(icon[0].2.len(), 32 * 32 * 4);
            item.call::<_, _, ()>("Activate", &(1i32, 2i32)).unwrap();
            assert!(matches!(
                controls.events.recv_timeout(timeout),
                Ok(Action::Toggle)
            ));
            item.call::<_, _, ()>("ContextMenu", &(1i32, 2i32)).unwrap();
            assert!(matches!(
                controls.events.recv_timeout(timeout),
                Ok(Action::Settings)
            ));
            let menu = Proxy::new(&bus, owner.as_str(), "/Menu", "com.canonical.dbusmenu").unwrap();
            type Properties = std::collections::HashMap<String, zbus::zvariant::OwnedValue>;
            type Layout = (i32, Properties, Vec<zbus::zvariant::OwnedValue>);
            let (_, (_, _, children)): (u32, Layout) = menu
                .call("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
                .unwrap();
            assert_eq!(children.len(), 6);
            for id in [3, 4, 6] {
                menu.call::<_, _, ()>(
                    "Event",
                    &(id, "clicked", zbus::zvariant::Value::from(0_i32), 0u32),
                )
                .unwrap();
                assert!(matches!(
                    (id, controls.events.recv_timeout(timeout)),
                    (3, Ok(Action::Settings)) | (4, Ok(Action::About)) | (6, Ok(Action::Quit))
                ));
            }
            // Panel restart must register the same live tray connection again.
            bus.release_name(WATCHER).unwrap();
            bus.request_name(WATCHER).unwrap();
            assert_eq!(owner, rx.recv_timeout(timeout).unwrap());
            for _ in 0..50 {
                if shake_supported() {
                    let _ = bus.emit_signal(
                        Some(GESTURES),
                        "/ing/ovenl/pantry/gnome",
                        GNOME,
                        "MouseShake",
                        &3u8,
                    );
                    if matches!(
                        controls.events.recv_timeout(Duration::from_millis(50)),
                        Ok(Action::Shake(3))
                    ) {
                        drop(controls);
                        let daemon = Proxy::new(
                            &bus,
                            "org.freedesktop.DBus",
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                        )
                        .unwrap();
                        for _ in 0..80 {
                            if !daemon
                                .call::<_, _, bool>("NameHasOwner", &(owner.as_str(),))
                                .unwrap()
                            {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        panic!("Tray registration survived dropping the controls");
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            panic!("No gesture received");
        }
    }
}

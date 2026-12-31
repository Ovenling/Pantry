pub use ovenling_ui::AppearanceWatcher;

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn settings_follow_changes_to_the_native_window_theme() {
        let context = egui::Context::default();
        let watcher = AppearanceWatcher::start(&context, None).unwrap();
        context.set_theme(egui::Theme::Light);
        watcher.apply(&context);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let input = egui::RawInput {
                system_theme: Some(theme),
                ..Default::default()
            };
            let mut output = context.run_ui(input, |_| {});
            output.textures_delta.clear();
            assert_eq!(
                context.global_style().visuals.dark_mode,
                theme == egui::Theme::Dark
            );
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        },
        time::{Duration, Instant},
    };
    use zbus::zvariant::{OwnedValue, Value};

    struct Bus(Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    struct Portal(Arc<AtomicU32>);
    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Portal {
        fn read_one(&self, namespace: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
            if namespace != "org.freedesktop.appearance" || key != "color-scheme" {
                return Err(zbus::fdo::Error::UnknownProperty(
                    "unknown preference".into(),
                ));
            }
            Ok(self.0.load(Ordering::SeqCst).into())
        }
    }

    fn wait(context: &egui::Context, watcher: &AppearanceWatcher, dark: bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            watcher.apply(context);
            if context.global_style().visuals.dark_mode == dark {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "desktop preference did not reach the Settings context"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn portal_preference_changes_update_theme_and_absent_preference_uses_light() {
        let root = crate::storage::tests::Directory::new();
        let bus_config = root.0.join("bus.conf");
        std::fs::write(&bus_config, format!("<busconfig><type>session</type><listen>unix:path={}</listen><auth>EXTERNAL</auth><policy context=\"default\"><allow own=\"*\"/><allow send_destination=\"*\"/><allow receive_sender=\"*\"/></policy></busconfig>", root.0.join("bus").display())).unwrap();
        let mut child = Command::new("dbus-daemon")
            .args(["--nofork", "--print-address=1"])
            .arg(format!("--config-file={}", bus_config.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let _bus = Bus(child);
        let address = address.trim().to_owned();
        assert!(
            !address.is_empty(),
            "private test bus did not supply an address"
        );
        let scheme = Arc::new(AtomicU32::new(1));
        let connection = futures_lite::future::block_on(async {
            zbus::connection::Builder::address(address.as_str())
                .unwrap()
                .name("org.freedesktop.portal.Desktop")
                .unwrap()
                .serve_at("/org/freedesktop/portal/desktop", Portal(scheme.clone()))
                .unwrap()
                .build()
                .await
                .unwrap()
        });
        let context = egui::Context::default();
        let watcher = AppearanceWatcher::start(&context, Some(address)).unwrap();
        wait(&context, &watcher, true);
        for value in [2u32, 1, 0, 99] {
            scheme.store(value, Ordering::SeqCst);
            futures_lite::future::block_on(connection.emit_signal(
                None::<&str>,
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "SettingChanged",
                &(
                    "org.freedesktop.appearance",
                    "color-scheme",
                    Value::from(value),
                ),
            ))
            .unwrap();
            wait(&context, &watcher, value == 1);
        }
        drop(watcher);
    }
}

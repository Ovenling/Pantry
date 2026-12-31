//! Background image pinning through Rolling Pin's stdin/positional-file CLI.

use crate::notifications::{Notifier, Problem};
use pantry_core::Content;
use pantry_core::{ImageFormat, MAX_IMAGE_BYTES};
use std::{
    ffi::OsStr,
    io::Write,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
const MAX_ACTIVE: usize = 4;

struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn start(
    content: Content,
    repaint: Arc<dyn Fn() + Send + Sync>,
    notifications: Notifier,
) -> Result<mpsc::Receiver<Result<(), String>>, String> {
    ACTIVE
        .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |active| {
            (active < MAX_ACTIVE).then_some(active + 1)
        })
        .map_err(|_| {
            "Rolling Pin concurrency limit reached; wait for the current pins and retry.".to_owned()
        })?;
    let slot = Slot;
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("pantry-rolling-pin".into())
        .spawn(move || {
            let _slot = slot;
            let result = pin_with_command(
                &content,
                OsStr::new("rolling-pin"),
                Duration::from_secs(120),
            );
            if let Err(error) = &result {
                notifications.report(Problem::RollingPin, error);
            }
            let _ = sender.send(result);
            repaint();
        })
        .map_err(|error| format!("Could not start Rolling Pin pinning: {error}"))?;
    Ok(receiver)
}

fn pin_with_command(
    content: &Content,
    executable: &OsStr,
    timeout: Duration,
) -> Result<(), String> {
    #[cfg(unix)]
    use std::os::unix::process::CommandExt;
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    if !pantry_ui::can_pin_via_rolling_pin(content) {
        return Err("Rolling Pin can only pin images.".into());
    }
    #[cfg(unix)]
    let mut command = Command::new(executable);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    let mut command = {
        // Never look up an executable in the current (potentially downloaded) directory.
        let directory = pantry_windows::local_path("LOCALAPPDATA")?
            .join("Programs")
            .join("Rolling Pin");
        let mut command = Command::new(directory.join(executable).with_extension("exe"));
        command.creation_flags(0x08000000);
        command
    };
    command.stdout(Stdio::null()).stderr(Stdio::inherit());
    let convert_jxl = |bytes: &[u8]| {
        pantry_transfer::jpeg_xl_to_png(bytes, MAX_IMAGE_BYTES).map_err(|error| {
            format!("Could not convert the JPEG XL image for Rolling Pin: {error}")
        })
    };
    let encoded = match content {
        Content::Jxl(bytes)
        | Content::LinkedImage {
            format: ImageFormat::Jxl,
            bytes,
            ..
        } => Some(convert_jxl(bytes)?),
        Content::Png(bytes)
        | Content::Jpeg(bytes)
        | Content::Webp(bytes)
        | Content::Avif(bytes)
        | Content::LinkedImage { bytes, .. } => Some(bytes.clone()),
        Content::Reference { path, .. }
            if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("jxl")) =>
        {
            Some(convert_jxl(&read_jxl_reference(path)?)?)
        }
        Content::Reference { path, .. } => {
            let metadata = std::fs::metadata(path).map_err(|error| {
                format!("Could not read the image file for Rolling Pin: {error}")
            })?;
            if !metadata.is_file() {
                return Err("Rolling Pin requires a regular image file.".into());
            }
            command.arg(path);
            None
        }
        _ => unreachable!("image eligibility checked above"),
    };
    #[cfg(windows)]
    {
        use std::io::Seek;
        // Use a delete-on-close handle so the worker never blocks writing to
        // a full pipe if Rolling Pin stalls or exits before reading the image.
        let input = if let Some(bytes) = encoded {
            let mut file = tempfile::tempfile().map_err(|e| e.to_string())?;
            file.write_all(&bytes)
                .and_then(|()| file.rewind())
                .map_err(|e| e.to_string())?;
            Stdio::from(file)
        } else {
            Stdio::null()
        };
        let mut child = command
            .stdin(input)
            .spawn()
            .map_err(|error| format!("Install Rolling Pin for this user to pin images: {error}"))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => {
                    return Err(format!("Rolling Pin could not pin the image ({status})."));
                }
                Ok(None) if started.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(result.err().map_or_else(
                        || "Rolling Pin pinning timed out.".into(),
                        |e| e.to_string(),
                    ));
                }
            }
        }
    }
    #[cfg(unix)]
    send_pipe(command, encoded, timeout)
}

#[cfg(unix)]
fn send_pipe(
    mut command: Command,
    encoded: Option<Arc<[u8]>>,
    timeout: Duration,
) -> Result<(), String> {
    command.stdin(if encoded.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = command.spawn().map_err(|error| {
        format!("Could not start Rolling Pin. Ensure rolling-pin is installed and on PATH: {error}")
    })?;
    let stop = |child: &mut std::process::Child| {
        if let Some(group) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let mut input = child.stdin.take();
    if let Some(pipe) = &input {
        let result = rustix::fs::fcntl_getfl(pipe)
            .and_then(|flags| rustix::fs::fcntl_setfl(pipe, flags | rustix::fs::OFlags::NONBLOCK));
        if let Err(error) = result {
            stop(&mut child);
            return Err(format!(
                "Could not prepare Rolling Pin image input: {error}"
            ));
        }
    }
    // A blocking writer thread can outlive the timeout if a wrapper's descendant
    // inherits stdin. Keep writes cancellable on this bounded worker instead.
    let bytes = encoded.as_deref().unwrap_or_default();
    let mut sent = 0;
    let started = Instant::now();
    let outcome = loop {
        if started.elapsed() >= timeout {
            break Err(
                "Rolling Pin pinning timed out; check its startup diagnostics and desktop session, then retry."
                    .to_owned(),
            );
        }
        let mut progressed = false;
        if let Some(pipe) = &mut input {
            match pipe.write(&bytes[sent..]) {
                Ok(0) => {
                    break Err(
                        "Rolling Pin closed its image input before receiving the image.".into(),
                    );
                }
                Ok(count) => {
                    sent += count;
                    progressed = true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => {
                    break Err(format!("Could not send the image to Rolling Pin: {error}"));
                }
            }
            if sent == bytes.len() {
                input = None;
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(error) => break Err(format!("Could not wait for Rolling Pin: {error}")),
            Ok(None) => {}
        }
        if !progressed {
            std::thread::sleep(Duration::from_millis(if input.is_some() { 1 } else { 20 }));
        }
    };
    drop(input);
    if outcome.is_err() {
        stop(&mut child);
    }
    let status = outcome?;
    if !status.success() {
        return Err(format!(
            "Rolling Pin could not pin the image ({status}). Check its reported startup or image error, then retry."
        ));
    }
    if sent != bytes.len() {
        return Err("Rolling Pin closed before receiving the complete image.".into());
    }
    Ok(())
}

fn read_jxl_reference(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    #[cfg(unix)]
    use {rustix::fs::OFlags, std::os::unix::fs::OpenOptionsExt};

    let read_error = |error| format!("Could not read the image file for Rolling Pin: {error}");
    // Open nonblocking so a reference replaced with a FIFO cannot stall the worker.
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    options.custom_flags((OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32);
    let file = options.read(true).open(path).map_err(read_error)?;
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err("Rolling Pin requires a regular image file.".into());
    }
    let too_large = "The JPEG XL file exceeds Pantry's 64 MiB image limit.";
    if metadata.len() > MAX_IMAGE_BYTES as u64 {
        return Err(too_large.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(too_large.into());
    }
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pantry_core::Content;
    use std::{fs, os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

    fn executable(root: &std::path::Path, body: &str) -> std::path::PathBuf {
        let path = root.join("rolling pin test");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn stdin_pin_preserves_original_image_bytes() {
        let root = crate::storage::tests::Directory::new();
        let exe = executable(
            &root.0,
            "for argument do printf '%s\\n' \"$argument\"; done > \"$0.args\"\ncat > \"$0.input\"",
        );
        let bytes = b"\x89PNG\r\n\x1a\noriginal encoded image metadata";
        pin_with_command(
            &Content::Png(Arc::from(&bytes[..])),
            exe.as_os_str(),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(
            fs::read(exe.with_file_name("rolling pin test.input")).unwrap(),
            bytes
        );
        assert_eq!(
            fs::read_to_string(exe.with_file_name("rolling pin test.args")).unwrap(),
            ""
        );
    }

    #[test]
    fn jpeg_xl_pins_as_png_with_alpha() {
        let root = crate::storage::tests::Directory::new();
        let exe = executable(&root.0, "test \"$#\" -eq 0 && cat > \"$0.input\"");
        let bytes = include_bytes!("../../../tests/fixtures/previews/jpeg-xl-alpha.jxl");
        let path = root.0.join("image.JXL");
        fs::write(&path, bytes).unwrap();
        let encoded: Arc<[u8]> = bytes.as_slice().into();
        for content in [
            Content::Jxl(encoded.clone()),
            Content::LinkedImage {
                format: ImageFormat::Jxl,
                bytes: encoded,
                source: "https://example.test/image".into(),
            },
            Content::Reference {
                path: path.clone(),
                directory: false,
            },
        ] {
            pin_with_command(&content, exe.as_os_str(), Duration::from_secs(2)).unwrap();
            let png = fs::read(exe.with_file_name("rolling pin test.input")).unwrap();
            let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                .unwrap()
                .to_rgba8();
            assert_eq!(image.dimensions(), (3, 2));
            assert_eq!(image.get_pixel(0, 0).0, [40, 160, 90, 80]);
        }
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn file_pin_passes_one_literal_path_and_never_changes_the_source() {
        let root = crate::storage::tests::Directory::new();
        let exe = executable(&root.0, "printf '%s\\n' \"$@\" > \"$0.args\"");
        let path = root.0.join("image ' $(touch unexpected).PNG");
        fs::write(&path, b"original file").unwrap();
        pin_with_command(
            &Content::Reference {
                path: path.clone(),
                directory: false,
            },
            exe.as_os_str(),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(exe.with_file_name("rolling pin test.args")).unwrap(),
            format!("{}\n", path.display())
        );
        assert_eq!(fs::read(&path).unwrap(), b"original file");
        assert!(!root.0.join("unexpected").exists());
    }

    #[test]
    fn missing_executable_and_failed_daemon_are_reported() {
        let root = crate::storage::tests::Directory::new();
        let image = Content::Png(Arc::from(&b"png"[..]));
        let error = pin_with_command(
            &image,
            root.0.join("missing").as_os_str(),
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(
            error.contains("Rolling Pin") && error.contains("PATH"),
            "{error}"
        );
        let exe = executable(&root.0, "cat > /dev/null\nexit 3");
        let error = pin_with_command(&image, exe.as_os_str(), Duration::from_secs(2)).unwrap_err();
        assert!(error.contains("exit status: 3"), "{error}");
    }

    #[test]
    fn missing_references_and_non_images_fail_without_starting_rolling_pin() {
        let root = crate::storage::tests::Directory::new();
        let exe = executable(&root.0, "touch \"$0.started\"");
        for content in [
            Content::Text("note".into()),
            Content::Reference {
                path: root.0.join("missing.png"),
                directory: false,
            },
        ] {
            assert!(pin_with_command(&content, exe.as_os_str(), Duration::from_secs(2)).is_err());
        }
        assert!(!exe.with_file_name("rolling pin test.started").exists());
    }

    #[test]
    fn closed_stdin_and_timeout_return_errors_without_hanging() {
        let root = crate::storage::tests::Directory::new();
        let image = Content::Png(Arc::from(vec![42; 1024 * 1024]));
        let exe = executable(&root.0, "exit 0");
        assert!(pin_with_command(&image, exe.as_os_str(), Duration::from_secs(2)).is_err());
        let exe = executable(&root.0, "exec sleep 10");
        let started = std::time::Instant::now();
        let error =
            pin_with_command(&image, exe.as_os_str(), Duration::from_millis(80)).unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn timeout_does_not_wait_for_a_descendant_holding_stdin_open() {
        let root = crate::storage::tests::Directory::new();
        let exe = executable(&root.0, "sleep 2; :");
        let image = Content::Png(Arc::from(vec![42; 1024 * 1024]));
        let started = std::time::Instant::now();
        let error =
            pin_with_command(&image, exe.as_os_str(), Duration::from_millis(80)).unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "timeout waited for an inherited stdin pipe"
        );
    }
}

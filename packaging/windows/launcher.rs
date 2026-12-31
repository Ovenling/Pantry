//! Start-menu entry point. Keep the normal console on the command-line binary.
#![windows_subsystem = "windows"]

use std::{
    env, io,
    os::windows::{
        io::{AsRawHandle, RawHandle},
        process::CommandExt,
    },
    process::{Command, ExitCode, Stdio},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// The process that started us may be waiting for EOF on redirected pipes.
// Overriding the child's standard streams alone still inherits the original
// Windows handles. Prevent a long-lived daemon from holding those pipes open.
fn detach_stdio() -> io::Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        if handle.is_null() || handle as isize == -1 {
            continue;
        }
        // SAFETY: the launcher owns these borrowed standard handles. It never
        // closes them and only clears the inheritance flag before spawning.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            let error = io::Error::last_os_error();
            // A GUI process may have no console attached.
            if error.raw_os_error() != Some(6) {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn run() -> io::Result<bool> {
    let mut args = env::args_os().skip(1);
    let action = args.next().unwrap_or_else(|| "toggle".into());
    if args.next().is_some()
        || !matches!(
            action.to_str(),
            Some("toggle" | "settings" | "--daemon" | "--stop-daemon")
        )
    {
        return Ok(false);
    }
    let cli = env::current_exe()?.with_file_name("pantry.exe");
    detach_stdio()?;
    let mut child = Command::new(cli)
        .arg(&action)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // The sign-in launcher must not stay resident alongside Pantry.
    if action == "--daemon" {
        return Ok(true);
    }
    Ok(child.wait()?.success())
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

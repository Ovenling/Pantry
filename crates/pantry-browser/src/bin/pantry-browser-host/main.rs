#![forbid(unsafe_code)]

mod image_transfer;
mod registration;

use pantry_browser::{
    Code, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, Reply, Request, read_frame, write_frame,
};
use std::{
    env, io,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
// Includes the existing daemon readiness deadline and resident IPC timeouts.
const PANTRY_TIMEOUT: Duration = Duration::from_secs(15);
const IMPORT_TIMEOUT: Duration = Duration::from_secs(40);

#[cfg(windows)]
const CLI: &str = "pantry.exe";
#[cfg(not(windows))]
const CLI: &str = "pantry";
const USAGE: &str = "pantry-browser-host install [--chrome-id ID]\npantry-browser-host uninstall";

fn main() -> std::process::ExitCode {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    let result = match arguments.as_slice() {
        [command, options @ ..] if command == "install" => registration::install(options),
        [command] if command == "uninstall" => registration::uninstall(),
        [command] if command == "--help" || command == "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        [] => serve_once().map_err(|error| error.to_string()),
        args => registration::is_browser_launch(args).and_then(|allowed| {
            if allowed {
                serve_once().map_err(|error| error.to_string())
            } else {
                Err(USAGE.into())
            }
        }),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pantry-browser-host: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn serve_once() -> io::Result<()> {
    let result = (|| {
        let (send, receive) = mpsc::channel();
        thread::Builder::new()
            .name("browser-request".into())
            .spawn(move || {
                let _ = send.send(read_frame(io::stdin().lock(), MAX_REQUEST_BYTES));
            })
            .map_err(|_| Code::Unavailable)?;
        let bytes = receive
            .recv_timeout(REQUEST_TIMEOUT)
            .map_err(|_| Code::InvalidRequest)?
            .map_err(Code::from_frame_error)?;
        let request = Request::decode(&bytes)?;
        let mut payload = Vec::new();
        if let Request::Import {
            item: pantry_browser::Item::ImageBytes { size, .. },
            ..
        } = &request
        {
            if *size > image_transfer::LIMIT {
                return Err(Code::TooLarge);
            }
            let size = *size;
            let (send, receive) = mpsc::channel();
            thread::Builder::new()
                .name("browser-image".into())
                .spawn(move || {
                    let mut data = Vec::new();
                    let result =
                        image_transfer::receive(io::stdin().lock(), io::stdout(), size, &mut data);
                    let _ = send.send(result.map(|()| data));
                })
                .map_err(|_| Code::Unavailable)?;
            payload = receive
                .recv_timeout(IMPORT_TIMEOUT)
                .map_err(|_| Code::InvalidRequest)?
                .map_err(Code::from_frame_error)?;
        }
        forward(bytes, &request, payload)
    })();
    result
        .unwrap_or_else(Reply::error)
        .write(io::stdout().lock())
}

fn forward(bytes: Vec<u8>, request: &Request, payload: Vec<u8>) -> Result<Reply, Code> {
    let pantry = env::current_exe()
        .map_err(|_| Code::Unavailable)?
        .with_file_name(CLI);
    let mut command = Command::new(pantry);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .arg("browser-request")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Code::Unavailable)?;
    let mut stdin = child.stdin.take().expect("Pantry stdin is piped");
    let stdout = child.stdout.take().expect("Pantry stdout is piped");
    let (send, receive) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("pantry-request".into())
        .spawn(move || {
            let result = write_frame(&mut stdin, &bytes)
                .and_then(|()| io::Write::write_all(&mut stdin, &payload))
                .and_then(|()| read_frame(stdout, MAX_REPLY_BYTES));
            let _ = send.send(result);
        });
    let timeout = if matches!(request, Request::Import { .. }) {
        IMPORT_TIMEOUT
    } else {
        PANTRY_TIMEOUT
    };
    let deadline = Instant::now() + timeout;
    let lost_reply = if matches!(request, Request::Import { .. }) {
        Code::UncertainResult
    } else {
        Code::Unavailable
    };
    let result = if worker.is_err() {
        Err(Code::Unavailable)
    } else {
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.code() == Some(2) => {
                    break Err(Code::IncompatibleVersion);
                }
                Ok(Some(status)) if status.success() => {
                    break receive
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                        .ok_or(lost_reply);
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => break Err(lost_reply),
            }
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

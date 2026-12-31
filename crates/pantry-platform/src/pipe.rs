//! Nonblocking, bounded pipe IO. A peer that stops reading/writing cannot stall the UI.
use crate::incoming::{Incoming, MIME_HTML, MIME_MOZ_FILE_PROMISE_URL, limit_for};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_secs(10);

fn prepare(file: &File) -> io::Result<()> {
    fcntl_setfl(file, fcntl_getfl(file)? | OFlags::NONBLOCK)?;
    Ok(())
}

fn wait(file: &File, flags: PollFlags, deadline: Instant, stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Transfer cancelled during shutdown",
        ));
    }
    if Instant::now() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Transfer timed out",
        ));
    }
    let timeout = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    match poll(&mut [PollFd::new(file, flags)], Some(&timeout)) {
        Ok(_) => Ok(()),
        Err(rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
fn read(file: File, limit: usize, stop: &AtomicBool) -> io::Result<Vec<u8>> {
    read_until(file, limit, stop, Instant::now() + DEADLINE)
}

pub(super) fn receive(
    mimes: Vec<String>,
    mut receive: impl FnMut(&str) -> Result<File, String>,
) -> Result<Vec<(String, File)>, String> {
    let mut pipes = Vec::new();
    let mut error = "No supported transfer format.".to_owned();
    for mime in mimes {
        match receive(&mime) {
            Ok(file) => pipes.push((mime, file)),
            Err(failure) => error = failure,
        }
    }
    if pipes.is_empty() {
        Err(error)
    } else {
        Ok(pipes)
    }
}

pub(super) fn read_transfer(
    pipes: Vec<(String, File)>,
    stop: &AtomicBool,
    start: Instant,
) -> Result<Incoming, String> {
    let mut representations = Vec::new();
    let mut error = "The offer has no supported content.".to_owned();
    let mut pipes = pipes.into_iter().peekable();
    while let Some((mime, file)) = pipes.next() {
        // Leave the PNG fallback time to transfer if a source URL is stalled.
        let deadline = if pipes.peek().is_some()
            && matches!(mime.as_str(), MIME_HTML | MIME_MOZ_FILE_PROMISE_URL)
        {
            start + Duration::from_secs(3)
        } else {
            start + DEADLINE
        };
        match read_until(file, limit_for(&mime), stop, deadline) {
            Ok(bytes) => representations.push((mime, bytes)),
            Err(failure) => error = failure.to_string(),
        }
    }
    if representations.is_empty() {
        Err(error)
    } else {
        Ok(Incoming(representations))
    }
}

fn read_until(
    mut file: File,
    limit: usize,
    stop: &AtomicBool,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    prepare(&file)?;
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        wait(&file, PollFlags::IN, deadline, stop)?;
        match file.read(&mut buffer) {
            Ok(0) => return Ok(bytes),
            Ok(n) if n > limit.saturating_sub(bytes.len()) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Transfer exceeds byte limit",
                ));
            }
            Ok(n) => bytes.extend_from_slice(&buffer[..n]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
}

pub fn write(mut file: File, mut bytes: &[u8], stop: &AtomicBool) -> io::Result<()> {
    prepare(&file)?;
    let deadline = Instant::now() + DEADLINE;
    while !bytes.is_empty() {
        wait(&file, PollFlags::OUT, deadline, stop)?;
        match file.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pipe_rejects_oversized_peer_payload() {
        let (reader, writer) = rustix::pipe::pipe().unwrap();
        File::from(writer).write_all(b"12345").unwrap();
        assert_eq!(
            read(reader.into(), 4, &AtomicBool::new(false))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    #[test]
    fn shutdown_interrupts_a_stalled_peer() {
        let (reader, _writer) = rustix::pipe::pipe().unwrap();
        assert_eq!(
            read(reader.into(), 32, &AtomicBool::new(true))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }
    #[test]
    fn clipboard_negotiation_time_counts_toward_the_read_deadline() {
        let (reader, _writer) = rustix::pipe::pipe().unwrap();
        assert_eq!(
            read_until(reader.into(), 32, &AtomicBool::new(false), Instant::now())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
    }
    #[test]
    fn pipe_preserves_bytes() {
        let (reader, writer) = rustix::pipe::pipe().unwrap();
        write(writer.into(), b"line\r\n  \xff", &AtomicBool::new(false)).unwrap();
        assert_eq!(
            read(reader.into(), 32, &AtomicBool::new(false)).unwrap(),
            b"line\r\n  \xff"
        );
    }
}

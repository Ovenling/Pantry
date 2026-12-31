//! Shared wire format for the browser host and Pantry's internal command.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const VERSION: u32 = 2;
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_REPLY_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    ListShelves {
        version: u32,
    },
    Import {
        version: u32,
        shelf: Option<String>,
        item: Item,
    },
}

impl Request {
    pub fn decode(bytes: &[u8]) -> Result<Self, Code> {
        let request = serde_json::from_slice(bytes).map_err(|_| Code::InvalidRequest)?;
        match request {
            Self::ListShelves { version: VERSION }
            | Self::Import {
                version: VERSION, ..
            } => Ok(request),
            _ => Err(Code::IncompatibleVersion),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Item {
    Text {
        text: String,
    },
    Link {
        url: String,
    },
    ImageUrl {
        url: String,
    },
    ImageBytes {
        url: Option<String>,
        size: usize,
        #[serde(skip)]
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Reply {
    Ok { version: u32, shelves: Vec<String> },
    Saved { version: u32 },
    Error { version: u32, code: Code },
}

impl Reply {
    pub fn shelves(shelves: Vec<String>) -> Self {
        Self::Ok {
            version: VERSION,
            shelves,
        }
    }

    pub fn saved() -> Self {
        Self::Saved { version: VERSION }
    }

    pub fn error(code: Code) -> Self {
        Self::Error {
            version: VERSION,
            code,
        }
    }

    pub fn write(&self, output: impl Write) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_REPLY_BYTES {
            bytes = serde_json::to_vec(&Self::error(Code::TooLarge))?;
        }
        write_frame(output, &bytes)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Code {
    InvalidRequest,
    IncompatibleVersion,
    UnsupportedUrl,
    MissingShelf,
    Unavailable,
    Busy,
    TooLarge,
    ImageFailed,
    SaveFailed,
    Cancelled,
    UncertainResult,
}

impl Code {
    pub fn from_frame_error(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::FileTooLarge {
            Self::TooLarge
        } else {
            Self::InvalidRequest
        }
    }
}

pub fn read_frame(mut input: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let size = u32::from_ne_bytes(header) as usize;
    if size > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid message size",
        ));
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn write_frame(mut output: impl Write, bytes: &[u8]) -> io::Result<()> {
    let size = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    output.write_all(&size.to_ne_bytes())?;
    output.write_all(bytes)?;
    output.flush()
}

#[test]
fn obsolete_requests_never_reach_the_daemon() {
    for body in [
        br#"{"version":1,"operation":"list-shelves"}"#.as_slice(),
        br#"{"version":1,"operation":"import","item":{"kind":"text","text":"hi"}}"#,
    ] {
        assert!(matches!(
            Request::decode(body),
            Err(Code::IncompatibleVersion)
        ));
    }
    for body in [
        br#"{"version":2,"operation":"list-shelves"}"#.as_slice(),
        br#"{"version":2,"operation":"import","item":{"kind":"text","text":"hi"}}"#,
    ] {
        assert!(Request::decode(body).is_ok());
    }
}

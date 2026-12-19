//! One bounded newline-delimited JSON request and response.

use crate::handout::Handed;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, BufRead, Read, Write};

const MAX_MESSAGE: u64 = 65_536;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Request {
    Copy { case: Option<String> },
    WorkerCopy,
    Drop { name: String },
    Park { name: String },
    Resume { name: String },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "result", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Reply {
    Copied { copy: Box<Handed> },
    Dropped,
    Parked,
    Resumed,
    Error { cause: String },
}

pub(crate) fn receive<T: DeserializeOwned>(reader: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut bytes = Vec::new();
    let read = reader.take(MAX_MESSAGE + 1).read_until(b'\n', &mut bytes)?;
    if read == 0 {
        return Ok(None);
    }
    if read as u64 > MAX_MESSAGE || bytes.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete or oversized message",
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::from)
}

pub(crate) fn send(writer: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    if bytes.len() as u64 >= MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized message",
        ));
    }
    bytes.push(b'\n');
    writer.write_all(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_service_reply_hides_copy_credentials_in_debug() {
        let copy = Handed {
            name: "example".into(),
            shard: 1,
            schemas: vec!["data".into()],
            env: [("DB".into(), "env-secret".into())].into(),
            urls: vec!["postgres://user:url-secret@localhost/test".into()],
            password: "password-secret".into(),
        };
        let reply = Reply::Copied {
            copy: Box::new(copy),
        };
        let debug = format!("{reply:?}");
        assert!(debug.contains("example"));
        assert!(!debug.contains("secret"));
    }

    #[test]
    fn framed_requests_require_the_whole_message() {
        let mut request = br#"{"operation":"copy","case":"suite::a"}
"#
        .as_slice();
        assert!(matches!(
            receive::<Request>(&mut request).unwrap(),
            Some(Request::Copy { .. })
        ));
        assert!(receive::<Request>(&mut request).unwrap().is_none());
        let mut incomplete = br#"{"operation":"drop","name":"name"}"#.as_slice();
        assert!(receive::<Request>(&mut incomplete).is_err());
        assert!(receive::<Request>(&mut vec![b'a'; MAX_MESSAGE as usize + 1].as_slice()).is_err());
    }
}

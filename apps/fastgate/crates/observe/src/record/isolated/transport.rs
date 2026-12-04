//! Bounded, deadline-aware messages on the decoder's private control socket.

use crate::probe;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    time::Instant,
};

pub(super) const CONTROL_LIMIT: usize = 32 * 1024;
pub(super) const CASE_LIMIT: usize = 256 * 1024;
pub(super) const PRODUCER_LIMIT: usize = 32 * 1024 * 1024;

pub(super) struct Control {
    socket: UnixStream,
    deadline: Instant,
}

impl Control {
    pub(super) fn new(socket: UnixStream, deadline: Instant) -> Self {
        Self { socket, deadline }
    }

    pub(super) fn deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }

    pub(super) fn send<T: Serialize>(&mut self, value: &T, limit: usize) -> io::Result<()> {
        self.send_frame(encode(value, limit)?.ok_or(io::ErrorKind::FileTooLarge)?)
    }

    pub(super) fn send_frame(&mut self, frame: Vec<u8>) -> io::Result<()> {
        let size = u32::try_from(frame.len()).map_err(io::Error::other)?;
        self.write_all(&size.to_le_bytes())?;
        self.write_all(&frame)
    }

    pub(super) fn receive<T: DeserializeOwned>(&mut self, limit: usize) -> io::Result<T> {
        let mut size = [0; 4];
        self.read_exact(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        if size == 0 || size > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut frame = self.take(size as u64);
        let mut decoder = serde_json::Deserializer::from_reader(io::BufReader::new(&mut frame));
        let value = T::deserialize(&mut decoder).map_err(json_error)?;
        decoder.end().map_err(json_error)?;
        if frame.limit() != 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(value)
    }

    pub(super) fn finish_sending(&self) -> io::Result<()> {
        self.socket.shutdown(std::net::Shutdown::Write)
    }

    pub(super) fn expect_eof(&mut self) -> io::Result<()> {
        if self.read(&mut [0])? != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

/// An oversize record writes nothing to the wire, so a caller can still send a refusal or
/// a complete smaller proof. Other encoding errors fail closed.
pub(super) fn encode<T: Serialize>(value: &T, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut buffer = Frame {
        bytes: Vec::new(),
        limit,
    };
    match serde_json::to_writer(&mut buffer, value) {
        Ok(()) => Ok(Some(buffer.bytes)),
        Err(why) if why.io_error_kind() == Some(io::ErrorKind::FileTooLarge) => Ok(None),
        Err(why) => Err(io::Error::other(why)),
    }
}

impl Read for Control {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.socket
            .set_read_timeout(Some(probe::remaining(self.deadline)?))?;
        self.socket.read(bytes).map_err(deadline_error)
    }
}

impl Write for Control {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.socket
            .set_write_timeout(Some(probe::remaining(self.deadline)?))?;
        self.socket.write(bytes).map_err(deadline_error)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn deadline_error(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::WouldBlock => io::ErrorKind::TimedOut.into(),
        _ => error,
    }
}

fn json_error(error: serde_json::Error) -> io::Error {
    error
        .io_error_kind()
        .map_or_else(|| io::ErrorKind::InvalidData.into(), io::Error::from)
}

struct Frame {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn pair() -> (UnixStream, Control) {
        let (peer, local) = UnixStream::pair().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        (peer, Control::new(local, deadline))
    }

    #[test]
    fn the_decoder_accepts_one_exact_message() {
        let (peer, mut reader) = pair();
        let mut writer = Control::new(peer, reader.deadline);
        writer.send(&String::from("ready"), 32).unwrap();
        writer.finish_sending().unwrap();
        assert_eq!(reader.receive::<String>(32).unwrap(), "ready");
        reader.expect_eof().unwrap();
    }

    #[test]
    fn oversize_and_truncated_messages_cannot_supply_decoder_evidence() {
        let (mut peer, mut reader) = pair();
        peer.write_all(&9_u32.to_le_bytes()).unwrap();
        assert_eq!(
            reader.receive::<String>(8).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let (mut peer, mut reader) = pair();
        peer.write_all(&7_u32.to_le_bytes()).unwrap();
        peer.write_all(b"\"ok\"").unwrap();
        drop(peer);
        assert_eq!(
            reader.receive::<String>(8).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn trailing_decoder_bytes_refuse_a_valid_frame() {
        let (mut peer, mut reader) = pair();
        peer.write_all(&4_u32.to_le_bytes()).unwrap();
        peer.write_all(b"\"ok\"x").unwrap();
        assert_eq!(reader.receive::<String>(32).unwrap(), "ok");
        assert_eq!(
            reader.expect_eof().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

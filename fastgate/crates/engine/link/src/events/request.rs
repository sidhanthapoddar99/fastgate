//! A one-shot request on a dedicated peer-checked link. Connecting is
//! the request. Its entire scope is fixed by the worker's sealed plan.
use super::Endpoint;
use std::{io, time::Duration};

pub struct Listener {
    #[cfg(target_os = "linux")]
    inner: super::socket::Tail,
}

pub struct Reply {
    #[cfg(target_os = "linux")]
    stream: std::os::unix::net::UnixStream,
}

#[cfg(target_os = "linux")]
impl Listener {
    pub fn new() -> io::Result<(Self, Endpoint)> {
        let (inner, endpoint) = super::socket::Tail::create()?;
        Ok((Self { inner }, endpoint))
    }

    pub fn accept(&self, pid: u32, birth: u64) -> Option<Reply> {
        Some(Reply {
            stream: self.inner.verified((pid, birth))?,
        })
    }
}

#[cfg(target_os = "linux")]
impl Reply {
    pub fn send(mut self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.stream.set_write_timeout(Some(super::FLUSH_WAIT))?;
        self.stream.set_nonblocking(false)?;
        self.stream.write_all(bytes)?;
        self.stream.shutdown(std::net::Shutdown::Write)
    }
}

#[cfg(target_os = "linux")]
pub fn receive(endpoint: &Endpoint, timeout: Duration) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let Endpoint::Socket { name, coordinator } = endpoint else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    let peer =
        super::socket::Sink::connect(name, *coordinator).ok_or(io::ErrorKind::ConnectionRefused)?;
    peer.set_read_timeout(Some(timeout))?;
    peer.set_nonblocking(false)?;
    let mut bytes = Vec::new();
    peer.take(1 << 20).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(target_os = "linux"))]
mod portable {
    use super::*;
    impl Listener {
        pub fn new() -> io::Result<(Self, Endpoint)> {
            Err(io::ErrorKind::Unsupported.into())
        }
        pub fn accept(&self, _: u32, _: u64) -> Option<Reply> {
            None
        }
    }
    impl Reply {
        pub fn send(self, _: &[u8]) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
    pub fn receive(_: &Endpoint, _: Duration) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
#[cfg(not(target_os = "linux"))]
pub use portable::receive;

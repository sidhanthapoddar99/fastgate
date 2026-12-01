//! One fixed command runs on demand in an independently charged queue scope.

mod engine;

use super::Tool;
use fast_gate_queue::{Lease, Queue};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::{Duration, Instant};

pub(crate) const NAME: &str = "__warm-tool";
const IDLE: Duration = Duration::from_secs(45);
const HANDSHAKE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(15);
const IDENTITY_BYTES: usize = 64;

pub(crate) fn run(args: &[OsString]) -> u8 {
    serve(args).map_or(3, |()| 0)
}

fn serve(args: &[OsString]) -> io::Result<()> {
    let [key, identity, timeout, tool, argv @ ..] = args else {
        return Err(io::Error::other("the warm scope has no invocation"));
    };
    let argv: Vec<String> = argv
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or_else(|| io::Error::other("the warm arguments are not text"))?;
    let key = key.as_encoded_bytes();
    let identity = identity.as_encoded_bytes();
    let tool = tool
        .to_str()
        .and_then(Tool::parse)
        .ok_or_else(|| io::Error::other("the warm tool is not recognized"))?;
    if identity.len() != IDENTITY_BYTES {
        return Err(io::Error::other("the warm invocation is not recognized"));
    }
    let timeout = timeout
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis)
        .filter(|value| !value.is_zero())
        .ok_or_else(|| io::Error::other("the warm invocation has no time cap"))?;
    let located = fast_gate_home::locate().map_err(io::Error::other)?;
    let home = fast_gate_home::Home::existing(&located)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("the warm scope has no fast-gate home"))?;
    let (queue, _) = crate::commands::queue::open_for(&home)
        .map_err(|_| io::Error::other("the warm scope could not verify its queue"))?;
    let lease = own_lease(&queue, tool)?;
    limit_cpus(lease.threads())?;
    let scratch = fast_gate_process::scratch::Scratch::start(
        home.root(),
        lease.run().as_str(),
        &mut Vec::new(),
    )
    .map_err(io::Error::other)?;
    lease
        .register_scratch(scratch.path())
        .map_err(io::Error::other)?;
    let mut engine = engine::Engine::new(tool, argv, scratch.path(), lease.threads())?;
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(key)?)?;
    listen(&listener, identity, IDLE, |stream| {
        check(&lease, &mut engine, stream, timeout)
    })
}

fn own_lease(queue: &Queue, tool: Tool) -> io::Result<Lease> {
    let cutoff = Instant::now() + HANDSHAKE;
    let label = tool.label();
    loop {
        if let Ok(Some(lease)) = queue.enclosing()
            && lease.record().ticket.who.target == label
            && verified_budget(&lease)
        {
            return Ok(lease);
        }
        if Instant::now() >= cutoff {
            return Err(io::Error::other("the warm scope has no verified lease"));
        }
        std::thread::sleep(POLL);
    }
}

fn verified_budget(lease: &Lease) -> bool {
    let Ok(Some(slice)) = lease.enclosing_slice() else {
        return false;
    };
    let Ok(cpu) = std::fs::read_to_string(slice.join("cpu.max")) else {
        return false;
    };
    let mut fields = cpu.split_ascii_whitespace().map(str::parse::<u64>);
    matches!((fields.next(), fields.next()), (Some(Ok(quota)), Some(Ok(period)))
        if quota > 0 && period > 0 && quota <= period.saturating_mul(u64::from(lease.threads())))
        && lease.verify_capture_scope().is_ok()
}

fn limit_cpus(width: u32) -> io::Result<()> {
    use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};
    let allowed = sched_getaffinity(None)?;
    let mut limited = CpuSet::new();
    for core in (0..CpuSet::MAX_CPU)
        .filter(|cpu| allowed.is_set(*cpu))
        .take(width as usize)
    {
        limited.set(core);
    }
    Ok(sched_setaffinity(None, &limited)?)
}

fn listen(
    listener: &UnixListener,
    identity: &[u8],
    idle: Duration,
    mut check: impl FnMut(UnixStream) -> io::Result<bool>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    loop {
        let cutoff = Instant::now() + idle;
        let stream = loop {
            let Some(stream) = accept_before(listener, cutoff)? else {
                return Ok(());
            };
            if matches_client(&stream, identity, cutoff) {
                break stream;
            }
        };
        if !check(stream)? {
            return Ok(());
        }
    }
}

fn accept_before(listener: &UnixListener, cutoff: Instant) -> io::Result<Option<UnixStream>> {
    while Instant::now() < cutoff {
        match listener.accept() {
            Ok((stream, _)) => return Ok(Some(stream)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(POLL.min(cutoff.saturating_duration_since(Instant::now())));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn matches_client(mut stream: &UnixStream, identity: &[u8], cutoff: Instant) -> bool {
    let Ok(peer) = rustix::net::sockopt::socket_peercred(stream) else {
        return false;
    };
    if peer.uid != rustix::process::geteuid() {
        return false;
    }
    let mut request = [0; IDENTITY_BYTES];
    let remaining = cutoff
        .saturating_duration_since(Instant::now())
        .min(HANDSHAKE);
    !remaining.is_zero()
        && stream.set_read_timeout(Some(remaining)).is_ok()
        && stream.read_exact(&mut request).is_ok()
        && request == identity
}

fn check(
    lease: &Lease,
    engine: &mut engine::Engine,
    mut stream: UnixStream,
    timeout: Duration,
) -> io::Result<bool> {
    let arrived = Instant::now();
    let cap = arrived
        .checked_add(timeout)
        .ok_or_else(|| io::Error::other("the warm time cap is too large"))?;
    lease.capture_check(true)(false, Some(cap), &mut || {
        engine.begin().map_err(|error| {
            fast_gate_diag::Diagnostic::error(
                &fast_gate_diag::codes::run::CANNOT_START,
                error.to_string(),
            )
            .into()
        })
    })
    .map_err(io::Error::other)?;
    let Some((exit, output)) = engine.end(&mut stream, cap)? else {
        return Ok(false);
    };
    let wall = u64::try_from(arrived.elapsed().as_millis()).unwrap_or(u64::MAX);
    stream.set_write_timeout(Some(HANDSHAKE))?;
    stream.write_all(&exit.to_le_bytes())?;
    stream.write_all(&wall.to_le_bytes())?;
    stream.write_all(&(output.len() as u32).to_le_bytes())?;
    stream.write_all(&output)?;
    stream.set_read_timeout(Some(HANDSHAKE))?;
    let mut retain = [0];
    stream.read_exact(&mut retain)?;
    Ok(retain == [1])
}

fn wait<T>(
    stream: &mut UnixStream,
    cutoff: Instant,
    mut result: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<T> {
    stream.set_nonblocking(true)?;
    while Instant::now() < cutoff {
        if let Some(status) = result()? {
            stream.set_nonblocking(false)?;
            return Ok(status);
        }
        match stream.read(&mut [0]) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            _ => return Err(io::Error::other("the warm requester disconnected")),
        }
        std::thread::sleep(POLL.min(cutoff.saturating_duration_since(Instant::now())));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "the warm command reached its time cap",
    ))
}

pub(super) struct Client(UnixStream);

pub(super) struct Checked {
    pub exit: i32,
    pub wall_ms: u64,
    pub output: Vec<u8>,
}

impl Client {
    pub fn connect(key: &str, identity: &str, timeout: Duration) -> io::Result<Self> {
        let mut stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(key)?)?;
        let peer = rustix::net::sockopt::socket_peercred(&stream)?;
        if peer.uid != rustix::process::geteuid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the warm scope belongs to another user",
            ));
        }
        stream.set_write_timeout(Some(HANDSHAKE))?;
        stream.write_all(identity.as_bytes())?;
        stream.set_read_timeout(Some(timeout.saturating_add(HANDSHAKE)))?;
        Ok(Self(stream))
    }

    pub fn await_ready(key: &str, identity: &str, timeout: Duration) -> io::Result<Self> {
        let cutoff = Instant::now() + HANDSHAKE;
        loop {
            match Self::connect(key, identity, timeout) {
                Err(error)
                    if error.kind() == io::ErrorKind::ConnectionRefused
                        && Instant::now() < cutoff =>
                {
                    std::thread::sleep(POLL);
                }
                result => return result,
            }
        }
    }

    pub fn result(&mut self) -> io::Result<Checked> {
        let mut exit = [0; 4];
        let mut wall = [0; 8];
        let mut length = [0; 4];
        self.0.read_exact(&mut exit)?;
        self.0.read_exact(&mut wall)?;
        self.0.read_exact(&mut length)?;
        let length = u32::from_le_bytes(length);
        if length >= (1 << 20) {
            return Err(io::Error::other("the warm output exceeded its size limit"));
        }
        let mut output = vec![0; length as usize];
        self.0.read_exact(&mut output)?;
        Ok(Checked {
            exit: i32::from_le_bytes(exit),
            wall_ms: u64::from_le_bytes(wall),
            output,
        })
    }

    pub fn finish(mut self, retain: bool) -> io::Result<()> {
        self.0.write_all(&[u8::from(retain)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unused_listener_expires_without_running_any_work() {
        let folder = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(folder.path().join("tool.sock")).unwrap();
        let idle = Duration::from_millis(25);
        let began = Instant::now();
        listen(&listener, &[0; IDENTITY_BYTES], idle, |_| {
            panic!("no work was requested")
        })
        .unwrap();
        assert!(began.elapsed() >= idle);
    }
}

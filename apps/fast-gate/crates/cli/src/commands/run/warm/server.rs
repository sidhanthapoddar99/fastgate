//! One fixed command runs on demand in an independently charged queue scope.

mod engine;
mod protocol;

use super::{Tool, credit::Credit};
use fast_gate_queue::{Lease, Queue};
pub(super) use protocol::Client;
use protocol::Request;
use std::ffi::OsString;
use std::io::{self, Read};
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
    let scratch = lease.tool_scratch()?;
    let mut engine = engine::Engine::new(tool, argv, &scratch, lease.threads())?;
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(key)?)?;
    let mut credit = Credit::default();
    listen(&listener, identity, IDLE, |stream, request| {
        if !protocol::offer(&stream, lease.run().as_str(), &mut credit, &request)? {
            return Ok(Interaction::Skipped);
        }
        let mut stream = stream;
        let Some(checked) = check(&lease, &mut engine, &mut stream, timeout)? else {
            return Ok(Interaction::Retire);
        };
        Ok(
            if protocol::settle(stream, &mut credit, request, checked)? {
                Interaction::Ran
            } else {
                Interaction::Retire
            },
        )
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

enum Interaction {
    Skipped,
    Ran,
    Retire,
}

fn listen(
    listener: &UnixListener,
    identity: &[u8],
    idle: Duration,
    mut check: impl FnMut(UnixStream, Request) -> io::Result<Interaction>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let mut cutoff = Instant::now() + idle;
    loop {
        let (stream, request) = loop {
            let Some(stream) = accept_before(listener, cutoff)? else {
                return Ok(());
            };
            if let Some(request) = request(&stream, identity, cutoff) {
                break (stream, request);
            }
        };
        match check(stream, request)? {
            Interaction::Skipped => {}
            Interaction::Ran => cutoff = Instant::now() + idle,
            Interaction::Retire => return Ok(()),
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

fn request(mut stream: &UnixStream, identity: &[u8], cutoff: Instant) -> Option<Request> {
    let peer = rustix::net::sockopt::socket_peercred(stream).ok()?;
    if peer.uid != rustix::process::geteuid() {
        return None;
    }
    let mut presented = [0; IDENTITY_BYTES];
    let remaining = cutoff
        .saturating_duration_since(Instant::now())
        .min(HANDSHAKE);
    if remaining.is_zero() {
        return None;
    }
    stream.set_read_timeout(Some(remaining)).ok()?;
    stream.read_exact(&mut presented).ok()?;
    if presented != identity {
        return None;
    }
    let request = Request::read(&mut stream).ok()?;
    (matches!(request, Request::Shadow)
        || protocol::same_binary(peer.pid.as_raw_nonzero().get() as u32))
    .then_some(request)
}

fn check(
    lease: &Lease,
    engine: &mut engine::Engine,
    stream: &mut UnixStream,
    timeout: Duration,
) -> io::Result<Option<Checked>> {
    let arrived = Instant::now();
    engine.verify_inputs()?;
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
    let Some((exit, output)) = engine.end(stream, cap)? else {
        return Ok(None);
    };
    engine.verify_inputs()?;
    let wall_ms = u64::try_from(arrived.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(Some(Checked {
        exit,
        wall_ms,
        output,
    }))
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

pub(super) struct Checked {
    pub exit: i32,
    pub wall_ms: u64,
    pub output: Vec<u8>,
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
        listen(&listener, &[0; IDENTITY_BYTES], idle, |_, _| {
            panic!("no work was requested")
        })
        .unwrap();
        assert!(began.elapsed() >= idle);
    }
}

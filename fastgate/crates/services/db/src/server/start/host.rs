//! When a server on the machine's own network counts as ready.
//!
//! No wall stands around it there: PostgreSQL listens on this machine's loopback address, which
//! every user of the machine reaches, and an image can let that address in without a password. So
//! it is ready only once sign-ins from outside the container showed that it asks for one: the
//! broker's random password got in and an empty one was refused, on each loopback address where
//! anything listens. Any other answer ends the try, and the server starts with a published port.

use super::{Shard, check_running, docker};
use crate::server::target;
use crate::wire::{Conn, PgError, Row};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// What a try on the machine's own network came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Tried {
    /// The server runs, and only its password opens it.
    Ready,
    /// Another program took the port before PostgreSQL did.
    PortTaken,
    /// The server does not belong on this network, and why.
    Unfit(String),
}

/// How often a wait looks at the container itself.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// How long a sign-in may take. Another program can hold the port and never answer.
const SIGN_IN: Duration = Duration::from_secs(5);

/// Whether nothing on this machine holds `port` now, and no shard of `beside` will: a shard that
/// starts takes its port a second later, and knows the same password as this one.
pub(super) fn is_free(port: u16, beside: &[Shard]) -> bool {
    beside.iter().all(|shard| shard.port != port)
        && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// Waits until the sign-ins from outside say what `shard` is, or its container shows that they
/// never will: it ended, or it answers inside and not outside.
pub(super) fn wait_ready(
    shard: &Shard,
    password: &str,
    deadline: Instant,
) -> fastgate_diag::Result<Tried> {
    let mut look = Instant::now() + LOOK_EVERY;
    let mut inside = false;
    loop {
        check_running()?;
        match proof(shard.port, password) {
            Proof::Proved => return Ok(alone(shard)),
            Proof::Unfit(why) => return Ok(Tried::Unfit(why)),
            Proof::Silent(why) if inside || Instant::now() > deadline => {
                return Ok(Tried::Unfit(format!("nothing answered outside: {why}")));
            }
            Proof::Silent(_) => {}
        }
        if Instant::now() > look {
            if docker::ended(&shard.container_id)? {
                return Ok(match is_free(shard.port, &[]) {
                    true => Tried::Unfit("the server ended by itself".into()),
                    false => Tried::PortTaken,
                });
            }
            inside = docker::answers_inside(&shard.container_id)?;
            look = Instant::now() + LOOK_EVERY;
        }
        if !inside {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Whether PostgreSQL is the only program in the container: another could open a port of its own
/// on this machine, which a published server's container keeps inside.
fn alone(shard: &Shard) -> Tried {
    // Docker asks the machine's `ps`, which can be missing.
    let programs = docker::programs(&shard.container_id).unwrap_or_default();
    match programs.iter().find(|name| *name != "postgres") {
        Some(other) => Tried::Unfit(format!("its container runs {other} beside PostgreSQL")),
        None if programs.is_empty() => {
            Tried::Unfit("Docker does not say what its container runs".into())
        }
        None => Tried::Ready,
    }
}

/// What the sign-ins on a port say.
#[derive(Debug, PartialEq, Eq)]
enum Proof {
    /// The password opens the server and nothing else does.
    Proved,
    /// Nothing took a sign-in yet, as before the server is up.
    Silent(String),
    Unfit(String),
}

fn proof(port: u16, password: &str) -> Proof {
    match locked("127.0.0.1", port, password) {
        Proof::Proved => {}
        other => return other,
    }
    let address = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    match TcpStream::connect_timeout(&address, SIGN_IN) {
        // The probe's connection ends before the sign-ins there begin.
        Ok(probe) => drop(probe),
        Err(e) if e.kind() == ErrorKind::TimedOut => {
            return Proof::Unfit(format!("[::1]:{port} gave no answer"));
        }
        // Refused, or this machine has no such address: nothing listens there.
        Err(_) => return Proof::Proved,
    }
    match locked("::1", port, password) {
        Proof::Silent(why) => Proof::Unfit(format!("[::1]:{port} is another program's: {why}")),
        other => other,
    }
}

/// Whether the server at `host` lets the password in, refuses an empty one, and says that no
/// other way in from this machine stands open.
fn locked(host: &str, port: u16, password: &str) -> Proof {
    let sign_in = |password: &str| {
        let mut target = target(port, password, crate::ident::MANAGEMENT_DB);
        target.host = host.into();
        target.timeout = SIGN_IN;
        Conn::connect(&target)
    };
    let said = sign_in(password).and_then(|mut conn| conn.query(WAYS_IN));
    match said {
        Ok(rows) => {
            if let Some(why) = open_way(&rows) {
                return Proof::Unfit(why);
            }
        }
        Err(e) if not_up(&e) => return Proof::Silent(e.to_string()),
        Err(e) => return Proof::Unfit(format!("it did not take the password: {e}")),
    }
    match sign_in("") {
        Err(PgError::Server { code, .. }) if code.starts_with("28") => Proof::Proved,
        Err(e) => Proof::Unfit(format!("it did not refuse a sign-in with no password: {e}")),
        Ok(_) => Proof::Unfit("it let a sign-in with no password in".into()),
    }
}

/// Whether `e` is what a server says that is not up yet, or nobody's word at all.
fn not_up(e: &PgError) -> bool {
    match e {
        PgError::Io(_) | PgError::Busy(_) => true,
        PgError::Server { code, .. } => code == "57P03",
        PgError::Protocol(_) | PgError::Auth(_) => false,
    }
}

/// Where the server listens, over TCP and with its Unix sockets, and how many of its rules let a
/// connection over TCP in without the password, for any role or database.
const WAYS_IN: &str = "SELECT current_setting('listen_addresses'), \
     current_setting('unix_socket_directories'), \
     (SELECT count(*) FROM pg_hba_file_rules \
      WHERE type <> 'local' AND auth_method NOT IN ('scram-sha-256', 'reject'))";

/// The way into the server that its password does not close, if [`WAYS_IN`] names one. A Unix
/// socket whose name starts with `@` lies in the network itself and not in the container's files.
fn open_way(rows: &[Row]) -> Option<String> {
    let [row] = rows else {
        return Some("it did not say where it listens".into());
    };
    let [Some(addresses), Some(sockets), Some(open)] = &row[..] else {
        return Some("it did not say all of where it listens".into());
    };
    if addresses != "127.0.0.1" {
        return Some(format!("it listens on `{addresses}`"));
    }
    if sockets.split(',').any(|dir| dir.trim().starts_with('@')) {
        return Some(format!("its Unix socket is `{sockets}`"));
    }
    (open != "0").then(|| format!("{open} of its rules let a sign-in in without the password"))
}

#[cfg(test)]
mod tests;

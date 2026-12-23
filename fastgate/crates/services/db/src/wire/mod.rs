//! A small PostgreSQL client: connect over TCP, sign in, and run simple queries.
//!
//! The broker sends a handful of statements per test case (drop, create, record), and `wrap-db`
//! starts about 650 times a run, so the client is the protocol's simple-query subset with no async
//! runtime: a start-up message, SCRAM-SHA-256 sign-in, and `Query`. Every value
//! comes back as text, as the simple protocol sends it.

pub mod base64;
mod error;
#[cfg(test)]
pub(crate) mod fake_server;
mod frame;
mod quote;
pub mod scram;

pub use error::PgError;
pub use quote::{ident, literal};

use frame::{Reader, message};
use std::io::{self, Write};
use std::net::TcpStream;
use std::time::Duration;

/// How to reach and sign in to a server.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub database: String,
    /// How long connecting, and each read or write, may take.
    pub timeout: Duration,
    /// The deadline of the target that waits, when the broker signs in: a wait for one of the
    /// broker's own places ends there.
    pub until: Option<std::time::Instant>,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("database", &self.database)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// One result row; `None` is SQL NULL.
pub type Row = Vec<Option<String>>;

trait Stream: io::Read + io::Write + Send {}
impl<T: io::Read + io::Write + Send> Stream for T {}

/// Where a sign-in stands. Each step is allowed only from the one before it.
#[derive(PartialEq, Eq)]
enum SignIn {
    Start,
    /// The client's first SCRAM message is sent.
    Started(Box<scram::Exchange>),
    /// The client's proof is sent.
    Proved(Box<scram::Exchange>),
    /// The server's signature matched.
    Verified,
    Done,
}

/// An open, signed-in connection.
pub struct Conn {
    stream: Box<dyn Stream>,
    /// The broker's place it is opened on, until a case's room pays for it.
    place: Option<crate::lock::Held>,
}

impl Conn {
    /// Signs in to `target`. The broker's own sign-ins take one of its places first.
    pub fn connect(target: &Target) -> Result<Self, PgError> {
        let mut place = None;
        if target.user == crate::server::USER {
            use crate::server::admin::Traffic;
            let traffic = if target.database == crate::ident::MANAGEMENT_DB {
                Traffic::Management
            } else {
                Traffic::Schema
            };
            let taken = crate::server::admin::take(target.port, traffic, target.until);
            place = Some(taken.map_err(PgError::of_wait)?);
        }
        Self::open(target, place)
    }

    /// Signs in to `target` as a project's own tool does, such as a migration in a template build
    /// with the superuser's URL: with none of the broker's places.
    #[cfg(feature = "test-fixtures")]
    pub fn connect_as_project(target: &Target) -> Result<Self, PgError> {
        Self::open(target, None)
    }

    /// Signs in to `target` as the broker on a connection of a case's own room, which takes none
    /// of the broker's places. Only for a case whose room is reserved and not in use yet.
    pub(crate) fn connect_in_room(target: &Target) -> Result<Self, PgError> {
        Self::open(target, None)
    }

    /// Lets the broker's place go, because the room of a case pays for this connection from now
    /// on: the room is reserved, and the case does not use all of it.
    pub(crate) fn move_into_room(&mut self) {
        self.place = None;
    }

    fn open(target: &Target, place: Option<crate::lock::Held>) -> Result<Self, PgError> {
        let (host, port) = (target.host.as_str(), target.port);
        let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host, port))?
            .next()
            .ok_or_else(|| PgError::Io(format!("{host}:{port} resolves to nothing")))?;
        let stream = TcpStream::connect_timeout(&addr, target.timeout)
            .map_err(|e| PgError::Io(format!("{host}:{port}: {e}")))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(target.timeout))?;
        stream.set_write_timeout(Some(target.timeout))?;
        let mut conn = Self {
            stream: Box::new(stream),
            place,
        };
        conn.start(target)?;
        Ok(conn)
    }

    fn start(&mut self, target: &Target) -> Result<(), PgError> {
        let mut body = 196_608i32.to_be_bytes().to_vec(); // protocol 3.0
        for (k, v) in [
            ("user", target.user.as_str()),
            ("database", target.database.as_str()),
            ("application_name", "fastgate"),
            ("client_encoding", "UTF8"),
        ] {
            body.extend_from_slice(k.as_bytes());
            body.push(0);
            body.extend_from_slice(v.as_bytes());
            body.push(0);
        }
        body.push(0);
        let mut out = ((body.len() + 4) as i32).to_be_bytes().to_vec();
        out.extend_from_slice(&body);
        self.stream.write_all(&out)?;
        self.sign_in(target.password.as_deref())?;
        self.until_ready(&mut Vec::new())
    }

    /// SCRAM-SHA-256 only, to the end: `AuthenticationOk` counts only after the server proved it
    /// knows the password. Trust, a cleartext or an MD5 password request is refused, so a server
    /// that is not the broker's own never gets a password and never passes for it.
    fn sign_in(&mut self, password: Option<&str>) -> Result<(), PgError> {
        let password =
            password.ok_or_else(|| PgError::Auth("no password to sign in with".into()))?;
        let mut state = SignIn::Start;
        loop {
            let (tag, body) = self.read()?;
            match tag {
                b'R' => {
                    state = self.auth_step(state, password, &body)?;
                    if state == SignIn::Done {
                        return Ok(());
                    }
                }
                b'E' => return Err(server_error(&body)),
                b'v' => {} // NegotiateProtocolVersion: 3.0 is what we asked for.
                other => {
                    return Err(PgError::Protocol(format!(
                        "unexpected message {:?} during sign-in",
                        other as char
                    )));
                }
            }
        }
    }

    /// One authentication message, in `state`; returns the next state.
    fn auth_step(&mut self, state: SignIn, password: &str, body: &[u8]) -> Result<SignIn, PgError> {
        let mut r = Reader::new(body);
        match (state, r.i32()?) {
            (SignIn::Start, 10) => self.offer_scram(&mut r),
            (SignIn::Started(mut x), 11) => {
                let fin = x
                    .client_final(password, &r.rest_text()?)
                    .map_err(PgError::Auth)?;
                self.send(b'p', fin.as_bytes())?;
                Ok(SignIn::Proved(x))
            }
            (SignIn::Proved(x), 12) => {
                x.verify(&r.rest_text()?).map_err(PgError::Auth)?;
                Ok(SignIn::Verified)
            }
            (SignIn::Verified, 0) => Ok(SignIn::Done),
            (state, method) => Err(refused(&state, method)),
        }
    }

    /// Answer the server's list of methods with SCRAM-SHA-256's first message.
    fn offer_scram(&mut self, r: &mut Reader<'_>) -> Result<SignIn, PgError> {
        let mut offered = Vec::new();
        while let Some(m) = r.cstr_or_end()? {
            offered.push(m);
        }
        if !offered.iter().any(|m| m == "SCRAM-SHA-256") {
            return Err(PgError::Auth(format!(
                "the server offers only {}",
                offered.join(", ")
            )));
        }
        let x = scram::Exchange::new(random_nonce()?);
        let first = x.client_first();
        let mut b = cstr("SCRAM-SHA-256");
        b.extend_from_slice(&(first.len() as i32).to_be_bytes());
        b.extend_from_slice(first.as_bytes());
        self.send(b'p', &b)?;
        Ok(SignIn::Started(Box::new(x)))
    }

    /// Run one or more statements, and return the rows of each statement that returned rows, in order.
    /// A refused statement stops the rest and returns the server's error.
    pub fn query(&mut self, sql: &str) -> Result<Vec<Row>, PgError> {
        if sql.contains('\0') {
            return Err(PgError::Protocol("a statement holds a NUL byte".into()));
        }
        self.send(b'Q', &cstr(sql))?;
        let mut rows = Vec::new();
        self.until_ready(&mut rows)?;
        Ok(rows)
    }

    /// Run statements that return nothing.
    pub fn execute(&mut self, sql: &str) -> Result<(), PgError> {
        self.query(sql).map(drop)
    }

    fn until_ready(&mut self, rows: &mut Vec<Row>) -> Result<(), PgError> {
        let mut failure = None;
        loop {
            // A fatal error ends the session with no `ReadyForQuery`: the server's own words say
            // why, not the closed stream after them.
            let (tag, body) = match self.read() {
                Ok(message) => message,
                Err(closed) => return Err(failure.unwrap_or(closed)),
            };
            match tag {
                b'Z' => return failure.map_or(Ok(()), Err),
                b'E' => failure = failure.or(Some(server_error(&body))),
                b'D' => rows.push(data_row(&body)?),
                // Row descriptions, command tags, notices, parameter statuses, key data, empty
                // queries and notifications carry nothing the broker reads.
                b'T' | b'C' | b'N' | b'S' | b'K' | b'I' | b'A' => {}
                other => {
                    return Err(PgError::Protocol(format!(
                        "unexpected message {:?}",
                        other as char
                    )));
                }
            }
        }
    }

    fn send(&mut self, tag: u8, body: &[u8]) -> Result<(), PgError> {
        self.stream.write_all(&message(tag, body))?;
        Ok(())
    }

    fn read(&mut self) -> Result<(u8, Vec<u8>), PgError> {
        frame::read(&mut self.stream)
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.stream.write_all(&message(b'X', &[]));
    }
}

/// Why a sign-in message out of the SCRAM order is refused.
fn refused(state: &SignIn, method: i32) -> PgError {
    PgError::Auth(match (state, method) {
        (SignIn::Start, 0) => "the server let us in without a password; the broker signs in only to a server that proves it knows the password".into(),
        (_, 0) => "the server let us in before it proved it knows the password".into(),
        (_, 3 | 5) => format!(
            "the server asked for a {} password; the broker sends a password only through SCRAM-SHA-256",
            if method == 3 { "cleartext" } else { "MD5" }
        ),
        (_, other) => format!(
            "sign-in message {other} out of order or not supported; the broker uses SCRAM-SHA-256 only"
        ),
    })
}

fn cstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

fn data_row(body: &[u8]) -> Result<Row, PgError> {
    let mut r = Reader::new(body);
    let n = r.i16()?;
    (0..n)
        .map(|_| {
            let len = r.i32()?;
            if len < 0 {
                return Ok(None);
            }
            let bytes = r.bytes(len as usize)?;
            String::from_utf8(bytes.to_vec())
                .map(Some)
                .map_err(|_| PgError::Protocol("a value is not UTF-8".into()))
        })
        .collect()
}

fn server_error(body: &[u8]) -> PgError {
    let (mut code, mut message, mut detail) = (String::new(), String::new(), String::new());
    let mut r = Reader::new(body);
    while let Ok(kind) = r.u8() {
        if kind == 0 {
            break;
        }
        let Ok(Some(value)) = r.cstr_or_end() else {
            break;
        };
        match kind {
            b'C' => code = value,
            b'M' => message = value,
            b'D' => detail = value,
            _ => {}
        }
    }
    if !detail.is_empty() {
        message = format!("{message}: {detail}");
    }
    PgError::Server { code, message }
}

/// Random lowercase hex, `bytes` bytes long, from the kernel.
pub fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0u8; bytes];
    io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut buf)?;
    Ok(fastgate_base::hex::encode(&buf))
}

fn random_nonce() -> Result<String, PgError> {
    Ok(random_hex(18)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that sends `script` and keeps what the client writes.
    struct Scripted {
        input: io::Cursor<Vec<u8>>,
    }

    impl io::Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            io::Read::read(&mut self.input, buf)
        }
    }

    impl io::Write for Scripted {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn auth(code: i32, rest: &[u8]) -> Vec<u8> {
        let mut body = code.to_be_bytes().to_vec();
        body.extend_from_slice(rest);
        message(b'R', &body)
    }

    fn sign_in_against(script: Vec<u8>) -> Result<(), PgError> {
        let mut conn = Conn {
            stream: Box::new(Scripted {
                input: io::Cursor::new(script),
            }),
            place: None,
        };
        conn.sign_in(Some("secret"))
    }

    #[test]
    fn only_a_scram_server_that_proves_the_password_is_signed_in_to() {
        let trust = sign_in_against(auth(0, &[]));
        assert!(
            matches!(&trust, Err(PgError::Auth(m)) if m.contains("without a password")),
            "{trust:?}"
        );
        let cleartext = sign_in_against(auth(3, &[]));
        assert!(
            matches!(&cleartext, Err(PgError::Auth(m)) if m.contains("cleartext")),
            "{cleartext:?}"
        );
        let md5 = sign_in_against(auth(5, &[1, 2, 3, 4]));
        assert!(
            matches!(&md5, Err(PgError::Auth(m)) if m.contains("MD5")),
            "{md5:?}"
        );
        // SCRAM started, then Ok with no server-final: the server never proved the password.
        let mut early = auth(10, b"SCRAM-SHA-256\0\0");
        early.extend(auth(0, &[]));
        let early = sign_in_against(early);
        assert!(
            matches!(&early, Err(PgError::Auth(m)) if m.contains("before it proved")),
            "{early:?}"
        );
        // A final message before the client's proof is out of order.
        let mut skipped = auth(10, b"SCRAM-SHA-256\0\0");
        skipped.extend(auth(12, b"v=AAAA"));
        assert!(sign_in_against(skipped).is_err());
    }

    /// A role at its connection limit is refused after sign-in, and the server closes the stream
    /// with no `ReadyForQuery`: the refusal is the error, not the closed stream.
    #[test]
    fn a_fatal_error_before_ready_is_the_servers_refusal() {
        let mut body = Vec::new();
        for (k, v) in [
            (b'S', "FATAL"),
            (b'C', "53300"),
            (b'M', "too many connections for role \"fgc_a\""),
        ] {
            body.push(k);
            body.extend_from_slice(&cstr(v));
        }
        body.push(0);
        let mut conn = Conn {
            stream: Box::new(Scripted {
                input: io::Cursor::new(message(b'E', &body)),
            }),
            place: None,
        };
        let refused = conn.until_ready(&mut Vec::new());
        assert!(
            matches!(&refused, Err(PgError::Server { code, .. }) if code == "53300"),
            "{refused:?}"
        );
    }

    #[test]
    fn quoting_doubles_the_quote() {
        assert_eq!(ident(r#"a"b"#), r#""a""b""#);
        assert_eq!(literal("it's"), "'it''s'");
    }

    #[test]
    fn a_server_error_keeps_code_message_and_detail() {
        let mut body = Vec::new();
        for (k, v) in [
            (b'S', "ERROR"),
            (b'C', "55006"),
            (b'M', "busy"),
            (b'D', "1 session"),
        ] {
            body.push(k);
            body.extend_from_slice(&cstr(v));
        }
        body.push(0);
        assert_eq!(
            server_error(&body),
            PgError::Server {
                code: "55006".into(),
                message: "busy: 1 session".into()
            }
        );
    }
}

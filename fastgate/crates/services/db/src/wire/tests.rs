//! The client's sign-in, its errors and its quoting, against scripted answers.

use super::*;

impl Stream for Scripted {}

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
        place_at: None,
        room: None,
        end: end::End::Open,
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
        place_at: None,
        room: None,
        end: end::End::Open,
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

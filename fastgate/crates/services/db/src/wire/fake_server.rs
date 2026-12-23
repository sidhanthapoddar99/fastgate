//! A PostgreSQL stand-in for unit tests: it signs a client in with SCRAM-SHA-256 at one PBKDF2
//! round, answers each simple query with the rows a test gives, and counts the connections it
//! accepts.

use super::frame::{self, message};
use super::{Row, base64, scram};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

type Answer = dyn Fn(&str) -> Vec<Row> + Send + Sync;
type Goodbye = dyn Fn(&str) + Send + Sync;

pub(crate) struct FakeServer {
    pub(crate) port: u16,
    accepted: Arc<AtomicUsize>,
}

impl FakeServer {
    /// Listens on a free local port; each connection is served on its own thread.
    pub(crate) fn start(
        password: &str,
        answer: impl Fn(&str) -> Vec<Row> + Send + Sync + 'static,
    ) -> Self {
        Self::start_with_goodbye(password, answer, |_| {})
    }

    /// [`Self::start`], with `goodbye` run between a client's goodbye and the end of its stream. It
    /// gets the client's last query.
    pub(crate) fn start_with_goodbye(
        password: &str,
        answer: impl Fn(&str) -> Vec<Row> + Send + Sync + 'static,
        goodbye: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener");
        let port = listener.local_addr().expect("an address").port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let answer: Arc<Answer> = Arc::new(answer);
        let goodbye: Arc<Goodbye> = Arc::new(goodbye);
        let password = password.to_owned();
        let counted = Arc::clone(&accepted);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                counted.fetch_add(1, Ordering::SeqCst);
                let (answer, password) = (Arc::clone(&answer), password.clone());
                let goodbye = Arc::clone(&goodbye);
                std::thread::spawn(move || serve(stream, &password, &*answer, &*goodbye));
            }
        });
        Self { port, accepted }
    }

    pub(crate) fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

fn serve(
    mut s: TcpStream,
    password: &str,
    answer: &Answer,
    goodbye: &Goodbye,
) -> std::io::Result<()> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let mut startup = vec![0u8; usize::try_from(i32::from_be_bytes(len)).unwrap_or(4) - 4];
    s.read_exact(&mut startup)?;
    sign_in(&mut s, password)?;
    let mut last = String::new();
    loop {
        let Ok((tag, body)) = frame::read(&mut s) else {
            return Ok(());
        };
        match tag {
            b'Q' => {
                last =
                    String::from_utf8_lossy(body.strip_suffix(&[0]).unwrap_or(&body)).into_owned();
                for row in answer(&last) {
                    s.write_all(&data_row(&row))?;
                }
                s.write_all(&message(b'C', b"SELECT\0"))?;
                s.write_all(&message(b'Z', b"I"))?;
            }
            b'X' => {
                goodbye(&last);
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
}

fn sign_in(s: &mut TcpStream, password: &str) -> std::io::Result<()> {
    s.write_all(&auth(10, b"SCRAM-SHA-256\0\0"))?;
    let (_, initial) = frame::read(s).map_err(|e| std::io::Error::other(format!("{e:?}")))?;
    let mechanism_end = initial.iter().position(|b| *b == 0).unwrap_or(0);
    let client_first = String::from_utf8_lossy(&initial[mechanism_end + 5..]).into_owned();
    let first_bare = client_first.strip_prefix("n,,").unwrap_or(&client_first);
    let nonce = first_bare.split_once("r=").map_or("", |(_, n)| n);
    let salt = b"fake-salt";
    let server_first = format!("r={nonce}server,s={},i=1", base64::encode(salt));
    s.write_all(&auth(11, server_first.as_bytes()))?;
    let (_, client_final) = frame::read(s).map_err(|e| std::io::Error::other(format!("{e:?}")))?;
    let client_final = String::from_utf8_lossy(&client_final).into_owned();
    let without_proof = client_final.split_once(",p=").map_or("", |(w, _)| w);
    let mut first_block = salt.to_vec();
    first_block.extend_from_slice(&1u32.to_be_bytes());
    let salted = scram::hmac(password.as_bytes(), &first_block);
    let server_key = scram::hmac(&salted, b"Server Key");
    let auth_message = format!("{first_bare},{server_first},{without_proof}");
    let signature = scram::hmac(&server_key, auth_message.as_bytes());
    s.write_all(&auth(
        12,
        format!("v={}", base64::encode(&signature)).as_bytes(),
    ))?;
    s.write_all(&auth(0, &[]))?;
    s.write_all(&message(b'Z', b"I"))
}

fn auth(code: i32, rest: &[u8]) -> Vec<u8> {
    let mut body = code.to_be_bytes().to_vec();
    body.extend_from_slice(rest);
    message(b'R', &body)
}

fn data_row(row: &Row) -> Vec<u8> {
    let mut body = i16::try_from(row.len())
        .expect("few columns")
        .to_be_bytes()
        .to_vec();
    for value in row {
        match value {
            Some(v) => {
                body.extend_from_slice(&i32::try_from(v.len()).expect("short").to_be_bytes());
                body.extend_from_slice(v.as_bytes());
            }
            None => body.extend_from_slice(&(-1i32).to_be_bytes()),
        }
    }
    message(b'D', &body)
}

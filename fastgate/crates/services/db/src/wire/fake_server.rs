//! A PostgreSQL stand-in for unit tests: it signs a client in with SCRAM-SHA-256 at one PBKDF2
//! round, or as another [`Door`] does, answers each simple query with the rows a test gives, and
//! counts the connections it accepts.

use super::frame::{self, message};
use super::{Row, base64, scram};
use sha2::Digest;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

type Answer = dyn Fn(&str) -> Vec<Row> + Send + Sync;
type Goodbye = dyn Fn(&str) + Send + Sync;

/// How the stand-in meets a client.
#[derive(Clone, Copy)]
pub(crate) enum Door {
    /// Its password alone lets a client in.
    Locked,
    /// It lets everyone in without a question, as a rule of `trust` does.
    Open,
    /// It says that the server is still starting.
    Starting,
    /// It hangs up, as a program does that knows nothing of PostgreSQL.
    Shut,
}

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
        Self::start_at(listener, password, |_| Door::Locked, answer, goodbye)
    }

    /// [`Self::start_with_goodbye`] on `listener`, where `door` meets each client by its number,
    /// counted from 1.
    pub(crate) fn start_at(
        listener: TcpListener,
        password: &str,
        door: impl Fn(usize) -> Door + Send + 'static,
        answer: impl Fn(&str) -> Vec<Row> + Send + Sync + 'static,
        goodbye: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let port = listener.local_addr().expect("an address").port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let answer: Arc<Answer> = Arc::new(answer);
        let goodbye: Arc<Goodbye> = Arc::new(goodbye);
        let password = password.to_owned();
        let counted = Arc::clone(&accepted);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let door = door(counted.fetch_add(1, Ordering::SeqCst) + 1);
                let (answer, password) = (Arc::clone(&answer), password.clone());
                let goodbye = Arc::clone(&goodbye);
                std::thread::spawn(move || serve(stream, (&password, door), &*answer, &*goodbye));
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
    (password, door): (&str, Door),
    answer: &Answer,
    goodbye: &Goodbye,
) -> std::io::Result<()> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let mut startup = vec![0u8; usize::try_from(i32::from_be_bytes(len)).unwrap_or(4) - 4];
    s.read_exact(&mut startup)?;
    match door {
        Door::Locked if !sign_in(&mut s, password)? => {
            return s.write_all(&refusal("28P01", "password authentication failed"));
        }
        Door::Locked => {}
        Door::Open => s.write_all(&auth(0, &[]))?,
        Door::Starting => {
            return s.write_all(&refusal("57P03", "the database system is starting up"));
        }
        Door::Shut => return Ok(()),
    }
    s.write_all(&message(b'Z', b"I"))?;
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

fn refusal(code: &str, words: &str) -> Vec<u8> {
    message(b'E', format!("SFATAL\0C{code}\0M{words}\0\0").as_bytes())
}

/// The exchange that proves the password on both sides. `false` when the client's was another.
fn sign_in(s: &mut TcpStream, password: &str) -> std::io::Result<bool> {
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
    let (without_proof, proof) = client_final.split_once(",p=").unwrap_or_default();
    let mut first_block = salt.to_vec();
    first_block.extend_from_slice(&1u32.to_be_bytes());
    let salted = scram::hmac(password.as_bytes(), &first_block);
    let auth_message = format!("{first_bare},{server_first},{without_proof}");
    let client_key = scram::hmac(&salted, b"Client Key");
    let client_signature = scram::hmac(&sha2::Sha256::digest(client_key), auth_message.as_bytes());
    let proved: Vec<u8> = std::iter::zip(client_key, client_signature)
        .map(|(key, signature)| key ^ signature)
        .collect();
    if proof != base64::encode(&proved) {
        return Ok(false);
    }
    let server_key = scram::hmac(&salted, b"Server Key");
    let signature = scram::hmac(&server_key, auth_message.as_bytes());
    s.write_all(&auth(
        12,
        format!("v={}", base64::encode(&signature)).as_bytes(),
    ))?;
    s.write_all(&auth(0, &[]))?;
    Ok(true)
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

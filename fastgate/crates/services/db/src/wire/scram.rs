//! SCRAM-SHA-256, the password exchange PostgreSQL asks for over TCP (RFC 5802, RFC 7677).
//!
//! HMAC and PBKDF2 are written here over `sha2`, because they are a few lines each and a test pins
//! them to the RFC's own exchange. Channel binding is not used: the broker talks to its own server.

use sha2::{Digest, Sha256};

const BLOCK: usize = 64;

/// HMAC-SHA-256 (RFC 2104).
pub fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    Keyed::new(key).mac(data)
}

/// HMAC-SHA-256 under one key: the key's padded blocks are hashed once, and each message starts
/// from copies of those two states.
struct Keyed {
    inner: Sha256,
    outer: Sha256,
}

impl Keyed {
    fn new(key: &[u8]) -> Self {
        #[cfg(test)]
        tests::KEYS.with(|k| k.set(k.get() + 1));
        let mut k = [0u8; BLOCK];
        if key.len() > BLOCK {
            k[..32].copy_from_slice(&Sha256::digest(key));
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let mut inner = Sha256::new();
        inner.update(k.map(|b| b ^ 0x36));
        let mut outer = Sha256::new();
        outer.update(k.map(|b| b ^ 0x5c));
        Self { inner, outer }
    }

    fn mac(&self, data: &[u8]) -> [u8; 32] {
        let mut inner = self.inner.clone();
        inner.update(data);
        let mut outer = self.outer.clone();
        outer.update(inner.finalize());
        outer.finalize().into()
    }
}

/// PBKDF2-HMAC-SHA-256 with one output block, which is what SCRAM's `Hi` is. Every round uses the
/// password as its key, so the key is prepared once.
fn hi(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let keyed = Keyed::new(password);
    let mut first = salt.to_vec();
    first.extend_from_slice(&1u32.to_be_bytes());
    let mut u = keyed.mac(&first);
    let mut out = u;
    for _ in 1..iterations {
        u = keyed.mac(&u);
        for (o, b) in out.iter_mut().zip(u) {
            *o ^= b;
        }
    }
    out
}

/// The most PBKDF2 rounds the client runs for a server. PostgreSQL's default is 4096; a server that
/// asks for far more would hold a sign-in outside any socket timeout.
pub const MAX_ITERATIONS: u32 = 100_000;

/// One exchange, from the client's first message to the check of the server's signature.
#[derive(PartialEq, Eq)]
pub struct Exchange {
    nonce: String,
    first_bare: String,
    server_signature: Option<[u8; 32]>,
}

impl Exchange {
    /// Start with a client nonce of printable characters other than `,`.
    pub fn new(nonce: String) -> Self {
        let first_bare = format!("n=,r={nonce}");
        Self {
            nonce,
            first_bare,
            server_signature: None,
        }
    }

    /// The client's first message.
    pub fn client_first(&self) -> String {
        format!("n,,{}", self.first_bare)
    }

    /// The client's final message, from the server's first. Errors name what was wrong with it.
    pub fn client_final(&mut self, password: &str, server_first: &str) -> Result<String, String> {
        let (nonce, salt, iterations) = server_first_parts(server_first)?;
        if !nonce.starts_with(&self.nonce) || nonce.len() == self.nonce.len() {
            return Err("the server's SCRAM nonce does not extend the client's".into());
        }
        if iterations == 0 || iterations > MAX_ITERATIONS {
            return Err(format!(
                "the server asked for {iterations} SCRAM iterations; the client runs 1 to {MAX_ITERATIONS}"
            ));
        }
        let salt = super::base64::decode(salt).ok_or("the server's SCRAM salt is not base64")?;
        let salted = hi(password.as_bytes(), &salt, iterations);
        let client_key = hmac(&salted, b"Client Key");
        let stored_key: [u8; 32] = Sha256::digest(client_key).into();
        let without_proof = format!("c=biws,r={nonce}");
        let auth = format!("{},{server_first},{without_proof}", self.first_bare);
        let signature = hmac(&stored_key, auth.as_bytes());
        let proof: Vec<u8> = client_key
            .iter()
            .zip(signature)
            .map(|(a, b)| a ^ b)
            .collect();
        let server_key = hmac(&salted, b"Server Key");
        self.server_signature = Some(hmac(&server_key, auth.as_bytes()));
        Ok(format!(
            "{without_proof},p={}",
            super::base64::encode(&proof)
        ))
    }

    /// Check the server's final message, so a server that does not know the password is refused.
    pub fn verify(&self, server_final: &str) -> Result<(), String> {
        let expected = self
            .server_signature
            .ok_or("SCRAM ended before the client's proof")?;
        match server_final.strip_prefix("v=") {
            Some(v) if super::base64::decode(v).as_deref() == Some(&expected[..]) => Ok(()),
            Some(_) => Err("the server's SCRAM signature does not match the password".into()),
            None => Err(format!(
                "the server ended SCRAM with an error: {server_final}"
            )),
        }
    }
}

/// The nonce, salt and iteration count of the server's first message.
fn server_first_parts(server_first: &str) -> Result<(&str, &str, u32), String> {
    let mut nonce = None;
    let mut salt = None;
    let mut iterations = None;
    for part in server_first.split(',') {
        match part.split_once('=') {
            Some(("r", v)) => nonce = Some(v),
            Some(("s", v)) => salt = Some(v),
            Some(("i", v)) => iterations = v.parse::<u32>().ok(),
            _ => {}
        }
    }
    match (nonce, salt, iterations) {
        (Some(n), Some(s), Some(i)) => Ok((n, s, i)),
        _ => Err(format!(
            "the server's first SCRAM message is malformed: {server_first}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// How many HMAC keys this thread prepared.
        pub(super) static KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn keys() -> usize {
        KEYS.with(std::cell::Cell::get)
    }

    #[test]
    fn hi_matches_pbkdf2_hmac_sha256() {
        let hex = |b: [u8; 32]| fastgate_base::hex::encode(b);
        let salt = b"salt-of-the-test";
        assert_eq!(
            hex(hi(b"pencil", salt, 1)),
            "306860f88fdcefc4f875e87f22a287efc5903db6f957a9fa0a0fd92e4876aadd"
        );
        assert_eq!(
            hex(hi(b"pencil", salt, 2)),
            "0cc587b54394e7e1c46bf487c80f3d8e2eee4d9ec67e2b240119462ebcd7f4ea"
        );
        assert_eq!(
            hex(hi(b"pencil", salt, 4096)),
            "9d5899ae64d2fb31b7b095312bd807968dd79339796464c10c4a4eaa355545b9"
        );
        assert_eq!(
            hex(hi(&[b'p'; 80], b"salt", 3)),
            "ec5fbf18fe0e1a7a1fb28d1010a5b37fa450a71c14c50859c9b13f640cf8a4dc",
            "a password longer than a block is hashed into the key first"
        );
        assert_eq!(
            hex(hmac(&[b'k'; 100], b"data")),
            "09380ee4b802da2363bc96e8e0d133ba275458ea8ddbc564f986fc12b31f8cb1"
        );
    }

    /// A sign-in prepares the password's key once for all its PBKDF2 rounds, then one key each for
    /// the client key, the stored key's signature, the server key and its signature.
    #[test]
    fn a_sign_in_prepares_the_password_key_once_for_every_round() {
        let mut x = Exchange::new("rOprNGfwEbeRWgbNEkqO".into());
        let server_first = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let before = keys();
        x.client_final("pencil", server_first)
            .expect("a final message");
        assert_eq!(keys() - before, 5);
    }

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mac = hmac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            fastgate_base::hex::encode(mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// RFC 7677, section 3: the example exchange for user "user" and password "pencil". PostgreSQL
    /// sends an empty user name, so the client's first message differs only in `n=`; the test
    /// sets the RFC's own bare message.
    #[test]
    fn exchange_matches_rfc_7677() {
        let mut x = Exchange::new("rOprNGfwEbeRWgbNEkqO".into());
        x.first_bare = "n=user,r=rOprNGfwEbeRWgbNEkqO".into();
        let server_first = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let fin = x
            .client_final("pencil", server_first)
            .expect("a final message");
        assert_eq!(
            fin,
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        x.verify("v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=")
            .expect("the RFC's server signature");
        assert!(x.verify("v=AAAA").is_err());
        assert!(x.verify("e=invalid-proof").is_err());
    }

    #[test]
    fn a_nonce_that_does_not_extend_ours_is_refused() {
        let mut x = Exchange::new("abc".into());
        assert!(x.client_final("p", "r=xyz123,s=AAAA,i=4096").is_err());
        assert!(x.client_final("p", "r=abc,s=AAAA,i=4096").is_err());
        assert!(x.client_final("p", "r=abcd,s=AAAA").is_err());
        assert!(x.client_final("p", "r=abcd,s=AAAA,i=100001").is_err());
    }
}

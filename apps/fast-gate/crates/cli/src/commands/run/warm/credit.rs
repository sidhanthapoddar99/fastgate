//! A live scope counts independent comparisons for one input key.

use fast_gate_cache::ordinary::SampleRate;
use std::io::{self, Read, Write};

pub(super) const REQUIRED: u8 = 3;
pub(super) const PROOF_LIMIT: usize = 8 << 20;
pub(super) const KEY_BYTES: usize = 64;

#[derive(Default)]
pub(super) struct Credit {
    key: Option<String>,
    count: u8,
    proof: Option<Proof>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct Proof {
    pub(super) identity: String,
    pub(super) bytes: Vec<u8>,
}

impl Credit {
    pub(super) fn select(&mut self, key: &str) {
        if self.key.as_deref() != Some(key) {
            *self = Self::default();
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn count(&self, key: &str) -> u8 {
        if self.key.as_deref() == Some(key) {
            self.count
        } else {
            0
        }
    }

    pub(super) fn qualified(&self, key: &str) -> Option<&Proof> {
        self.proof.as_ref().filter(|_| self.count(key) >= REQUIRED)
    }

    pub(super) fn agree(&mut self, key: String, proof: Proof) -> u8 {
        let matching = self
            .proof
            .as_ref()
            .is_some_and(|old| old.identity == proof.identity);
        let before = if matching { self.count(&key) } else { 0 };
        self.key = Some(key);
        self.count = before.saturating_add(1).min(REQUIRED);
        self.proof = Some(proof);
        self.count
    }
}

#[derive(Clone, Copy)]
pub(super) enum Action<'a> {
    Shadow,
    Compare(&'a str),
    Use(&'a str),
}

pub(super) fn sample() -> bool {
    match std::env::var(crate::commands::run::ordinary_cache::RATE) {
        Ok(value) => sample_at(value.parse().ok()),
        Err(std::env::VarError::NotPresent) => sample_at(Some(100)),
        Err(std::env::VarError::NotUnicode(_)) => true,
    }
}

fn sample_at(rate: Option<u16>) -> bool {
    rate.and_then(|rate| SampleRate::from_basis_points(rate.max(100)))
        .and_then(|rate| rate.sample().ok())
        .unwrap_or(true)
}

pub(super) fn write_blob(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > PROOF_LIMIT {
        return Err(io::Error::other("warm evidence exceeded its size limit"));
    }
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)
}

pub(super) fn read_blob(input: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > max {
        return Err(io::Error::other("warm evidence exceeded its size limit"));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn byte(input: &mut impl Read) -> io::Result<u8> {
    let mut value = [0];
    input.read_exact(&mut value)?;
    Ok(value[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_full_sample_or_unusable_sampling_runs_cold() {
        assert!(sample_at(Some(10_000)));
        assert!(sample_at(Some(10_001)));
        assert!(sample_at(None));
    }

    #[test]
    fn only_three_agreements_for_the_same_key_and_proof_qualify_this_scope() {
        let mut scope = Credit::default();
        let agree = |scope: &mut Credit, key: &str, identity: &str| {
            scope.agree(
                key.into(),
                Proof {
                    identity: identity.into(),
                    bytes: vec![],
                },
            )
        };
        assert_eq!(agree(&mut scope, "before", "tool"), 1);
        assert_eq!(agree(&mut scope, "before", "tool"), 2);
        assert!(scope.qualified("before").is_none());
        assert_eq!(agree(&mut scope, "after", "tool"), 1);
        assert_eq!(agree(&mut scope, "after", "upgrade"), 1);
        assert_eq!(agree(&mut scope, "after", "upgrade"), 2);
        assert_eq!(agree(&mut scope, "after", "upgrade"), 3);
        assert!(scope.qualified("after").is_some());
        assert!(scope.qualified("before").is_none());
        assert!(Credit::default().qualified("after").is_none());
    }
}

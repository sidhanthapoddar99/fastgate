//! Kernel-supplied startup facts that are stable for a native x86-64 ELF exec.

use rustix::process::Pid;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, io};

const STABLE: &[u64] = &[6, 8, 16, 17, 23, 26, 27, 28, 51];
const ELF_OR_CREDENTIAL: &[u64] = &[3, 4, 5, 7, 9, 11, 12, 13, 14, 15, 31];
const PER_EXEC: &[u64] = &[25, 33];

pub(in crate::sandbox::launch) fn bound(owner: Pid) -> io::Result<[u8; 32]> {
    if !cfg!(target_arch = "x86_64") {
        return Err(invalid());
    }
    let bytes = fs::read(format!("/proc/{}/auxv", owner.as_raw_nonzero()))?;
    fingerprint(&bytes)
}

pub(in crate::sandbox::launch) fn fingerprint(bytes: &[u8]) -> io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let mut seen = BTreeSet::new();
    let (pairs, remainder) = bytes.as_chunks::<16>();
    let mut pairs = pairs.iter();
    while let Some(pair) = pairs.next() {
        let (tag, value) = pair.split_at(8);
        let tag = u64::from_ne_bytes(tag.try_into().expect("auxv tag width"));
        let value = u64::from_ne_bytes(value.try_into().expect("auxv value width"));
        if tag == 0 {
            if value == 0
                && pairs.next().is_none()
                && remainder.is_empty()
                && [6, 15, 16, 17, 23, 25, 26, 31, 33, 51]
                    .into_iter()
                    .all(|tag| seen.contains(&tag))
            {
                return Ok(digest.finalize().into());
            }
            return Err(invalid());
        }
        if !seen.insert(tag) || tag == 23 && value != 0 {
            return Err(invalid());
        }
        if STABLE.contains(&tag) {
            digest.update(tag.to_ne_bytes());
            digest.update(value.to_ne_bytes());
        } else if ELF_OR_CREDENTIAL.contains(&tag) || PER_EXEC.contains(&tag) {
            digest.update(tag.to_ne_bytes());
        } else {
            return Err(invalid());
        }
    }
    Err(invalid())
}

fn invalid() -> io::Error {
    io::Error::other("the native auxiliary vector cannot be bound")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<(u64, u64)> {
        [6, 8, 15, 16, 17, 23, 25, 26, 27, 28, 31, 33, 51, 0]
            .map(|tag| (tag, u64::from(tag != 23 && tag != 0)))
            .to_vec()
    }

    fn digest(pairs: &[(u64, u64)]) -> io::Result<[u8; 32]> {
        let bytes = pairs
            .iter()
            .flat_map(|&(tag, value)| tag.to_ne_bytes().into_iter().chain(value.to_ne_bytes()))
            .collect::<Vec<_>>();
        fingerprint(&bytes)
    }

    macro_rules! varies {
        ($test:ident, $tag:literal, $binding:ident) => {
            #[test]
            fn $test() {
                let mut vector = sample();
                let before = digest(&vector).unwrap();
                vector.iter_mut().find(|pair| pair.0 == $tag).unwrap().1 = 2;
                $binding!(before, digest(&vector).unwrap());
            }
        };
    }

    varies!(page_size_is_a_key_fact, 6, assert_ne);
    varies!(elf_flags_are_key_facts, 8, assert_ne);
    varies!(clock_tick_rate_is_a_key_fact, 17, assert_ne);
    varies!(rseq_feature_size_is_a_key_fact, 27, assert_ne);
    varies!(rseq_alignment_is_a_key_fact, 28, assert_ne);
    varies!(hardware_capabilities_are_key_facts, 16, assert_ne);
    varies!(extended_hardware_capabilities_are_key_facts, 26, assert_ne);
    varies!(minimum_signal_stack_size_is_a_key_fact, 51, assert_ne);
    varies!(
        random_bytes_address_is_outside_the_determinism_contract,
        25,
        assert_eq
    );
    varies!(
        the_vdso_is_bound_by_presence_under_address_randomization,
        33,
        assert_eq
    );
    varies!(the_platform_string_address_is_not_a_key_fact, 15, assert_eq);

    #[test]
    fn the_auxiliary_vector_requires_one_final_null_entry() {
        let mut values = sample();
        values.pop();
        assert!(digest(&values).is_err());
        values.extend([(0, 0), (0, 0)]);
        assert!(digest(&values).is_err());
    }

    #[test]
    fn secure_exec_and_unknown_entries_refuse_the_profile() {
        let mut first = sample();
        first.iter_mut().find(|pair| pair.0 == 23).unwrap().1 = 1;
        assert!(digest(&first).is_err());
        let mut extra = sample();
        extra.insert(0, (76, 1));
        assert!(digest(&extra).is_err());
    }
}

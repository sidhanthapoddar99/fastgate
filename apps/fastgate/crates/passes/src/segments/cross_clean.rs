//! An authenticated clean hedge, published in the same segment as its verified pass.

use super::records;
use crate::disk::layout::is_attempt_id;
use crate::{Signer, Store};
use fastgate_tree::Digest;

/// The most completed cross-checkout hedges the sampler needs to distinguish.
pub(crate) const LIMIT: usize = 100;
pub(crate) const CROSS_CLEAN: u32 = 5;

pub(crate) struct Event {
    pub weak: Digest,
    pub pass: Digest,
    pub attempt: String,
}

impl Event {
    pub fn index(weak: &Digest, generation: u64) -> Digest {
        Digest::of(
            &[
                b"fastgate cross-checkout clean hedge v1\0",
                &generation.to_le_bytes()[..],
                weak.as_bytes(),
            ]
            .concat(),
        )
    }

    pub fn encode(&self, signer: &dyn Signer, generation: u64) -> super::batch::Entry {
        let key = Self::index(&self.weak, generation);
        let payload = [
            &self.weak.as_bytes()[..],
            self.pass.as_bytes(),
            self.attempt.as_bytes(),
        ]
        .concat();
        super::batch::Entry {
            kind: CROSS_CLEAN,
            key,
            bytes: records::signed(signer, CROSS_CLEAN, &key, &payload),
        }
    }

    pub fn read(
        signer: &dyn Signer,
        generation: u64,
        index: &Digest,
        bytes: &[u8],
    ) -> Option<Self> {
        let payload = records::verified(signer, CROSS_CLEAN, index, bytes)?;
        let (weak, rest) = payload.split_first_chunk::<32>()?;
        let (pass, attempt) = rest.split_first_chunk::<32>()?;
        let weak = Digest(*weak);
        let attempt = std::str::from_utf8(attempt).ok()?;
        if Self::index(&weak, generation) != *index || !is_attempt_id(attempt) {
            return None;
        }
        Some(Self {
            weak,
            pass: Digest(*pass),
            attempt: attempt.to_owned(),
        })
    }
}

impl Store {
    /// Counts completed authenticated cross-checkout hedges for one recipe, up to 100.
    ///
    /// A reader whose evidence is unavailable should use the more frequent sample rate.
    pub fn cross_clean_count(&self, weak: &Digest) -> fastgate_diag::Result<usize> {
        self.segments()?.cross_clean_count(weak)
    }
}

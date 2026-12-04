//! An authenticated clean hedge, published in the same segment as its verified pass.

use super::records;
use crate::disk::layout::is_attempt_id;
use crate::{Signer, Store};
use fastgate_tree::Digest;

/// The most completed hedges the sampler needs to distinguish.
pub(crate) const LIMIT: usize = 100;
pub(crate) const CROSS_CLEAN: u32 = 5;
pub(crate) const LANDING_CLEAN: u32 = 6;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    CrossCheckout,
    Landing,
}

impl Kind {
    pub const ALL: [Self; 2] = [Self::CrossCheckout, Self::Landing];

    pub fn code(self) -> u32 {
        match self {
            Self::CrossCheckout => CROSS_CLEAN,
            Self::Landing => LANDING_CLEAN,
        }
    }

    fn domain(self) -> &'static [u8] {
        match self {
            Self::CrossCheckout => b"fastgate cross-checkout clean hedge v1\0",
            Self::Landing => b"fastgate landing clean hedge v1\0",
        }
    }
}

pub(crate) struct Event {
    pub kind: Kind,
    pub weak: Digest,
    pub pass: Digest,
    pub attempt: String,
}

impl Event {
    pub fn index(kind: Kind, weak: &Digest, generation: u64) -> Digest {
        Digest::of(
            &[
                kind.domain(),
                &generation.to_le_bytes()[..],
                weak.as_bytes(),
            ]
            .concat(),
        )
    }

    pub fn encode(&self, signer: &dyn Signer, generation: u64) -> super::batch::Entry {
        let key = Self::index(self.kind, &self.weak, generation);
        let kind = self.kind.code();
        let payload = [
            &self.weak.as_bytes()[..],
            self.pass.as_bytes(),
            self.attempt.as_bytes(),
        ]
        .concat();
        super::batch::Entry {
            kind,
            key,
            bytes: records::signed(signer, kind, &key, &payload),
        }
    }

    pub fn read(
        signer: &dyn Signer,
        kind: Kind,
        generation: u64,
        index: &Digest,
        bytes: &[u8],
    ) -> Option<Self> {
        let payload = records::verified(signer, kind.code(), index, bytes)?;
        let (weak, rest) = payload.split_first_chunk::<32>()?;
        let (pass, attempt) = rest.split_first_chunk::<32>()?;
        let weak = Digest(*weak);
        let attempt = std::str::from_utf8(attempt).ok()?;
        if Self::index(kind, &weak, generation) != *index || !is_attempt_id(attempt) {
            return None;
        }
        Some(Self {
            kind,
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

    /// Counts completed authenticated landing hedges for one recipe, up to 100.
    pub fn landing_clean_count(&self, weak: &Digest) -> fastgate_diag::Result<usize> {
        self.segments()?.landing_clean_count(weak)
    }
}

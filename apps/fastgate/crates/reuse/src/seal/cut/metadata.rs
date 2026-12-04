//! Executable cohort digests in the same order as the authenticated case rows.

use super::{CutTarget, CutTargetDraft, LabelOwners};
use fastgate_diag::Result;
use fastgate_segment::{Error, Seal};
use fastgate_tree::Digest;
use std::collections::BTreeMap;
use std::ops::Range;

const V1: &[u8] = b"fastgate folded answers\0\x01";
const V2: &[u8] = b"fastgate folded answers\0\x02";
const MAX_TARGETS: u32 = 512;
const MAX_BYTES: usize = 32 * 1024 * 1024;

pub(crate) fn supported(seal: &Seal) -> bool {
    if seal.targets() == 0 {
        seal.meta() == V1
    } else {
        seal.meta().starts_with(V2)
    }
}

pub(in super::super) struct Metadata(BTreeMap<Digest, Row>);

pub(in super::super) struct Row {
    pub index: u32,
    cohorts: Range<usize>,
}

impl Metadata {
    pub fn read(file: &Seal) -> std::result::Result<Self, Error> {
        if !supported(file) || file.targets() > MAX_TARGETS || file.meta().len() > MAX_BYTES {
            return Err(Error::Malformed("invalid test column metadata"));
        }
        let mut rows = BTreeMap::new();
        let mut start = if file.targets() == 0 {
            V1.len()
        } else {
            V2.len()
        };
        for index in 0..file.targets() {
            let target = file
                .target(index)
                .ok_or(Error::Malformed("missing test column"))?;
            let len = target.cases() as usize * 32;
            let end = start
                .checked_add(len)
                .filter(|end| *end <= file.meta().len())
                .ok_or(Error::Malformed("missing test cohort digests"))?;
            if rows
                .insert(
                    Digest(*target.key()),
                    Row {
                        index,
                        cohorts: start..end,
                    },
                )
                .is_some()
            {
                return Err(Error::Malformed("duplicate test target"));
            }
            start = end;
        }
        if start != file.meta().len() {
            return Err(Error::Malformed("unexpected test cohort digests"));
        }
        Ok(Self(rows))
    }

    pub fn get(&self, weak: &Digest) -> Option<&Row> {
        self.0.get(weak)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Digest, &Row)> {
        self.0.iter()
    }

    pub fn write(
        targets: &BTreeMap<Digest, CutTargetDraft>,
    ) -> std::result::Result<Vec<u8>, Error> {
        if targets.is_empty() {
            return Ok(V1.to_vec());
        }
        if targets.len() > MAX_TARGETS as usize {
            return Err(Error::Limit("too many test columns in a seal"));
        }
        let mut bytes = V2.to_vec();
        for target in targets.values() {
            let mut sorted = target.cases.iter().collect::<Vec<_>>();
            sorted.sort_unstable_by_key(|case| case.id);
            for case in sorted {
                if bytes.len() + 32 > MAX_BYTES {
                    return Err(Error::Limit("too many test cohort digests in a seal"));
                }
                bytes.extend_from_slice(case.cohort.as_bytes());
            }
        }
        Ok(bytes)
    }
}

impl Row {
    pub fn open<'a>(&self, file: &'a Seal, owners: &'a LabelOwners) -> Result<CutTarget<'a>> {
        CutTarget::open(file, self.index, &file.meta()[self.cohorts.clone()], owners)
    }
}

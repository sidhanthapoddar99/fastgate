//! Executable cohort digests in the same order as the authenticated case rows.

use super::{CutTarget, CutTargetDraft, LabelOwners, persist::MAX_CUT_LABELS, rebuild};
use fastgate_diag::Result;
use fastgate_segment::{Error, Seal};
use fastgate_tree::Digest;
use std::collections::BTreeMap;
use std::ops::Range;

const V1: &[u8] = b"fastgate folded answers\0\x01";
const V2: &[u8] = b"fastgate folded answers\0\x02";
const V3: &[u8] = b"fastgate folded answers\0\x03";
const REBUILD_V1: &[u8] = b"producer rebuild postings\0\x01";
const MAX_TARGETS: u32 = 512;
const MAX_BYTES: usize = 32 * 1024 * 1024;

pub(crate) fn supported(seal: &Seal) -> bool {
    if seal.targets() == 0 {
        matches!(seal.meta(), V1 | V2 | V3)
    } else {
        seal.meta().starts_with(V2) || seal.meta().starts_with(V3)
    }
}

/// In version two, only the ordinary seals used the memo label encoding.
pub(crate) fn stores_memos(seal: &Seal) -> bool {
    if seal.targets() == 0 {
        matches!(seal.meta(), V2 | V3)
    } else {
        seal.meta().starts_with(V3)
    }
}

pub(in super::super) struct Metadata(BTreeMap<Digest, Row>);

pub(in super::super) struct Row {
    pub index: u32,
    cohorts: Range<usize>,
    rebuild: Range<usize>,
}

impl Metadata {
    pub fn read(file: &Seal) -> std::result::Result<Self, Error> {
        if !supported(file) || file.targets() > MAX_TARGETS || file.meta().len() > MAX_BYTES {
            return Err(Error::Malformed("invalid test column metadata"));
        }
        let mut rows = BTreeMap::new();
        let mut start = V3.len();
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
                        rebuild: 0..0,
                    },
                )
                .is_some()
            {
                return Err(Error::Malformed("duplicate test target"));
            }
            start = end;
        }
        read_rebuild(file, start, &mut rows)?;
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
            return Ok(V3.to_vec());
        }
        if targets.len() > MAX_TARGETS as usize {
            return Err(Error::Limit("too many test columns in a seal"));
        }
        let mut bytes = V3.to_vec();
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
        if targets.values().any(|target| !target.rebuild.is_empty()) {
            write_rebuild(targets, &mut bytes)?;
        }
        Ok(bytes)
    }
}

impl Row {
    pub fn open<'a>(&self, file: &'a Seal, owners: &'a LabelOwners) -> Result<CutTarget<'a>> {
        CutTarget::open(
            file,
            self.index,
            &file.meta()[self.cohorts.clone()],
            &file.meta()[self.rebuild.clone()],
            owners,
        )
    }
}

/// The suffix starts after each cohort span identified by the authenticated case counts.
fn read_rebuild(
    file: &Seal,
    mut start: usize,
    rows: &mut BTreeMap<Digest, Row>,
) -> std::result::Result<(), Error> {
    let meta = file.meta();
    if start == meta.len() {
        return Ok(());
    }
    if !meta.starts_with(V3) || !meta[start..].starts_with(REBUILD_V1) {
        return Err(Error::Malformed("unknown test column metadata extension"));
    }
    start += REBUILD_V1.len();
    for index in 0..file.targets() {
        let key = file
            .target(index)
            .ok_or(Error::Malformed("missing test column"))?;
        let range = rebuild_range(meta, start)?;
        start = range.end;
        rows.get_mut(&Digest(*key.key()))
            .ok_or(Error::Malformed("missing test column metadata"))?
            .rebuild = range;
    }
    if start != meta.len() {
        return Err(Error::Malformed("unexpected bytes after rebuild postings"));
    }
    Ok(())
}

fn rebuild_range(meta: &[u8], start: usize) -> std::result::Result<Range<usize>, Error> {
    let count = meta
        .get(start..)
        .and_then(<[u8]>::first_chunk::<4>)
        .map(|bytes| u32::from_le_bytes(*bytes) as usize)
        .filter(|&count| count <= MAX_CUT_LABELS)
        .ok_or(Error::Malformed("invalid rebuild posting count"))?;
    let start = start + 4;
    let end = start + count * 4;
    if end > meta.len() {
        return Err(Error::Malformed("missing rebuild label ordinals"));
    }
    Ok(start..end)
}

fn write_rebuild(
    targets: &BTreeMap<Digest, CutTargetDraft>,
    output: &mut Vec<u8>,
) -> std::result::Result<(), Error> {
    output.extend_from_slice(REBUILD_V1);
    for target in targets.values() {
        if target.rebuild.len() > MAX_CUT_LABELS
            || output.len() + 4 + target.rebuild.len() * 4 > MAX_BYTES
        {
            return Err(Error::Limit("too many producer rebuild postings"));
        }
        let ordinals = rebuild::ordinals(target)?;
        output.extend_from_slice(&(ordinals.len() as u32).to_le_bytes());
        for ordinal in ordinals {
            output.extend_from_slice(&ordinal.to_le_bytes());
        }
    }
    Ok(())
}

//! One 4 KiB index page: up to 100 entries of a key and a place, a count, a spill flag and a check.

use super::{Key, PAGE, PAGE_ENTRIES, Place, SegmentId};
use crate::check::Check;
use crate::le;

const ENTRY: usize = 40;
const COUNT_AT: usize = PAGE_ENTRIES * ENTRY;
const FLAGS_AT: usize = COUNT_AT + 2;
const CHECK_AT: usize = PAGE - 32;
const SPILL: u8 = 1;

/// One index entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entry {
    pub key: Key,
    pub place: Place,
}

/// The home page of `key`: its leading 64 bits scaled to `home_pages`. Keys are digests, so the
/// pages fill evenly.
pub(crate) fn home(key: &Key, home_pages: u64) -> u64 {
    let mut lead = [0u8; 8];
    lead.copy_from_slice(&key[..8]);
    ((u128::from(u64::from_be_bytes(lead)) * u128::from(home_pages)) >> 64) as u64
}

pub(crate) fn encode(id: &SegmentId, number: u64, entries: &[Entry], spill: bool) -> Vec<u8> {
    debug_assert!(entries.len() <= PAGE_ENTRIES);
    let mut out = vec![0u8; PAGE];
    for (slot, entry) in out.as_chunks_mut::<ENTRY>().0.iter_mut().zip(entries) {
        slot[..32].copy_from_slice(&entry.key);
        slot[32..].copy_from_slice(&entry.place.to_bits().to_le_bytes());
    }
    out[COUNT_AT..FLAGS_AT].copy_from_slice(&(entries.len() as u16).to_le_bytes());
    out[FLAGS_AT] = if spill { SPILL } else { 0 };
    let check = check(id, number, &out[..CHECK_AT]);
    out[CHECK_AT..].copy_from_slice(&check);
    out
}

/// A page that passed its check.
pub(crate) struct Page<'a> {
    bytes: &'a [u8],
    count: usize,
    spill: bool,
}

pub(crate) fn parse<'a>(
    id: &SegmentId,
    number: u64,
    bytes: &'a [u8],
) -> Result<Page<'a>, &'static str> {
    if bytes.len() != PAGE {
        return Err("an index page of the wrong length");
    }
    if le::array::<32>(bytes, CHECK_AT) != Some(&check(id, number, &bytes[..CHECK_AT])) {
        return Err("an index page fails its check");
    }
    let count = usize::from(le::u16_at(bytes, COUNT_AT).ok_or("a short index page")?);
    let flags = bytes[FLAGS_AT];
    if count > PAGE_ENTRIES || flags & !SPILL != 0 {
        return Err("an index page with an impossible count or flag");
    }
    Ok(Page {
        bytes,
        count,
        spill: flags & SPILL != 0,
    })
}

impl Page<'_> {
    pub(crate) fn spill(&self) -> bool {
        self.spill
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = Entry> + '_ {
        self.bytes[..self.count * ENTRY]
            .as_chunks::<ENTRY>()
            .0
            .iter()
            .map(|slot| {
                let mut key = [0u8; 32];
                key.copy_from_slice(&slot[..32]);
                let mut place = [0u8; 8];
                place.copy_from_slice(&slot[32..]);
                Entry {
                    key,
                    place: Place::from_bits(u64::from_le_bytes(place)),
                }
            })
    }
}

fn check(id: &SegmentId, number: u64, body: &[u8]) -> [u8; 32] {
    let mut check = Check::new(b"fastgate segment page");
    check.field(&id.0);
    check.field(&number.to_le_bytes());
    check.field(body);
    check.finish()
}

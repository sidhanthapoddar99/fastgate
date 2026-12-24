//! What stands in one block: things in runs, or entries in the order of their prints.

use super::{RUN, u32_at};
use crate::format::bytes::{Bytes, put, put_sized};
use crate::format::table::{Keyed, Thing};
use std::borrow::Cow;

/// The bucket of a print among `count`, which is a power of two.
pub(super) fn bucket(key: u128, count: u32) -> u32 {
    match count.trailing_zeros() {
        0 => 0,
        bits => (key >> (128 - bits)) as u32,
    }
}

/// The next thing in a run, `before` being the one that was read last.
pub(super) fn next_thing<'a>(
    run: &mut Bytes<'a>,
    thing: Thing,
    before: Cow<'a, [u8]>,
) -> Option<Cow<'a, [u8]>> {
    if !thing.shares_front() {
        return Some(Cow::Borrowed(run.sized()?));
    }
    let front = usize::try_from(run.number()?).ok()?;
    let rest = run.sized()?;
    if front == 0 {
        return Some(Cow::Borrowed(rest));
    }
    let mut value = before.into_owned();
    if front > value.len() {
        return None;
    }
    value.truncate(front);
    value.extend_from_slice(rest);
    Some(Cow::Owned(value))
}

/// Prints in order, then where each value ends if they are not all as long, then the values.
pub(super) struct Bucket<'a> {
    pub(super) count: usize,
    keys: &'a [u8],
    ends: &'a [u8],
    values: &'a [u8],
    width: Option<usize>,
}

impl<'a> Bucket<'a> {
    pub(super) fn open(block: &'a [u8], width: Option<usize>) -> Option<Self> {
        let count = u32_at(block, 0)? as usize;
        let (keys, rest) = block[4..].split_at_checked(count.checked_mul(16)?)?;
        let ends = if width.is_none() { count * 4 } else { 0 };
        let (ends, values) = rest.split_at_checked(ends)?;
        Some(Self {
            count,
            keys,
            ends,
            values,
            width,
        })
    }

    pub(super) fn key(&self, at: usize) -> u128 {
        let key = self.keys[at * 16..].first_chunk().copied();
        u128::from_be_bytes(key.unwrap_or_default())
    }

    pub(super) fn search(&self, key: u128) -> Result<usize, usize> {
        let (mut low, mut high) = (0, self.count);
        while low < high {
            let middle = (low + high) / 2;
            match self.key(middle).cmp(&key) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Ok(middle),
            }
        }
        Err(low)
    }

    pub(super) fn value(&self, at: usize) -> Option<&'a [u8]> {
        if let Some(width) = self.width {
            return self.values.get(at * width..(at + 1) * width);
        }
        let end = |at: usize| u32_at(self.ends, at * 4).map(|end| end as usize);
        let start = if at == 0 { 0 } else { end(at - 1)? };
        self.values.get(start..end(at)?)
    }
}

#[derive(Default)]
pub(super) struct BucketOut {
    pub(super) keys: Vec<u128>,
    ends: Vec<u32>,
    values: Vec<u8>,
}

impl BucketOut {
    pub(super) fn push(&mut self, key: u128, value: &[u8]) {
        self.values.extend_from_slice(value);
        self.keys.push(key);
        self.ends.push(self.values.len() as u32);
    }

    pub(super) fn drop_empty(&mut self, wanted: bool) {
        if !wanted {
            return;
        }
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        let full: Vec<bool> = starts.zip(&self.ends).map(|(s, e)| s < *e).collect();
        let mut keep = full.iter();
        self.keys.retain(|_| keep.next() == Some(&true));
        let mut keep = full.iter();
        self.ends.retain(|_| keep.next() == Some(&true));
    }

    pub(super) fn into_bytes(self, table: Keyed) -> Vec<u8> {
        let mut out = (self.keys.len() as u32).to_le_bytes().to_vec();
        out.extend(self.keys.iter().flat_map(|key| key.to_be_bytes()));
        if table.width().is_none() {
            out.extend(self.ends.iter().flat_map(|end| end.to_le_bytes()));
        }
        out.extend(self.values);
        out
    }
}

/// The things of one block, in runs of which each starts with a whole one.
pub(super) struct Run {
    thing: Thing,
    pub(super) count: u32,
    starts: Vec<u32>,
    body: Vec<u8>,
    last: Vec<u8>,
}

impl Run {
    pub(super) fn new(thing: Thing) -> Self {
        Self {
            thing,
            count: 0,
            starts: Vec::new(),
            body: Vec::new(),
            last: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, value: &[u8]) {
        if (self.count as usize).is_multiple_of(RUN) {
            self.starts.push(self.body.len() as u32);
            self.last.clear();
        }
        self.count += 1;
        if !self.thing.shares_front() {
            return put_sized(&mut self.body, value);
        }
        let pairs = self.last.iter().zip(value);
        let front = pairs.take_while(|(a, b)| a == b).count();
        put(&mut self.body, front as u64);
        put_sized(&mut self.body, &value[front..]);
        self.last.clear();
        self.last.extend_from_slice(value);
    }

    pub(super) fn take(&mut self) -> Vec<u8> {
        let head = self.starts.len() as u32 * 4;
        let starts = self.starts.iter();
        let mut out: Vec<u8> = starts.flat_map(|s| (s + head).to_le_bytes()).collect();
        out.append(&mut self.body);
        self.starts.clear();
        self.count = 0;
        out
    }
}

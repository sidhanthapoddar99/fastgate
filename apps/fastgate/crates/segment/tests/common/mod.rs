//! What the segment tests share: keys, records to push, a writer into memory, and a reader that
//! counts its reads.

pub mod rng;
pub mod sealed;

use std::collections::HashMap;
use std::io::{self, Cursor};
use std::sync::atomic::{AtomicUsize, Ordering};

use fastgate_segment::{Key, Place, ReadAt, Record, SegmentId, SegmentWriter, Written};
use sha2::{Digest, Sha256};

use rng::Rng;

pub const ID: SegmentId = SegmentId([3; 16]);

/// The key numbered `n`: a digest, like every key the store writes.
pub fn key(n: u64) -> Key {
    Sha256::digest(n.to_le_bytes()).into()
}

/// A key no test record uses.
pub fn absent(n: u64) -> Key {
    key(n | 1 << 48)
}

/// One record a test pushes.
#[derive(Clone, Debug)]
pub struct Pushed {
    pub kind: u32,
    pub key: Key,
    pub bytes: Vec<u8>,
}

/// `n` records: every fourth shares the key of the one before it, one key gathers up to 40
/// entries when `n` allows, and the sizes run from empty to a few records larger than a block.
pub fn records(n: usize, rng: &mut Rng) -> Vec<Pushed> {
    (0..n)
        .map(|i| {
            let id = match i {
                i if i % 97 == 5 && i < 97 * 40 => 5,
                i if i % 4 == 3 => i - 1,
                i => i,
            };
            let len = match i {
                i if i % 50 == 0 => 0,
                i if i % 350 == 7 && i < 3500 => 70_000 + i % 1000,
                i => (i * 37) % 300,
            };
            Pushed {
                kind: (i % 5) as u32,
                key: key(id as u64),
                bytes: rng.bytes(len),
            }
        })
        .collect()
}

/// `n` records under `n` different keys, so no index page is crowded by one key.
pub fn uniform(n: usize, rng: &mut Rng) -> Vec<Pushed> {
    (0..n)
        .map(|i| Pushed {
            kind: 0,
            key: key(i as u64),
            bytes: rng.bytes((i * 37) % 300),
        })
        .collect()
}

/// Writes `records` into a segment held in memory.
pub fn write(records: &[Pushed]) -> (Vec<u8>, Written) {
    let mut sink = Cursor::new(Vec::new());
    let mut writer = SegmentWriter::new(&mut sink, ID, 9).expect("a writer");
    for record in records {
        writer
            .push(record.kind, &record.key, &record.bytes)
            .expect("a record");
    }
    let written = writer.finish().expect("a finished segment");
    (sink.into_inner(), written)
}

/// Each key with the indices of its records, in the order the keys were first pushed.
pub fn by_key(records: &[Pushed]) -> Vec<(Key, Vec<usize>)> {
    let mut order: Vec<(Key, Vec<usize>)> = Vec::new();
    let mut seen: HashMap<Key, usize> = HashMap::new();
    for (i, record) in records.iter().enumerate() {
        let slot = *seen.entry(record.key).or_insert_with(|| {
            order.push((record.key, Vec::new()));
            order.len() - 1
        });
        order[slot].1.push(i);
    }
    order
}

/// Whether a record read back is the one pushed at `index`, at the place the writer reported.
pub fn same(read: &Record, pushed: &[Pushed], places: &[Place], index: usize) -> bool {
    let want = &pushed[index];
    read.kind == want.kind
        && read.key == want.key
        && read.bytes == want.bytes
        && read.place == places[index]
}

/// A source that counts the reads made through it.
pub struct Counting<R> {
    pub inner: R,
    reads: AtomicUsize,
}

impl<R> Counting<R> {
    pub fn new(inner: R) -> Self {
        Counting {
            inner,
            reads: AtomicUsize::new(0),
        }
    }

    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }
}

impl<R: ReadAt> ReadAt for Counting<R> {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.inner.read_exact_at(buf, offset)
    }

    fn size(&self) -> io::Result<u64> {
        self.inner.size()
    }
}

/// A scratch folder inside the build's own temporary folder, removed when dropped.
pub fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a scratch folder")
}

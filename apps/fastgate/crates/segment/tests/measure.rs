//! Timings of look-ups and a seal read, printed by the ignored release-profile tests.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::time::{Duration, Instant};

use fastgate_segment::{Key, Lookup, Place, ReadAt, Seal, Segment, SegmentId, SegmentWriter};

use crate::common::rng::Rng;
use crate::common::sealed::{Fixture, mac};
use crate::common::{Counting, absent, key, scratch};

const SEGMENTS: u64 = 16;
const PER_SEGMENT: u64 = 10_000;

/// Writes one segment of pass-sized records, about 300 bytes each, and returns their places.
fn write_segment(path: &Path, number: u64, rng: &mut Rng) -> Vec<Place> {
    let mut sink = BufWriter::new(File::create_new(path).expect("a new segment file"));
    let mut writer =
        SegmentWriter::new(&mut sink, SegmentId([number as u8; 16]), 1).expect("a writer");
    for i in 0..PER_SEGMENT {
        let bytes = rng.bytes(250 + rng_len(i));
        writer
            .push(1, &key(number * PER_SEGMENT + i), &bytes)
            .expect("a record");
    }
    writer.finish().expect("a finished segment").places
}

fn rng_len(i: u64) -> usize {
    (i * 13 % 100) as usize
}

fn percentiles(mut times: Vec<Duration>) -> String {
    times.sort_unstable();
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize].as_secs_f64() * 1e6;
    format!("p50 {:.2} µs, p95 {:.2} µs", at(0.5), at(0.95))
}

fn timed(mut op: impl FnMut()) -> Duration {
    let start = Instant::now();
    op();
    start.elapsed()
}

type Probe = (usize, Key, Place);

/// The same 16 files opened as positioned readers and copied into memory. Copying the files
/// also warms the file cache before measuring reads from the positioned readers.
struct Set {
    files: Vec<Segment<File>>,
    memory: Vec<Segment<Vec<u8>>>,
    hits: Vec<Probe>,
    misses: Vec<Key>,
}

impl Set {
    fn new(folder: &Path, rng: &mut Rng) -> Self {
        let mut files = Vec::new();
        let mut memory = Vec::new();
        let mut hits = Vec::new();
        for number in 0..SEGMENTS {
            let path = folder.join(format!("{number}.seg"));
            let places = write_segment(&path, number, rng);
            files.push(Segment::open(File::open(&path).expect("a file")).expect("opens"));
            memory.push(Segment::open(fs::read(&path).expect("whole file bytes")).expect("opens"));
            hits.extend((0..1_500).map(|_| {
                let i = rng.below(PER_SEGMENT);
                (
                    number as usize,
                    key(number * PER_SEGMENT + i),
                    places[i as usize],
                )
            }));
        }
        for i in (1..hits.len()).rev() {
            hits.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let misses = (0..10_000).map(absent).collect();
        Self {
            files,
            memory,
            hits,
            misses,
        }
    }
}

fn report(what: &str, times: impl Iterator<Item = Duration>) {
    println!("{what}: {}", percentiles(times.collect()));
}

#[test]
#[ignore = "a timing for the record: run in a release build with --ignored --nocapture"]
fn warm_look_ups_in_sixteen_segments() {
    let folder = scratch();
    let set = Set::new(folder.path(), &mut Rng::new(61));
    measure_set("warm file", &set.files, &set);
    measure_set("resident bytes", &set.memory, &set);
    let opened = set.hits.iter().take(1_500).map(|(s, _, _)| {
        timed(|| {
            std::hint::black_box(
                Segment::open(set.files[*s].source()).expect("open an existing descriptor"),
            );
        })
    });
    report(
        "warm file open on existing descriptor (two reads and size)",
        opened,
    );
    measure_reads(&set);
}

fn measure_set<R: ReadAt>(name: &str, segments: &[Segment<R>], set: &Set) {
    let present = set.hits.iter().map(|(s, key, _)| {
        timed(|| assert!(matches!(segments[*s].find(key), Ok(Lookup::Found(_)))))
    });
    report(&format!("{name}: hit in its segment"), present);
    let by_place = set.hits.iter().map(|(s, key, place)| {
        timed(|| assert!(matches!(segments[*s].at(*place, key), Ok(Lookup::Found(_)))))
    });
    report(&format!("{name}: hit by a kept place"), by_place);
    for depth in [1, 8, 16] {
        let hits = set
            .hits
            .iter()
            .filter(|(s, _, _)| segments.len() - s == depth);
        let newest_first =
            hits.map(|(s, key, _)| timed(|| assert_eq!(find_in_set(segments, key), Some(*s))));
        report(
            &format!("{name}: hit at segment {depth} of 16"),
            newest_first,
        );
    }
    let misses = set.misses.iter().map(|key| {
        timed(|| {
            assert_eq!(find_in_set(segments, key), None);
        })
    });
    report(&format!("{name}: miss across 16 segments"), misses);
}

fn find_in_set<R: ReadAt>(segments: &[Segment<R>], key: &Key) -> Option<usize> {
    segments.iter().enumerate().rev().find_map(|(i, segment)| {
        match segment.find(key).expect("no read failure") {
            Lookup::Found(_) => Some(i),
            Lookup::Absent => None,
            Lookup::Damaged(why) => panic!("damaged fixture: {why}"),
        }
    })
}

/// Count logical positioned reads in a separate pass, outside the timed loops.
fn measure_reads(set: &Set) {
    let segments: Vec<_> = set
        .memory
        .iter()
        .map(|s| Segment::open(Counting::new(s.source())).expect("a counted segment"))
        .collect();
    for depth in [1, 8, 16] {
        let keys = set
            .hits
            .iter()
            .filter(|(s, _, _)| segments.len() - s == depth);
        let mean = mean_reads(&segments, keys.map(|(_, key, _)| key));
        println!("hit at segment {depth} of 16: mean {mean:.3} logical reads");
    }
    let mean = mean_reads(&segments, set.misses.iter());
    println!("miss across 16 segments: mean {mean:.3} logical reads");
}

fn mean_reads<'a, R: ReadAt>(
    segments: &[Segment<Counting<R>>],
    keys: impl Iterator<Item = &'a Key>,
) -> f64 {
    let read_total = || -> usize { segments.iter().map(|s| s.source().reads()).sum() };
    let start = read_total();
    let mut samples = 0;
    for key in keys {
        let _ = find_in_set(segments, key);
        samples += 1;
    }
    (read_total() - start) as f64 / samples as f64
}

#[test]
#[ignore = "a timing for the record: run in a release build with --ignored --nocapture"]
fn a_warm_studio_sized_seal_read() {
    let folder = scratch();
    let path = folder.path().join("studio.seal");
    let fixture = Fixture::new(&mut Rng::new(62), 20_421, 10_000, 10_000, 20);
    let bytes = fixture.seal();
    std::fs::write(&path, &bytes).expect("the seal is written");
    let file = File::open(&path).expect("opens");
    drop(Seal::read(&file, mac).expect("warm the file cache"));
    let times = (0..200).map(|_| timed(|| drop(Seal::read(&file, mac).expect("the seal opens"))));
    println!(
        "seal of {:.2} MB, 20,421 labels, 10,000 cases: read, checked and validated {}",
        bytes.len() as f64 / 1e6,
        percentiles(times.collect())
    );
}

#[test]
#[ignore = "a timing for the record: run in a release build with --ignored --nocapture"]
fn the_test_column_of_a_warm_seal() {
    let fixture = Fixture::new(&mut Rng::new(63), 20_421, 10_000, 10_000, 20);
    let seal = Seal::open(fixture.seal(), mac).expect("the seal opens");
    let target = seal.target(0).expect("the target");
    let mut rng = Rng::new(64);
    let lists = (0..20_000).map(|_| {
        let label = rng.below(20_421) as u32;
        timed(|| {
            let sum: u64 = target.postings(label).iter().map(u64::from).sum();
            std::hint::black_box(sum);
        })
    });
    println!(
        "one label's posting list, found and read: {}",
        percentiles(lists.collect())
    );
    let passes = (0..200).map(|_| {
        timed(|| {
            let mut bits = vec![0u64; target.cases().div_ceil(64) as usize];
            for number in 0..target.cases() {
                let case = target.case(number).expect("a case");
                bits[number as usize / 64] |= u64::from(case[0] & 1) << (number % 64);
            }
            std::hint::black_box(bits);
        })
    });
    println!(
        "one bit from each of 10,000 case records: {}",
        percentiles(passes.collect())
    );
}

use crate::{Batch, Checkout, Domain, Maintained, Maintenance, Signer, Store};
use fastgate_segment::{Node, SealBuilder, Span, Unit, Unsealed};
use fastgate_tree::{
    Ask, Counts, Coverage, Digest, Label, Lane, PassRecord, Root, Shape, ShapeBuilder,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

const KEEP: Duration = Duration::from_secs(60 * 24 * 60 * 60);
pub(super) const NOW: u64 = 1_800_000_000_000;

pub(super) struct Fixture {
    pub(super) store: Store,
    place: TempDir,
}

struct Key;

impl Signer for Key {
    fn sign(&self, _: Domain, digest: &[u8; 32]) -> [u8; 32] {
        *digest
    }
}

impl Fixture {
    pub(super) fn new() -> Self {
        let scratch =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
        std::fs::create_dir_all(&scratch).unwrap();
        let place = tempfile::tempdir_in(scratch).unwrap();
        let store = Store::open_at(place.path(), Arc::new(Key))
            .unwrap()
            .keeping(KEEP);
        Self { store, place }
    }

    pub(super) fn checkout(&self, name: &str) -> Checkout {
        let path = self.place.path().join(name);
        std::fs::create_dir(&path).unwrap();
        Checkout::of(&path).unwrap()
    }

    pub(super) fn write_seal(&self, checkout: &Checkout, pass: &PassRecord) {
        self.store
            .write_seal(checkout, seal(checkout, pass))
            .unwrap();
        let seal = self
            .store
            .live
            .seals
            .open_file(&checkout.file_name())
            .unwrap()
            .unwrap();
        seal.set_modified(now()).unwrap();
    }

    pub(super) fn publish(&self, number: u64, when: u64) -> PassRecord {
        let (record, batch) = pass(&self.store, number, when);
        let attempt = self.store.begin(&record.weak).unwrap();
        self.store.publish(&batch, &[&attempt]).unwrap().unwrap();
        attempt.end().unwrap();
        record
    }

    pub(super) fn publish_eight(&self) -> PassRecord {
        let first = self.publish(1, NOW);
        for n in 2..=8 {
            self.publish(n, NOW);
        }
        first
    }

    pub(super) fn maintain(&self, mode: Maintenance) -> Maintained {
        self.store.maintain(0, mode, now()).unwrap()
    }
}

pub(super) fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(NOW)
}

pub(super) fn day(days: u64) -> u64 {
    days * 24 * 60 * 60 * 1000
}

pub(super) fn shape(number: u64) -> Shape {
    let label = Label::new(Root::Checkout, format!("src/file_{number}.rs").as_bytes()).unwrap();
    let mut builder = ShapeBuilder::new();
    builder.ask(&label, Ask::READ).unwrap();
    builder.finish().unwrap()
}

pub(super) fn pass(store: &Store, number: u64, when: u64) -> (PassRecord, Batch) {
    let shape = shape(number);
    let weak = Digest::of(format!("recipe-{number}").as_bytes());
    let answers = Digest::of(format!("answers-{number}").as_bytes());
    let coverage = Coverage::new();
    let key = store.strong_key(&fastgate_tree::pass_digest(&weak, &answers));
    let record = PassRecord {
        key,
        weak,
        shape: shape.digest(),
        answers,
        coverage: coverage.digest(),
        counts: Counts::default(),
        lane: Lane::StrictCertified,
        run: format!("run-{number}"),
        started_ms: when - 1,
        finished_ms: when,
        version: Some("v".repeat(4096)),
        producer_checkout: None,
        script_environment: None,
    };
    let mut batch = Batch::new();
    batch.pass(record.clone(), &shape, &coverage).unwrap();
    (record, batch)
}

fn seal(checkout: &Checkout, pass: &PassRecord) -> Unsealed {
    let mut seal = SealBuilder::new(&checkout.identity(), b"compaction fixture");
    let label = seal.label(b"checkout/src", &[0; 80], &[0; 32]).unwrap();
    let root = seal
        .node(
            &Node {
                label,
                entries: Span::default(),
                children: Span::default(),
            },
            pass.shape.as_bytes(),
        )
        .unwrap();
    seal.unit(&Unit {
        w: pass.weak.0,
        x: pass.answers.0,
        k: pass.key.0,
        root,
        pass: None,
        flags: 0,
    })
    .unwrap();
    seal.finish().unwrap()
}

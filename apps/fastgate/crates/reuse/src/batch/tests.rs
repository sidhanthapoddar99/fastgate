mod cargo_inputs;
mod cut;
mod marks;

use super::*;
use crate::TreeSigner;
use crate::seal::{SealedUnit, write};
use fastgate_answer::{Coarse, Memo, NoLease, Root as Pinned, Stamp, stat_pass};
use fastgate_home::{Home, Located, Source};
use fastgate_passes::{Batch as Records, Signer};
use fastgate_tree::{
    Answer, Ask, Counts, Fold, Kind, Label, Meta, Object, Root, Shape, ShapeBuilder,
};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn one_changed_label_refolds_only_its_ancestors() {
    let fixture = Fixture::new(["a/leaf", "b/leaf", "c/leaf"].map(str::to_owned));
    let key = fixture.publish("one", true);
    let mut batch = fixture.validate(&["one"], || {});
    let first = hit(batch.units.remove(0));
    assert_eq!(first.record.key, key);
    assert_eq!(first.rehashed_nodes, 0);
    let seal_before = fixture.seal_state();
    let saved = SealState::read(&fixture.store, &fixture.checkout).unwrap();
    assert_eq!(saved.memo(&[weak("one")]).len(), 3);

    fs::write(fixture.checkout.path().join("a/leaf"), b"edited").expect("edit input");
    let edited = fixture.publish("one", false);
    let mut batch = fixture.validate(&["one"], || {});
    let second = hit(batch.units.remove(0));
    assert_ne!(second.record.key, key);
    assert_eq!(second.record.key, edited);
    assert_eq!(second.rehashed_nodes, 2);
    assert_eq!(fixture.seal_state(), seal_before);
}

#[test]
#[ignore = "measures the checkout seal and default rehash policy with 20,000 file reads"]
fn sealed_batch_with_twenty_thousand_file_reads() {
    let fixture = Fixture::new((0..20_000).map(|i| format!("source/{i:05}")));
    fixture.publish("wide", true);
    let parallelism = std::thread::available_parallelism().expect("available threads");
    for _ in 0..4 {
        let started = Instant::now();
        let mut batch = fixture.validate(&["wide"], || {});
        let elapsed = started.elapsed();
        let hit = hit(batch.units.remove(0));
        assert_eq!(hit.rehashed_nodes, 0);
        eprintln!(
            "sealed validation: {} labels, {parallelism} available threads, 8 requested, {elapsed:?}, {:?}",
            fixture.shape.label_count(),
            batch.timing
        );
    }
}

struct Fixture {
    _place: tempfile::TempDir,
    signer: Arc<dyn Signer>,
    store: Store,
    checkout: Checkout,
    roots: Roots,
    shape: Shape,
}

impl Fixture {
    fn new(paths: impl IntoIterator<Item = String>) -> Self {
        let scratch =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
        fs::create_dir_all(&scratch).expect("slot-local fixture scratch");
        let place = tempfile::tempdir_in(scratch).expect("temporary fixture");
        let work = place.path().join("work");
        fs::create_dir(&work).expect("checkout");
        let shape = inputs(&work, paths);
        let checkout = Checkout::of(&work).expect("physical checkout");
        let roots = Roots::new(checkout.path()).expect("roots");
        let home = Home::open(&Located {
            path: place.path().join("home"),
            source: Source::Variable,
        })
        .expect("fixture home");
        let signer: Arc<dyn Signer> = Arc::new(TreeSigner::new(
            home.case_keys().expect("fixture case keys"),
        ));
        let tree = place.path().join("tree");
        fs::create_dir(&tree).expect("tree store");
        let store = Store::open_at(&tree, signer.clone()).expect("open store");
        Self {
            _place: place,
            signer,
            store,
            checkout,
            roots,
            shape,
        }
    }

    fn reopen(&self) -> Store {
        Store::open_at(self.store.path(), self.signer.clone()).expect("another handle")
    }

    fn publish(&self, name: &str, save_seal: bool) -> Digest {
        self.publish_shape(name, save_seal, &self.shape).key
    }

    fn publish_shape(&self, name: &str, save_seal: bool, shape: &Shape) -> PassRecord {
        self.publish_shape_bound(name, save_seal, shape, None)
    }

    fn publish_local_shape(&self, name: &str, shape: &Shape) -> PassRecord {
        self.publish_shape_bound(name, true, shape, Some(&self.checkout))
    }

    fn publish_shape_bound(
        &self,
        name: &str,
        save_seal: bool,
        shape: &Shape,
        checkout: Option<&Checkout>,
    ) -> PassRecord {
        let path = self.checkout.path();
        let pinned = Pinned::pin(path).expect("pinned checkout");
        let labels = shape
            .labels()
            .map(|id| PathBuf::from(OsString::from_vec(shape.label(id).path())))
            .collect::<Vec<_>>();
        let stamps = stat_pass(&pinned, &labels, 8)
            .into_iter()
            .map(|stamp| stamp.expect("stamp"))
            .collect::<Vec<_>>();
        let mut fold = Fold::portable(shape);
        let mut memo = Memo::new();
        for ((id, path), stamp) in shape.labels().zip(&labels).zip(&stamps) {
            settle(stamp);
            if save_seal && stamp.kind() == fastgate_answer::Kind::File {
                memo.record(&pinned.read(path, &NoLease).unwrap()).unwrap();
            }
            fold.answer(id, &answer(stamp, &pinned.path().join(path)))
                .expect("fixture answer");
        }
        let coverage = Coverage::new();
        let pass = record(&self.store, name, shape, &coverage, &mut fold, checkout);
        let sealed = save_seal.then(|| {
            SealedUnit::capture(&pass, shape, &fold, stamps.into_iter().map(Some), &memo)
                .expect("seal state")
        });
        let mut batch = Records::new();
        let attempt = self.store.begin(&pass.weak).expect("pending begin");
        batch
            .pass(pass.clone(), shape, &coverage)
            .expect("stage pass");
        self.store.publish(&batch, &[&attempt]).expect("publish");
        attempt.end().expect("record end");
        write(&self.store, &self.checkout, sealed, Default::default()).expect("seal");
        pass
    }

    fn seal_state(&self) -> (u64, i64, i64) {
        let folder = self
            .store
            .path()
            .join(format!("gen-{}/seals", self.store.generation()));
        let file = fs::read_dir(folder)
            .expect("seals")
            .map(|entry| entry.expect("entry").path())
            .find(|path| path.extension().is_some_and(|ext| ext == "seal"))
            .expect("seal file");
        let m = fs::metadata(file).expect("metadata");
        (m.ino(), m.mtime(), m.mtime_nsec())
    }

    fn validate(&self, names: &[&str], before_last_cut: impl FnOnce()) -> Batch {
        let mut hook = Some(before_last_cut);
        self.validate_at(names, |step| {
            if matches!(step, Step::LookupsDone) {
                hook.take().unwrap()();
            }
        })
    }

    fn validate_at(&self, names: &[&str], step: impl FnMut(Step)) -> Batch {
        let facts = Facts::new();
        let units = names
            .iter()
            .map(|name| Unit {
                weak: weak(name),
                facts: &facts,
            })
            .collect::<Vec<_>>();
        validate(
            &self.store,
            &self.checkout,
            &self.roots,
            &units,
            8,
            false,
            step,
        )
        .expect("batch")
    }
}

fn inputs(root: &Path, paths: impl IntoIterator<Item = String>) -> Shape {
    let mut shape = ShapeBuilder::new();
    for path in paths {
        let file = root.join(&path);
        fs::create_dir_all(file.parent().expect("parent")).expect("inputs");
        fs::write(file, b"fixture").expect("write input");
        shape
            .ask(
                &Label::new(Root::Checkout, path.as_bytes()).expect("label"),
                Ask::READ,
            )
            .expect("ask");
    }
    shape.finish().expect("fixture shape")
}

fn weak(name: &str) -> Digest {
    let mut recipe = fastgate_tree::Recipe::new();
    recipe
        .set(
            "unit",
            fastgate_tree::Value::Bytes(name.as_bytes().to_vec()),
        )
        .expect("unit recipe");
    recipe.weak()
}

fn record(
    store: &Store,
    name: &str,
    shape: &Shape,
    coverage: &Coverage,
    fold: &mut Fold<'_>,
    checkout: Option<&Checkout>,
) -> PassRecord {
    let weak = weak(name);
    let facts = checkout.map_or_else(Facts::new, |checkout| {
        crate::checkout_facts(&Facts::new(), checkout).expect("checkout facts")
    });
    let answers = fold.root(&facts).expect("fixture answer root");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_millis() as u64;
    PassRecord {
        key: store.strong_key(&fastgate_tree::pass_digest(&weak, &answers)),
        weak,
        shape: shape.digest(),
        answers,
        coverage: coverage.digest(),
        counts: Counts {
            passed: 1,
            ..Counts::default()
        },
        lane: Lane::operational("fixture").expect("fixture lane"),
        run: name.to_owned(),
        started_ms: now,
        finished_ms: now,
        version: None,
        producer_checkout: checkout.map(crate::checkout_digest),
        script_environment: None,
    }
}

fn settle(stamp: &Stamp) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !stamp.settled(Coarse::now()) {
        assert!(Instant::now() < deadline, "unsettled stamp {stamp:?}");
        std::thread::yield_now();
    }
}

fn answer(stamp: &Stamp, path: &Path) -> Answer {
    if stamp.kind() == fastgate_answer::Kind::Directory {
        return Answer::present(Object::new(Kind::Directory));
    }
    let mut file = Object::new(Kind::Regular);
    file.content = Some(Digest::of(&fs::read(path).expect("fixture bytes")));
    file.meta = Some(Meta {
        mode: stamp.mode() as u16,
        uid: stamp.uid(),
        gid: stamp.gid(),
    });
    Answer::present(file)
}

fn hit(result: Lookup) -> Box<Hit> {
    match result {
        Lookup::Hit(hit) => hit,
        Lookup::Miss(why) => panic!("expected hit, got {why}"),
    }
}

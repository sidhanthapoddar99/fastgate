use fastgate_answer::{Coarse, Root as Pinned, Stamp, stat_pass};
use fastgate_home::{Home, Located, Source};
use fastgate_passes::{Batch, Checkout, Signer, Store};
use fastgate_reuse::{Batch as Validation, TreeSigner, Unit, validate_batch};
use fastgate_tree::{
    Answer, Ask, Counts, Coverage, Digest, Facts, Fold, Kind, Label, Lane, Meta, Object,
    PassRecord, RawMeta, Recipe, Root, Shape, ShapeBuilder, Value, pass_digest,
};
use fastgate_walk::Roots;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) struct Fixture {
    pub dir: tempfile::TempDir,
    pub store: Store,
    pub tree: Tree,
    signer: Arc<dyn Signer>,
}

pub(super) struct Tree {
    pub root: PathBuf,
    pub checkout: Checkout,
    pub roots: Roots,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("fixture scratch");
        let home = Home::open(&Located {
            path: dir.path().join("home"),
            source: Source::Variable,
        })
        .expect("fixture home");
        let signer = Arc::new(TreeSigner::new(
            home.case_keys().expect("fixture case keys"),
        ));
        Self::with_signer(dir, signer)
    }

    pub fn with_signer(dir: tempfile::TempDir, signer: Arc<dyn Signer>) -> Self {
        let tree = Tree::new(&dir.path().join("worktree"));
        let store = open(dir.path(), signer.clone());
        Self {
            dir,
            store,
            tree,
            signer,
        }
    }

    pub fn reopen(&self) -> Store {
        open(self.dir.path(), self.signer.clone())
    }

    pub fn validate(&self, units: &[Unit<'_>]) -> Validation {
        self.tree.validate(&self.store, units)
    }

    pub fn record(&self, shape: &Shape, unit: &Unit<'_>, lane: Lane) -> PassRecord {
        self.tree.record(&self.store, shape, unit, lane)
    }

    pub fn record_with_answers(
        &self,
        shape: &Shape,
        unit: &Unit<'_>,
        lane: Lane,
        answers: Digest,
    ) -> PassRecord {
        record(&self.store, shape, unit, lane, answers)
    }

    pub fn publish(&self, shape: &Shape, record: PassRecord) {
        let attempt = self.store.begin(&record.weak).expect("begin");
        let mut batch = Batch::new();
        batch
            .pass(record, shape, &Coverage::new())
            .expect("stage pass");
        self.store
            .publish(&batch, &[&attempt])
            .expect("publish pass");
        attempt.end().expect("end");
    }

    pub fn learn(&self, shape: &Shape, weak: &Digest) {
        let attempt = self.store.begin(weak).expect("begin");
        let mut batch = Batch::new();
        batch.shape(weak, shape).expect("stage shape");
        self.store
            .publish(&batch, &[&attempt])
            .expect("publish shape");
        attempt.end().expect("end");
    }
}

fn open(place: &Path, signer: Arc<dyn Signer>) -> Store {
    let path = place.join("tree");
    fs::create_dir_all(&path).expect("fixture store folder");
    Store::open_at(&path, signer).expect("open fixture store")
}

impl Tree {
    pub fn new(root: &Path) -> Self {
        fs::create_dir(root).expect("create worktree");
        let checkout = Checkout::of(root).expect("worktree");
        let root = checkout.path().to_owned();
        let roots = Roots::new(&root).expect("roots");
        Self {
            root,
            checkout,
            roots,
        }
    }

    pub fn write(&self, path: &str, bytes: &[u8]) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create parents");
        fs::write(&path, bytes).expect("write file");
        self.settled(path.strip_prefix(&self.root).expect("label"));
    }

    pub fn settled(&self, below: &Path) {
        let pinned = Pinned::pin(&self.root).expect("pinned checkout");
        for label in below.ancestors() {
            settled(pinned.stat(label).expect("stamp"));
        }
    }

    pub fn settled_paths(&self, dir: &Path) {
        let paths = fs::read_dir(dir)
            .expect("fixture paths")
            .map(|entry| {
                entry
                    .expect("fixture file")
                    .path()
                    .strip_prefix(&self.root)
                    .expect("fixture root")
                    .to_owned()
            })
            .collect::<Vec<_>>();
        let pinned = Pinned::pin(&self.root).expect("pinned checkout");
        for stamp in stat_pass(&pinned, &paths, 8) {
            settled(stamp.expect("fixture stamp"));
        }
        self.settled(dir.strip_prefix(&self.root).expect("fixture root"));
    }

    pub fn validate(&self, store: &Store, units: &[Unit<'_>]) -> Validation {
        validate_batch(store, &self.checkout, &self.roots, units, 8).expect("validate batch")
    }

    fn record(&self, store: &Store, shape: &Shape, unit: &Unit<'_>, lane: Lane) -> PassRecord {
        let answers = expected(shape, &self.root, unit.facts, &lane);
        record(store, shape, unit, lane, answers)
    }
}

fn record(
    store: &Store,
    shape: &Shape,
    unit: &Unit<'_>,
    lane: Lane,
    answers: Digest,
) -> PassRecord {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_millis() as u64;
    PassRecord {
        key: store.strong_key(&pass_digest(&unit.weak, &answers)),
        weak: unit.weak,
        shape: shape.digest(),
        answers,
        coverage: Coverage::new().digest(),
        counts: Counts::default(),
        run: "fixture".into(),
        lane,
        started_ms: now,
        finished_ms: now,
        version: None,
        producer_checkout: None,
        script_environment: None,
    }
}

fn settled(stamp: Stamp) {
    let until = Instant::now() + Duration::from_secs(3);
    while !stamp.settled(Coarse::now()) {
        assert!(Instant::now() < until, "unsettled stamp: {stamp:?}");
        std::thread::yield_now();
    }
}

fn expected(shape: &Shape, root: &Path, facts: &Facts, lane: &Lane) -> Digest {
    let raw = matches!(lane, Lane::StrictRaw);
    let mut fold = if raw {
        Fold::raw(
            shape,
            &BTreeMap::from([(Root::Checkout, root.as_os_str().as_bytes().to_vec())]),
        )
        .expect("raw")
    } else {
        Fold::portable(shape)
    };
    for id in shape.labels() {
        let label = shape.label(id);
        let disk_path = root.join(OsString::from_vec(label.path()));
        let answer = expected_answer(&disk_path, shape.ask(id), raw);
        fold.answer(id, &answer).expect("fixture answer fits");
    }
    fold.root(facts).expect("answers")
}

fn expected_answer(path: &Path, ask: Ask, raw: bool) -> Answer {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Answer::Absent,
        Err(err) => panic!("cannot inspect fixture {}: {err}", path.display()),
    };
    let mut object = Object::new(if meta.is_dir() {
        Kind::Directory
    } else {
        Kind::Regular
    });
    if ask.accesses().next().is_some() {
        let root = Pinned::pin(path.parent().unwrap()).unwrap();
        let name = Path::new(path.file_name().unwrap());
        let stamp = root.stat(name).unwrap();
        object.access = root.access_queries(name, &stamp, ask).unwrap();
    }
    if ask.intersects(Ask::READ | Ask::STAT | Ask::EXEC) {
        object.meta = Some(Meta {
            mode: (meta.mode() & 0o7777) as u16,
            uid: meta.uid(),
            gid: meta.gid(),
        });
        if meta.is_file() {
            object.content = Some(Digest::of(&fs::read(path).expect("fixture bytes")));
            if ask.contains(Ask::EXEC) {
                object.exec = Some((meta.mode() & 0o111) as u16);
            }
        }
    }
    if raw {
        // The raw record uses a separate projection, and even when its path matches it cannot
        // claim strict credit from the portable live reader.
        object.raw = Some(RawMeta::default());
    }
    Answer::present(object)
}

pub(super) fn shape(paths: impl IntoIterator<Item = (String, Ask)>) -> Shape {
    let mut builder = ShapeBuilder::new();
    for (path, ask) in paths {
        builder
            .ask(
                &Label::new(Root::Checkout, path.as_bytes()).expect("label"),
                ask,
            )
            .expect("ask");
    }
    builder.finish().expect("shape")
}

pub(super) fn unit<'a>(name: &str, facts: &'a Facts) -> Unit<'a> {
    let mut recipe = Recipe::new();
    recipe
        .set("unit", Value::Bytes(name.as_bytes().to_vec()))
        .expect("unit");
    Unit {
        weak: recipe.weak(),
        facts,
    }
}

pub(super) fn portable() -> Lane {
    Lane::operational("fixture").expect("operational")
}

pub(super) fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u64, u64, i64, i64, i64, i64)> {
    let mut entries = BTreeMap::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(path) = dirs.pop() {
        let m = fs::symlink_metadata(&path).expect("stat");
        if m.is_dir() {
            dirs.extend(
                fs::read_dir(&path)
                    .expect("scan")
                    .map(|e| e.expect("entry").path()),
            );
        }
        entries.insert(
            path,
            (
                m.ino(),
                m.len(),
                m.ctime(),
                m.ctime_nsec(),
                m.mtime(),
                m.mtime_nsec(),
            ),
        );
    }
    entries
}

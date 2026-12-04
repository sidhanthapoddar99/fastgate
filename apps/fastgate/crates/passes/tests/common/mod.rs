//! What the store's tests share: a home key, numbered units with their question trees, coverage
//! and passes, opening a store, and a listing of every file under it.

pub mod procs;
pub mod roles;

use fastgate_passes::{Batch, Domain, Found, Hit, Published, Signer, Store, strong_key};
use fastgate_tree::{
    Ask, Check, Counts, Coverage, Digest, Label, Lane, PassRecord, Recipe, Root, Shape,
    ShapeBuilder, Value,
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A home key: HMAC-SHA256 of the domain's tag and the digest.
pub struct TestKey(pub [u8; 32]);

impl Signer for TestKey {
    fn sign(&self, domain: Domain, digest: &[u8; 32]) -> [u8; 32] {
        let mut inner = [0x36u8; 64];
        let mut outer = [0x5cu8; 64];
        for (i, byte) in self.0.iter().enumerate() {
            inner[i] ^= byte;
            outer[i] ^= byte;
        }
        let inner = Sha256::new()
            .chain_update(inner)
            .chain_update(domain.tag())
            .chain_update(digest)
            .finalize();
        Sha256::new()
            .chain_update(outer)
            .chain_update(inner)
            .finalize()
            .into()
    }
}

/// The home key every test uses, unless it means another home.
pub fn key() -> Arc<dyn Signer> {
    Arc::new(TestKey([7; 32]))
}

/// Each test owns a directory under this checkout's ignored Cargo target.
pub fn temp() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("fixture scratch")
}

/// The store folder of a test: `tree/` under its own temporary folder.
pub fn store_dir(place: &Path) -> PathBuf {
    let dir = place.join("tree");
    std::fs::create_dir_all(&dir).expect("store folder");
    dir
}

pub fn open(dir: &Path) -> Store {
    Store::open_at(dir, key()).expect("open the store")
}

/// Unit `n` in its `variant`: one recipe, one question tree, one coverage relation and one pass.
/// Two variants of a unit share their recipe and tree and differ in their answers, so their keys
/// differ.
#[derive(Clone)]
pub struct Unit {
    pub weak: Digest,
    pub shape: Shape,
    pub coverage: Coverage,
    pub record: PassRecord,
}

impl Unit {
    pub fn new(n: u64, variant: u64) -> Unit {
        let mut recipe = Recipe::new();
        recipe
            .set("unit", Value::Bytes(n.to_le_bytes().to_vec()))
            .expect("field");
        let weak = recipe.weak();
        let shape = shape(n);
        let mut coverage = Coverage::new();
        let check = Check::new("rustfmt", "check", "lint").expect("check");
        coverage
            .cover(&check, label(&format!("src/unit_{n}.rs")))
            .expect("cover");
        let answers = Digest::of(format!("answers of {n} in variant {variant}").as_bytes());
        let pass_digest = fastgate_tree::pass_digest(&weak, &answers);
        let record = PassRecord {
            key: strong_key(&TestKey([7; 32]), &pass_digest),
            weak,
            shape: shape.digest(),
            answers,
            coverage: coverage.digest(),
            counts: Counts {
                passed: n,
                skipped: 0,
                files: 2,
                checked: 1,
            },
            lane: Lane::StrictCertified,
            run: format!("run-{n}-{variant}"),
            started_ms: 1_000,
            finished_ms: 2_000,
            version: Some("tool 1.0".into()),
            producer_checkout: None,
            script_environment: None,
        };
        Unit {
            weak,
            shape,
            coverage,
            record,
        }
    }

    pub fn key(&self) -> Digest {
        self.record.key
    }

    /// A batch holding this unit's pass.
    pub fn batch(&self) -> Batch {
        let mut batch = Batch::new();
        self.add_to(&mut batch);
        batch
    }

    /// Publish a completed fixture with its own durable attempt.
    pub fn publish(&self, store: &Store) -> fastgate_diag::Result<Option<Published>> {
        let attempt = store.begin(&self.weak)?;
        let written = store.publish(&self.batch(), &[&attempt])?;
        attempt.end()?;
        Ok(written)
    }

    pub fn add_to(&self, batch: &mut Batch) {
        batch
            .pass(self.record.clone(), &self.shape, &self.coverage)
            .expect("a consistent pass");
    }
}

/// Unit `n`'s question tree: the file it checks, a manifest it read, and its own file.
pub fn shape(n: u64) -> Shape {
    let mut builder = ShapeBuilder::new();
    builder.ask(&label("src/lib.rs"), Ask::READ).expect("ask");
    builder.ask(&label("Cargo.toml"), Ask::STAT).expect("ask");
    builder
        .ask(&label(&format!("src/unit_{n}.rs")), Ask::READ)
        .expect("ask");
    builder.finish().expect("shape")
}

pub fn label(path: &str) -> Label {
    Label::new(Root::Checkout, path.as_bytes()).expect("label")
}

/// The pass a look-up found, or a panic naming the miss.
pub fn hit(found: Found) -> Hit {
    match found {
        Found::Pass(hit) => *hit,
        Found::Miss(miss) => panic!("expected a pass, found a miss: {miss}"),
    }
}

/// The store's look-up of `key` in a fresh view.
pub fn look_up(store: &Store, key: &Digest) -> Found {
    store
        .segments()
        .expect("view")
        .pass_at(key, 3_000)
        .expect("look-up")
}

#[derive(Debug, PartialEq, Eq)]
pub struct FileState {
    is_dir: bool,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
    inode: u64,
}

/// Every entry under `root`: its kind, size, change and modification times, and inode, by path.
pub fn snapshot(root: &Path) -> BTreeMap<PathBuf, FileState> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("list") {
            let path = entry.expect("entry").path();
            let meta = std::fs::symlink_metadata(&path).expect("stat");
            if meta.is_dir() {
                stack.push(path.clone());
            }
            out.insert(
                path,
                FileState {
                    is_dir: meta.is_dir(),
                    size: meta.len(),
                    changed: (meta.ctime(), meta.ctime_nsec()),
                    modified: (meta.mtime(), meta.mtime_nsec()),
                    inode: meta.ino(),
                },
            );
        }
    }
    out
}

/// The segment files in the live generation of the store at `dir`.
pub fn segment_files(store: &Store) -> Vec<String> {
    let dir = store
        .path()
        .join(format!("gen-{}", store.generation()))
        .join("seg");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
        .filter(|name| name.ends_with(".seg"))
        .collect();
    names.sort();
    names
}

/// The live generation's folder `name`.
pub fn folder(store: &Store, name: &str) -> PathBuf {
    store
        .path()
        .join(format!("gen-{}", store.generation()))
        .join(name)
}

/// Waits until the clock's millisecond has moved on, so the next segment's name sorts after every
/// name written so far.
pub fn next_millisecond() {
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis()
    };
    let start = now();
    while now() == start {
        std::thread::yield_now();
    }
}

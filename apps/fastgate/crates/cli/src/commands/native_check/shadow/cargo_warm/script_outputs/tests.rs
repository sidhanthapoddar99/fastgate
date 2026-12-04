use super::*;
use fastgate_answer::{Coarse, Root};
use std::{
    fs,
    time::{Duration, Instant},
};

const UNIT: &str = "debug/build/demo/0123456789abcdef";

#[test]
fn an_untouched_script_output_tree_has_the_same_recipe_digest() {
    let fixture = Fixture::new(false);
    assert_eq!(fixture.digest().unwrap(), fixture.digest().unwrap());
}

#[test]
fn a_cached_root_output_that_points_to_another_unit_refuses() {
    assert_eq!(
        Fixture::new(true).digest(),
        Err("the retained run names another OUT_DIR")
    );
}

#[test]
fn a_script_cannot_reuse_changed_run_bytes_or_an_extended_output_tree() {
    let fixture = Fixture::new(false);
    fs::write(
        fixture._dir.path().join(UNIT).join("run/stdout"),
        "cargo::rerun-if-changed=other",
    )
    .unwrap();
    assert_eq!(fixture.digest(), Err("a retained run input changed"));

    let fixture = Fixture::new(false);
    fs::write(fixture.output.join("extra"), b"extra bytes").unwrap();
    assert_eq!(fixture.digest(), Err("the retained OUT_DIR tree changed"));
}

struct Fixture {
    _dir: tempfile::TempDir,
    target: PathBuf,
    output: PathBuf,
    snapshot: ArtifactSnapshot,
    before: BTreeMap<PathBuf, GuardedRead>,
}

impl Fixture {
    fn new(wrong_output: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap();
        let unit = target.join(UNIT);
        let output = unit.join("out");
        for name in ["run", "fingerprint", "out"] {
            fs::create_dir_all(unit.join(name)).unwrap();
        }
        let pointer = if wrong_output {
            unit.join("other")
        } else {
            output.clone()
        };
        fs::write(
            unit.join("run/root-output"),
            pointer.as_os_str().as_encoded_bytes(),
        )
        .unwrap();
        fs::write(unit.join("run/stdout"), "cargo::rerun-if-changed=build.rs").unwrap();
        for name in RUN_FINGERPRINTS {
            fs::write(unit.join("fingerprint").join(name), "fingerprint fixture").unwrap();
        }
        fs::write(output.join("generated"), b"script output").unwrap();
        settle(&target);
        let snapshot = ArtifactSnapshot::capture(&target).unwrap().unwrap();
        let before = snapshot_inputs(&snapshot);
        assert_eq!(before.len(), 4);
        Self {
            _dir: dir,
            target,
            output,
            snapshot,
            before,
        }
    }

    fn digest(&self) -> Result<Digest, &'static str> {
        retained_outputs(&self.output, &self.target, &self.snapshot, &self.before)
    }
}

fn settle(target: &Path) {
    let root = Root::pin(target).unwrap();
    let latest = root.stat(&Path::new(UNIT).join("out/generated")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !latest.settled(Coarse::now()) {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

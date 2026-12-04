//! A checkout, a home and a run for look-ups, and a listing of everything under the home.

use super::super::{Answer, Caller, Source, answer, lookup};
use crate::commands::run::machine::Work;
use crate::commands::run::machine::jobs::cache::Plan;
use crate::commands::run::ordinary_cache::ambient_environment;
use crate::runview::Picked;
use fastgate_cache::declared::SelectionMemo;
use fastgate_cache::ordinary::{PassCounts, SampleRate};
use fastgate_config::{Find, LoadOptions, Loaded};
use fastgate_home::{Home, Located, ProjectId, Source as HomeSource};
use fastgate_observe::{InputKind, ordinary::declared_input};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

pub(super) const COMMAND: &str = r#"
[target.declared]
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", "exit 0"]
owns = ["*.txt"]

[target.traced]
runner = "command"
command = ["/bin/sh", "-c", "exit 0"]
owns = ["*.md"]
"#;

pub(super) const FILES: &[(&str, &str)] = &[("a.txt", "green"), ("b.md", "green")];

pub(super) const GRANTED: &str = r#"
[step.setup]
command = ["/bin/sh", "-c", "exit 0"]
inputs = ["setup.txt"]

[target.junit]
runner = "command"
junit = true
cache-inputs = "declared"
command = ["/bin/sh", "-c", "exit 0"]
owns = ["*.xml"]

[target.compiled]
runner = "rust"
cache-inputs = "declared"
lib = true
owns = ["src/**", "Cargo.toml"]

[target.go]
runner = "go"
cache-inputs = "declared"
packages = ["."]
owns = ["go.mod", "*.go"]
env = { GOENV = "off", GOTOOLCHAIN = "local" }

[target.prepared]
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", "exit 0"]
needs = ["setup"]
owns = ["*.txt"]
"#;

pub(super) const GRANTED_FILES: &[(&str, &str)] = &[
    ("setup.txt", "setup"),
    ("report.xml", "<testsuite/>"),
    (
        "Cargo.toml",
        "[workspace]\n\n[package]\nname = 'lookup-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    ),
    ("src/lib.rs", "#[test] fn check() {}\n"),
    ("go.mod", "module test.local/lookup\n\ngo 1.21\n"),
    (
        "fixture_test.go",
        "package fixture\nimport \"testing\"\nfunc TestCheck(t *testing.T) {}\n",
    ),
];

pub(super) struct Fixture {
    _checkout: tempfile::TempDir,
    pub(super) storage: tempfile::TempDir,
    home: Home,
    project: ProjectId,
    pub(super) loaded: Loaded,
    picked: Picked,
    memo: SelectionMemo,
}

impl Fixture {
    pub(super) fn new(config: &str, files: &[(&str, &str)]) -> Self {
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path();
        fs::write(root.join("fastgate.toml"), config).unwrap();
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "fixture"]);
        let loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )))
        .unwrap();
        let storage = tempfile::tempdir().unwrap();
        let home = Home::open(&Located {
            path: storage.path().into(),
            source: HomeSource::Default,
        })
        .unwrap();
        Self {
            picked: Picked {
                targets: loaded.config.runs.keys().cloned().collect(),
                header: "the lookup fixture".into(),
                left_out: Vec::new(),
                selection: None,
                base: None,
                reasons: BTreeMap::new(),
            },
            _checkout: checkout,
            storage,
            home,
            project: ProjectId::explicit("lookup-tests").unwrap(),
            loaded,
            memo: SelectionMemo::default(),
        }
    }

    pub(super) fn work(&self) -> Work<'_> {
        Work {
            loaded: &self.loaded,
            project: &self.project,
            picked: &self.picked,
            filter: None,
            run_id: "lookup-run",
            started: SystemTime::now(),
            commit: None,
            rerun: "fastgate run",
            result_reuse: true,
            landing_reuse: false,
            rust_case_mode: fastgate_run::contract::RustCaseMode::TracedProducer,
            tree_samples: None,
            gate_samples: None,
            trace_undeclared: true,
            checkout: None,
            matches: None,
            fail_fast: false,
            quiet: false,
            prepare_audit: false,
            cache_notes: &[],
            explain_cache: false,
            worker_command: None,
        }
    }

    /// A source that keys with this process's environment, as the worker does.
    pub(super) fn source<'a>(&'a self, work: &'a Work<'a>, caller: Caller) -> Source<'a, 'a> {
        self.keyed(work, caller, ambient_environment().collect())
    }

    // Every look-up here samples nothing, so a valid pass always hits.
    fn keyed<'a>(
        &'a self,
        work: &'a Work<'a>,
        caller: Caller,
        ambient: Vec<(OsString, OsString)>,
    ) -> Source<'a, 'a> {
        let base = match caller {
            Caller::Worker => Source::worker(work, &self.home, &self.memo),
            Caller::Batch => Source::batch(work, &self.home, &self.memo, Vec::new()),
        };
        Source {
            rate: Ok(SampleRate::from_basis_points(0).unwrap()),
            ambient,
            ..base
        }
    }

    /// Store a pass for the target as its worker would after a passing run.
    pub(super) fn warm(&self, target: &str) {
        self.warm_with(target, ambient_environment().collect());
    }

    /// Store a pass as a worker that sees `ambient` would.
    pub(super) fn warm_with(&self, target: &str, ambient: Vec<(OsString, OsString)>) {
        let work = self.work();
        let source = self.keyed(&work, Caller::Worker, ambient);
        let Plan::Run(pending) = lookup(&source, target, None) else {
            panic!("{target} hit before any pass was stored");
        };
        let Some(record) = pending.record else {
            panic!("{target} is not keyable: {:?}", pending.note);
        };
        let inputs = match &record.declared {
            Some(declared) => declared.finish(&self.loaded).unwrap(),
            None => vec![
                declared_input(self.root(), self.root().join("b.md"), InputKind::Content).unwrap(),
            ],
        };
        let counts = PassCounts {
            passed: NonZeroUsize::new(3).unwrap(),
            skipped: 1,
        };
        record
            .results
            .remember_run(
                self.root(),
                &record.attempt,
                &record.selector,
                "warm-run",
                inputs,
                (Vec::new(), counts),
            )
            .unwrap();
    }

    pub(super) fn root(&self) -> &Path {
        &self.loaded.root
    }

    pub(super) fn batch(&self, target: &str) -> Answer {
        self.batch_with(target, ambient_environment().collect())
    }

    /// The batch's answer when it keys with `ambient`.
    pub(super) fn batch_with(&self, target: &str, ambient: Vec<(OsString, OsString)>) -> Answer {
        let work = self.work();
        answer(&self.keyed(&work, Caller::Batch, ambient), target)
    }

    /// Empty the home's memo of executable digests, as a reboot or a new install of fastgate leaves
    /// it. The store's writer closes last, so SQLite removes its `-wal` and `-shm` files.
    pub(super) fn forget_engine_digests(&self) {
        let mut store = fastgate_home::Store::open(&self.home).unwrap();
        store
            .batch(|tx| tx.execute_batch("DELETE FROM engine_digest"))
            .unwrap();
    }

    /// The home folder itself, so a file made at its top shows, and everything under it.
    pub(super) fn home_files(&self) -> Files {
        let root = self.storage.path();
        let meta = fs::symlink_metadata(root).unwrap();
        let mut found =
            BTreeMap::from([(root.into(), (true, Vec::new(), meta.modified().unwrap()))]);
        walk(root, &mut found);
        found
    }

    pub(super) fn assert_unchanged(&self, before: &Files, what: &str) {
        let after = self.home_files();
        let changed = changed(before, &after);
        assert!(
            changed.is_empty(),
            "{what} wrote under the home: {changed:?}"
        );
    }
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

/// Every entry under a folder: whether it is a folder, the bytes of a file, and when it changed.
/// SQLite's `-wal` and `-shm` files count like any other file.
fn walk(dir: &Path, found: &mut Files) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        let bytes = if meta.is_file() {
            fs::read(&path).unwrap()
        } else {
            Vec::new()
        };
        found.insert(
            path.clone(),
            (meta.is_dir(), bytes, meta.modified().unwrap()),
        );
        if meta.is_dir() {
            walk(&path, found);
        }
    }
}

pub(super) type Files = BTreeMap<PathBuf, (bool, Vec<u8>, SystemTime)>;

/// The paths added, removed or changed between two listings of the home.
fn changed<'a>(before: &'a Files, after: &'a Files) -> Vec<&'a Path> {
    let mut paths: Vec<&Path> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .map(PathBuf::as_path)
        .collect();
    paths.dedup();
    paths
}

pub(super) fn hit(answer: Answer) -> super::super::Credit {
    match answer {
        Answer::Hit {
            credit,
            lane,
            validate,
        } => {
            assert_eq!(lane, "operational");
            assert!(
                validate < std::time::Duration::from_secs(60),
                "{validate:?}"
            );
            credit
        }
        Answer::Miss { why, .. } => panic!("the warmed target missed: {why}"),
    }
}

pub(super) fn miss(answer: Answer) -> String {
    match answer {
        Answer::Miss { why, sampled } => {
            assert_eq!(sampled, None, "{why}");
            why
        }
        Answer::Hit { credit, .. } => panic!("{} hit without a grant", credit.target),
    }
}

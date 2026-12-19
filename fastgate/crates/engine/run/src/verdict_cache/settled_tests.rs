//! A run keeps the answer that its language's questions settle, such as Go's list of packages, from
//! its look before the commands to its look after them, while no file moved and those questions
//! answer the same. Otherwise it asks again, and a change during the run stores no pass.

use super::{Run, Scope, check::Checks};
use crate::language::{
    Ask, Ignored, Language, Languages, PassInputs, SettledAnswer, Settles, ToolQuery,
};
use crate::session::{Report, TargetReport};
use crate::{CaseId, CaseResult, CaseStatus, Reported, TargetStatus};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, Run as TargetConfig, RunKind, load};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

static NONE: BTreeMap<String, TargetConfig> = BTreeMap::new();

/// A language that asks what Go asks: the release, the settings and the list, which the first two
/// settle. Each prints a file beside the checkout, and notes in `ran` that it ran.
struct StubGo {
    beside: PathBuf,
    list_override: Option<String>,
    module_folder: Option<PathBuf>,
}

impl StubGo {
    fn question(&self, cwd: &Path, name: &str) -> ToolQuery {
        let shown = |name: &str| self.beside.join(name).display().to_string();
        let (ran, file) = (shown("ran"), shown(name));
        let script = if name == "list" {
            self.list_override
                .clone()
                .unwrap_or_else(|| format!("echo {name} >> {ran}; cat {file}"))
        } else {
            format!("echo {name} >> {ran}; cat {file}")
        };
        ToolQuery {
            program: "sh".into(),
            args: vec!["-c".into(), script],
            cwd: cwd.to_owned(),
        }
    }

    /// How often the question `name` ran.
    fn ran(&self, name: &str) -> usize {
        let ran = fs::read_to_string(self.beside.join("ran")).unwrap_or_default();
        ran.lines().filter(|line| *line == name).count()
    }
}

impl Language for StubGo {
    fn runs(&self, run: &TargetConfig) -> bool {
        matches!(run.kind, RunKind::Go(_))
    }

    fn runner<'a>(
        &'a self,
        _run: &'a TargetConfig,
        _schedule: crate::contract::Schedule<'a>,
    ) -> Option<Box<dyn crate::contract::Runner + 'a>> {
        None
    }

    fn pass_inputs(
        &self,
        root: &Path,
        _run: &TargetConfig,
        _env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let facts = ["version", "env", "list"].map(|name| {
            let told = ask(&self.question(root, name))?;
            Ok((name.to_owned(), told))
        });
        Some(
            facts
                .into_iter()
                .collect::<Result<_, String>>()
                .map(|facts| PassInputs {
                    folders: vec![root.join("pkg")],
                    facts,
                    ignored: Ignored::OwnPackages,
                    ..PassInputs::default()
                }),
        )
    }

    fn settled_by(&self, query: &ToolQuery) -> Vec<Settles> {
        let lists = query
            .args
            .last()
            .is_some_and(|words| words.ends_with("/list"));
        let settles = ["version", "env"].into_iter().filter(|_| lists);
        let settles = settles.map(|name| Settles {
            query: self.question(&query.cwd, name),
            counted: str::to_owned,
            rests_on: |_| Some(Vec::new()),
        });
        settles.collect()
    }

    fn settled_answer(
        &self,
        query: &ToolQuery,
        _answer: &str,
        _settlers: &[(&ToolQuery, &str)],
        _ask: &Ask<'_>,
    ) -> Option<SettledAnswer> {
        let lists = query
            .args
            .last()
            .is_some_and(|words| words.ends_with("/list"));
        if !lists {
            return Some(SettledAnswer::default());
        }
        let folder = self
            .module_folder
            .clone()
            .unwrap_or_else(|| query.cwd.join("pkg"));
        Some(SettledAnswer {
            folders: vec![folder],
            ..SettledAnswer::default()
        })
    }
}

struct Checkout {
    dir: tempfile::TempDir,
    loaded: Loaded,
    home: Home,
    project: ProjectId,
    env: BTreeMap<String, String>,
    go: StubGo,
}

impl Checkout {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        fs::create_dir_all(root.join("pkg")).unwrap();
        let config = "[boundary.module]\npaths = ['pkg/**']\n[target.go]\nboundary = 'module'\nrunner = 'go'\n";
        fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
            .unwrap();
        fs::write(root.join("pkg/a.go"), "package pkg\n").unwrap();
        // Only the question stub is run. Give its synthetic Go runner a
        // local executable for the same tool identity checks as a real run.
        let go = dir
            .path()
            .join(format!("go{}", std::env::consts::EXE_SUFFIX));
        fs::copy(std::env::current_exe().unwrap(), go).unwrap();
        let system = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::iter::once(dir.path().to_owned()).chain(std::env::split_paths(&system));
        let path = std::env::join_paths(dirs).unwrap().into_string().unwrap();
        super::tests::committed_checkout(&root);
        let beside = dir.path().join("beside");
        fs::create_dir(&beside).unwrap();
        let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        let checkout = Self {
            project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
            loaded,
            home: Home::fixture(dir.path().join("home")),
            env: BTreeMap::from([("PATH".to_owned(), path)]),
            go: StubGo {
                beside,
                list_override: None,
                module_folder: None,
            },
            dir,
        };
        checkout.tool("version", "go1.27.4");
        checkout.tool("env", "{\"GOOS\":\"linux\"}");
        checkout.tool("list", "pkg");
        checkout
    }

    fn tool(&self, name: &str, prints: &str) {
        fs::write(self.go.beside.join(name), prints).unwrap();
    }

    fn asked(&self) -> Vec<(String, BTreeMap<String, String>)> {
        vec![("go".into(), self.env.clone())]
    }

    /// Decides the target, lets `during` change what the run may change, and ends the run green.
    /// Gives how often the list and the settings ran, and the target's note.
    fn run(&self, name: &str, during: impl FnOnce()) -> ((usize, usize), String) {
        let languages = Languages::new().with(&self.go);
        let dir = Folder::claim(&self.dir.path().join(name)).unwrap();
        let options = self.loaded.options.clone();
        let scope = Scope {
            loaded: &self.loaded,
            scoped: &NONE,
            home: &self.home,
            project: &self.project,
            run_id: "test-run",
            dir: &dir,
            languages: &languages,
            shadow: false,
            repo: fastgate_workspace::git::Repo::open(&self.loaded.root).unwrap(),
        };
        let mut run = Run::new(scope, Box::new(move || Some(options.clone()))).unwrap();
        run.checks = Checks::Drawn;
        let decided = run.decide_all(&self.asked());
        let why = match decided.reused.is_empty() {
            true => {
                during();
                // As a session does once the target's commands ended.
                run.commands_ran();
                let finished = run.finish(&passing("go"), Ok(()));
                finished.notes["go"].why.clone()
            }
            false => "reused".into(),
        };
        ((self.go.ran("list"), self.go.ran("env")), why)
    }
}

fn passing(name: &str) -> Report {
    let mut result = CaseResult::new(CaseId(format!("{name}::ok")), Reported::Passed, None);
    result.retries = Some(0);
    let judged = crate::verdict::Judged {
        case_key: None,
        result,
        status: CaseStatus::Passed,
        why: None,
    };
    let unmeasured = TargetReport::unmeasured(
        name,
        TargetStatus::Passed,
        format!("{name}.log").into(),
        "fixture",
    );
    Report {
        no_work: None,
        targets: vec![TargetReport {
            cases: vec![judged],
            ..unmeasured
        }],
        filter: None,
        steps: Vec::new(),
        width: 1,
        queue: "none".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
        prepared: None,
    }
}

const STORED: &str = "a verified pass was stored";

#[test]
fn the_list_from_before_the_commands_keys_the_pass_they_prove() {
    let checkout = Checkout::new();
    let (ran, why) = checkout.run("first", || {});
    assert_eq!(
        ran,
        (1, 2),
        "the settings are asked again and the list is kept"
    );
    assert!(why.contains(STORED), "{why}");
    let (ran, why) = checkout.run("second", || {});
    // Confirmation re-asks `env` fresh while still reusing `list` from `before`.
    assert_eq!((ran, why.as_str()), ((2, 4), "reused"));
}

#[test]
fn a_file_written_during_the_run_asks_the_list_again_and_stores_nothing() {
    let checkout = Checkout::new();
    let root = checkout.loaded.root.clone();
    let write = || fs::write(root.join("pkg/b.go"), "package pkg\n").unwrap();
    let (ran, why) = checkout.run("first", write);
    assert_eq!(ran, (2, 2), "{why}");
    assert!(!why.contains(STORED), "{why}");
}

#[test]
fn settings_changed_during_the_run_ask_the_list_again_and_store_nothing() {
    let checkout = Checkout::new();
    let change = || checkout.tool("env", "{\"GOOS\":\"darwin\"}");
    let (ran, why) = checkout.run("first", change);
    assert_eq!(ran, (2, 2), "{why}");
    assert!(!why.contains(STORED), "{why}");
}

#[test]
fn warm_hit_confirmation_rejects_stale_pass_when_settings_change_during_listing() {
    let checkout = Checkout::new();
    let (_, why) = checkout.run("first", || {});
    assert!(why.contains(STORED), "{why}");
    // Simulate an external settings file changing while `list` runs, after `env` read the old
    // value: confirmation must re-ask `env` fresh and refuse the warm pass.
    let env_file = checkout.go.beside.join("env");
    let list_script = format!(
        "echo list >> {}; printf '{{\"GOOS\":\"darwin\"}}' > {}; cat {}",
        checkout.go.beside.join("ran").display(),
        env_file.display(),
        checkout.go.beside.join("list").display(),
    );
    let go = StubGo {
        beside: checkout.go.beside.clone(),
        list_override: Some(list_script),
        module_folder: None,
    };
    let languages = Languages::new().with(&go);
    let dir = Folder::claim(&checkout.dir.path().join("second")).unwrap();
    let options = checkout.loaded.options.clone();
    let scope = Scope {
        loaded: &checkout.loaded,
        scoped: &NONE,
        home: &checkout.home,
        project: &checkout.project,
        run_id: "test-run-2",
        dir: &dir,
        languages: &languages,
        shadow: false,
        repo: fastgate_workspace::git::Repo::open(&checkout.loaded.root).unwrap(),
    };
    let mut run = Run::new(scope, Box::new(move || Some(options.clone()))).unwrap();
    run.checks = Checks::Drawn;
    let decided = run.decide_all(&checkout.asked());
    assert!(
        decided.reused.is_empty(),
        "stale warm hit must be rejected when settings changed during listing"
    );
    let env_after_fail = go.ran("env");
    let list_after_fail = go.ran("list");
    assert!(
        env_after_fail >= 4,
        "confirmation must re-ask settings fresh (ran env {env_after_fail} times)"
    );
    // A subsequent lookup on the same cache after failed confirmation (without advancing phases)
    // must not reuse the stale memoized list or settings from the failed confirmation.
    let _ = run.decide_all(&checkout.asked());
    assert!(
        go.ran("list") > list_after_fail,
        "follow-up lookup after failed confirmation must ask list fresh"
    );
    assert!(
        go.ran("env") > env_after_fail,
        "follow-up lookup after failed confirmation must ask settings fresh"
    );
}

#[test]
fn confirming_hit_preserves_recorded_shared_metadata_for_missed_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::create_dir_all(root.join("rs")).unwrap();
    let manifest = root.join("rs/Cargo.toml");
    fs::write(&manifest, "[package]\nname = \"rs\"\nversion = \"0.1.0\"\n").unwrap();
    let config = "\
[boundary.module]\npaths = ['pkg/**']\n\
[boundary.rust_mod]\npaths = ['rs/**']\n\
[target.go]\nboundary = 'module'\nrunner = 'go'\n\
[target.rs]\nboundary = 'rust_mod'\nrunner = 'rust'\nmanifest = 'rs/Cargo.toml'\n";
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    fs::write(root.join("pkg/a.go"), "package pkg\n").unwrap();

    // Fake `go` and `cargo` executables on PATH; fake `cargo` answers `metadata` with valid JSON
    // naming the real manifest so `SharedMetadata::record` accepts it.
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let go_bin = bin.join(format!("go{}", std::env::consts::EXE_SUFFIX));
    fs::copy(std::env::current_exe().unwrap(), &go_bin).unwrap();
    let cargo_meta = serde_json::json!({
        "packages": [{"manifest_path": manifest}],
        "workspace_root": root.join("rs"),
    })
    .to_string();
    let cargo_calls = dir.path().join("cargo_calls");
    let cargo_bin = bin.join("cargo");
    fs::write(
        &cargo_bin,
        format!(
            "#!/bin/sh\necho call >> '{}'\nprintf '%s\\n' '{cargo_meta}'\n",
            cargo_calls.display()
        ),
    )
    .unwrap();
    assert!(
        std::process::Command::new("chmod")
            .args(["+x"])
            .arg(&cargo_bin)
            .status()
            .unwrap()
            .success()
    );
    let system = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(bin.clone()).chain(std::env::split_paths(&system));
    let path = std::env::join_paths(dirs).unwrap().into_string().unwrap();

    super::tests::committed_checkout(&root);
    let beside = dir.path().join("beside");
    fs::create_dir(&beside).unwrap();
    fs::write(beside.join("version"), "go1.27.4").unwrap();
    fs::write(beside.join("env"), "{\"GOOS\":\"linux\"}").unwrap();
    fs::write(beside.join("list"), "pkg").unwrap();

    struct StubRust;
    impl Language for StubRust {
        fn runs(&self, run: &TargetConfig) -> bool {
            matches!(run.kind, RunKind::Rust(_))
        }
        fn runner<'a>(
            &'a self,
            _run: &'a TargetConfig,
            _schedule: crate::contract::Schedule<'a>,
        ) -> Option<Box<dyn crate::contract::Runner + 'a>> {
            None
        }
        fn pass_inputs(
            &self,
            root: &Path,
            _run: &TargetConfig,
            _env: &BTreeMap<String, String>,
            ask: &Ask<'_>,
        ) -> Option<Result<PassInputs, String>> {
            let query = ToolQuery::new(
                "cargo",
                ["metadata", "--format-version", "1", "--no-deps"],
                root.join("rs"),
            );
            Some(ask(&query).map(|out| PassInputs {
                folders: vec![root.join("rs")],
                facts: vec![("cargo".into(), out)],
                ..PassInputs::default()
            }))
        }
    }

    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    let home = Home::fixture(dir.path().join("home"));
    let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
    let env = BTreeMap::from([("PATH".to_owned(), path)]);
    let go = StubGo {
        beside,
        list_override: None,
        module_folder: None,
    };
    let rs = StubRust;
    let languages = Languages::new().with(&go).with(&rs);

    // Prime a verified pass for `go` alone so the next mixed batch has 1 hit (`go`) + 1 miss (`rs`).
    let dir1 = Folder::claim(&dir.path().join("prime")).unwrap();
    let opts1 = loaded.options.clone();
    let mut run1 = Run::new(
        Scope {
            loaded: &loaded,
            scoped: &NONE,
            home: &home,
            project: &project,
            run_id: "prime",
            dir: &dir1,
            languages: &languages,
            shadow: false,
            repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
        },
        Box::new(move || Some(opts1.clone())),
    )
    .unwrap();
    run1.checks = Checks::Drawn;
    let _ = run1.decide_all(&[("go".into(), env.clone())]);
    run1.commands_ran();
    let fin1 = run1.finish(&passing("go"), Ok(()));
    assert!(fin1.notes["go"].why.contains(STORED), "{:?}", fin1.notes);

    // Coordinator batch: record shared metadata, then decide `[go (hit), rs (miss)]`.
    let dir2 = Folder::claim(&dir.path().join("coord")).unwrap();
    let opts2 = loaded.options.clone();
    let mut run2 = Run::new(
        Scope {
            loaded: &loaded,
            scoped: &NONE,
            home: &home,
            project: &project,
            run_id: "coord",
            dir: &dir2,
            languages: &languages,
            shadow: false,
            repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
        },
        Box::new(move || Some(opts2.clone())),
    )
    .unwrap();
    run2.checks = Checks::Drawn;
    run2.record_shared_metadata();
    let decided = run2.decide_all(&[("go".into(), env.clone()), ("rs".into(), env.clone())]);
    assert!(
        decided.reused.contains_key("go"),
        "go must reuse its warm pass"
    );
    assert!(
        !decided.reused.contains_key("rs"),
        "rs must miss so its worker needs coordinator SharedMetadata"
    );
    let exported = run2.shared_metadata();
    assert!(
        !exported.is_empty(),
        "confirming a hit must preserve coordinator SharedMetadata recorded for missed siblings"
    );
    let calls_before_worker = fs::read_to_string(&cargo_calls)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(
        calls_before_worker, 1,
        "coordinator should have called cargo metadata once"
    );

    // Hand the exported metadata to the missed sibling's worker and prove Cargo is not called again.
    let dir3 = Folder::claim(&dir.path().join("worker")).unwrap();
    let opts3 = loaded.options.clone();
    let mut run3 = Run::new(
        Scope {
            loaded: &loaded,
            scoped: &NONE,
            home: &home,
            project: &project,
            run_id: "worker",
            dir: &dir3,
            languages: &languages,
            shadow: false,
            repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
        },
        Box::new(move || Some(opts3.clone())),
    )
    .unwrap();
    run3.checks = Checks::Drawn;
    run3.with_shared_metadata(exported);
    let _ = run3.decide_all(&[("rs".into(), env)]);
    let calls_after_worker = fs::read_to_string(&cargo_calls)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(
        calls_after_worker, calls_before_worker,
        "worker for missed Rust sibling must reuse coordinator SharedMetadata without calling cargo again"
    );
}

#[test]
fn out_of_scope_file_edit_during_run_asks_list_again() {
    let mut checkout = Checkout::new();
    let root = checkout.loaded.root.clone();
    checkout.go.module_folder = Some(root.clone());
    fs::create_dir_all(root.join("other")).unwrap();
    fs::write(root.join("other/lib.go"), "package other\n").unwrap();
    super::tests::committed_checkout(&root);
    let edit_outside_boundary =
        || fs::write(root.join("other/lib.go"), "package other\n// edited\n").unwrap();
    let (ran, why) = checkout.run("first", edit_outside_boundary);
    assert_eq!(
        ran.0, 2,
        "omitted file under the module folder must ask list again instead of reusing: {why}"
    );
}

#[test]
fn ignored_file_under_module_asks_list_again() {
    let checkout = Checkout::new();
    let root = checkout.loaded.root.clone();
    fs::write(root.join(".gitignore"), "*.gen.go\n").unwrap();
    super::tests::committed_checkout(&root);
    let write_ignored = || fs::write(root.join("pkg/extra.gen.go"), "package pkg\n").unwrap();
    let (ran, why) = checkout.run("first", write_ignored);
    assert_eq!(
        ran.0, 2,
        "adding an ignored file under the module must ask list again: {why}"
    );
}

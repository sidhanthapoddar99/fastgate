use super::*;
use crate::contract::{Runner, Schedule};
use crate::language::{Ask, Language, Languages, PassInputs};
use crate::session::{Report, TargetReport};
use crate::verdict::{CaseStatus, Judged, TargetStatus};
use crate::{CaseId, CaseResult, Reported};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::load::{Find, LoadOptions, load};
use fastgate_workspace::config::{Loaded, Run as TargetConfig};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    home: Home,
    project: ProjectId,
    loaded: Loaded,
    env: BTreeMap<String, String>,
}

impl Fixture {
    fn new(extra_env: &[(&str, &str)]) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("repo");
        fs::create_dir_all(root.join("alpha/src")).unwrap();
        fs::write(root.join("alpha/src/lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            "[boundary.suite]\npaths = ['alpha/**']\n\
             [target.alpha]\nboundary = 'suite'\nrunner = 'rust'\npackages = ['alpha']\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(&root)
                .args(args)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let home = Home::fixture(dir.path().join("home"));
        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )))
        .unwrap();
        let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        for &(k, v) in extra_env {
            env.insert(k.to_owned(), v.to_owned());
        }
        Self {
            dir,
            home,
            project,
            loaded,
            env,
        }
    }

    fn claim(&self, name: &str) -> Folder {
        Folder::claim(&self.dir.path().join(name)).unwrap()
    }

    fn run<'a>(&'a self, dir: &'a Folder, languages: &'a Languages<'a>) -> Run<'a> {
        static NONE: BTreeMap<String, TargetConfig> = BTreeMap::new();
        let options = self.loaded.options.clone();
        let reload = Box::new(move || Some(options.clone()));
        let mut run = Run::new(
            super::super::Scope {
                loaded: &self.loaded,
                scoped: &NONE,
                home: &self.home,
                project: &self.project,
                run_id: "handoff-run",
                dir,
                languages,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&self.loaded.root).unwrap(),
            },
            reload,
        )
        .expect("verdict cache run");
        run.checks = super::super::check::Checks::Drawn;
        run
    }

    fn asked(&self) -> Vec<(String, BTreeMap<String, String>)> {
        vec![("alpha".to_owned(), self.env.clone())]
    }
}

#[derive(Default)]
struct CountingLang {
    calls: AtomicUsize,
}

impl Language for CountingLang {
    fn runs(&self, run: &TargetConfig) -> bool {
        matches!(run.kind, fastgate_workspace::config::RunKind::Rust(_))
    }

    fn runner<'a>(
        &'a self,
        _run: &'a TargetConfig,
        _schedule: Schedule<'a>,
    ) -> Option<Box<dyn Runner + 'a>> {
        None
    }

    fn pass_inputs(
        &self,
        root: &Path,
        _run: &TargetConfig,
        _env: &BTreeMap<String, String>,
        _ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Some(Ok(PassInputs {
            folders: vec![root.join("alpha")],
            facts: vec![("stub".into(), "1".into())],
            ..PassInputs::default()
        }))
    }
}

fn passing_report(name: &str) -> Report {
    let mut result = CaseResult::new(CaseId(format!("{name}::ok")), Reported::Passed, None);
    result.retries = Some(0);
    let target = TargetReport {
        cases: vec![Judged {
            case_key: None,
            result,
            status: CaseStatus::Passed,
            why: None,
        }],
        ..TargetReport::unmeasured(
            name,
            TargetStatus::Passed,
            format!("{name}.log").into(),
            "fixture",
        )
    };
    Report {
        no_work: None,
        targets: vec![target],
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

#[test]
fn handoff_round_trips_skips_worker_before_snapshot_and_stores_pass() {
    let fixture = Fixture::new(&[]);
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let decided = coord.decide_all(&fixture.asked());
    assert!(decided.reused.is_empty());
    assert_eq!(coord_lang.calls.load(Ordering::SeqCst), 1);

    let handoff = coord.before_handoff().expect("coordinator exports handoff");
    let bytes = handoff.to_bytes().expect("encode");
    let restored = BeforeHandoff::from_bytes(&bytes).expect("decode");

    let worker_lang = CountingLang::default();
    let worker_langs = Languages::new().with(&worker_lang);
    let worker_dir = fixture.claim("worker");
    let mut worker = fixture.run(&worker_dir, &worker_langs);
    worker.with_before_handoff(restored);
    let worker_decided = worker.decide_all(&fixture.asked());
    assert!(worker_decided.reused.is_empty());
    assert_eq!(
        worker_decided.snapshots.get("alpha"),
        decided.snapshots.get("alpha"),
        "worker handoff must keep the exact coordinator snapshot digest"
    );
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        0,
        "worker with valid handoff must skip its before snapshot"
    );

    let finished = worker.finish(&passing_report("alpha"), Ok(()));
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        1,
        "worker still takes its after snapshot before storing a pass"
    );
    assert!(
        finished.notes["alpha"]
            .why
            .contains("a verified pass was stored"),
        "expected stored pass: {:?}",
        finished.notes["alpha"]
    );

    // A follow-up run must reuse the pass stored by the worker.
    let next_lang = CountingLang::default();
    let next_langs = Languages::new().with(&next_lang);
    let next_dir = fixture.claim("next");
    let mut next = fixture.run(&next_dir, &next_langs);
    let next_decided = next.decide_all(&fixture.asked());
    assert!(
        next_decided.reused.contains_key("alpha"),
        "follow-up run must reuse the pass stored via handoff"
    );
}

#[test]
fn edit_between_coordinator_snapshot_and_worker_start_stores_no_pass() {
    let fixture = Fixture::new(&[]);
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked());
    let bytes = coord
        .before_handoff()
        .expect("coordinator exports handoff")
        .to_bytes()
        .expect("encode");

    // Edit a tracked source file AFTER coordinator snapshot and BEFORE worker starts.
    fs::write(
        fixture.loaded.root.join("alpha/src/lib.rs"),
        "pub fn v() -> i32 { 2 }\n",
    )
    .unwrap();

    let worker_lang = CountingLang::default();
    let worker_langs = Languages::new().with(&worker_lang);
    let worker_dir = fixture.claim("worker");
    let mut worker = fixture.run(&worker_dir, &worker_langs);
    worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
    let _ = worker.decide_all(&fixture.asked());
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        0,
        "worker accepted coordinator before snapshot"
    );

    let finished = worker.finish(&passing_report("alpha"), Ok(()));
    assert!(
        !finished.notes["alpha"]
            .why
            .contains("a verified pass was stored"),
        "edit between coordinator snapshot and worker start must store no pass: {:?}",
        finished.notes["alpha"]
    );

    // Follow-up run must NOT reuse a stale pass.
    let next_lang = CountingLang::default();
    let next_langs = Languages::new().with(&next_lang);
    let next_dir = fixture.claim("next");
    let mut next = fixture.run(&next_dir, &next_langs);
    let next_decided = next.decide_all(&fixture.asked());
    assert!(
        !next_decided.reused.contains_key("alpha"),
        "follow-up run must not reuse after edit between coordinator and worker"
    );
}

#[test]
fn handoff_rejects_wrong_env_tampered_bytes_and_omits_secret_values() {
    const SECRET: &str = "super-secret-handoff-token-987654";
    let fixture = Fixture::new(&[("MY_PRIVATE_TOKEN", SECRET)]);
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked());
    let bytes = coord
        .before_handoff()
        .expect("coordinator exports handoff")
        .to_bytes()
        .expect("encode");

    assert!(
        !bytes
            .windows(SECRET.len())
            .any(|window| window == SECRET.as_bytes()),
        "raw environment values must never appear in serialized handoff bytes"
    );

    let mut tampered = bytes.clone();
    if let Some(last) = tampered.last_mut() {
        *last ^= 0xff;
    }
    assert!(
        BeforeHandoff::from_bytes(&tampered).is_none(),
        "tampered bytes must fail decoding"
    );

    // A worker with a different effective environment must fall back to its own before snapshot.
    let worker_lang = CountingLang::default();
    let worker_langs = Languages::new().with(&worker_lang);
    let worker_dir = fixture.claim("worker");
    let mut worker = fixture.run(&worker_dir, &worker_langs);
    worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
    let mut other_env = fixture.env.clone();
    other_env.insert("MY_PRIVATE_TOKEN".to_owned(), "different-value".to_owned());
    let _ = worker.decide_all(&[("alpha".to_owned(), other_env)]);
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        1,
        "mismatched env must fall back cleanly to taking a fresh before snapshot"
    );
}

#[test]
fn handoff_preserves_computed_warnings_and_test_files_without_duplicating_data_note() {
    let fixture = Fixture::new(&[]);
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked());

    let pending = coord.pending.get_mut("alpha").expect("pending alpha");
    pending
        .before
        .computed
        .insert("scripts/run.sh:4".to_owned());
    pending.before.test_files = Some(vec!["a.test.ts".to_owned(), "b.test.ts".to_owned()]);
    pending.before.data_note = " (data note once)".to_owned();
    if let Some((_, note)) = coord.decisions.get_mut("alpha") {
        note.why.push_str(" (data note once)");
    }

    let bytes = coord
        .before_handoff()
        .expect("coordinator exports handoff")
        .to_bytes()
        .expect("encode");

    let worker_lang = CountingLang::default();
    let worker_langs = Languages::new().with(&worker_lang);
    let worker_dir = fixture.claim("worker");
    let mut worker = fixture.run(&worker_dir, &worker_langs);
    worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
    let _ = worker.decide_all(&fixture.asked());
    assert_eq!(worker_lang.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        worker.test_files("alpha"),
        Some(&["a.test.ts".to_owned(), "b.test.ts".to_owned()][..]),
        "worker must preserve keyed test_files from coordinator handoff"
    );
    assert!(
        worker.wrong.iter().any(
            |d| d.code.id == fastgate_diag::codes::select::COMPUTED_PROGRAM.id
                && d.cause.contains("scripts/run.sh:4")
        ),
        "worker must emit COMPUTED_PROGRAM warning from handoff: {:?}",
        worker.wrong
    );
    let why = &worker.decisions["alpha"].1.why;
    assert_eq!(
        why.matches("(data note once)").count(),
        1,
        "data_note must not be appended twice: {why}"
    );
}

#[test]
fn s1_go_env_fact_is_never_exported_in_before_handoff() {
    const SENTINEL: &str = "https://user:s3cr3t-goproxy-sentinel@proxy.internal";
    let fixture = Fixture::new(&[]);
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked());

    let pending = coord.pending.get_mut("alpha").expect("pending alpha");
    let mut facts = pending.before.facts().to_vec();
    facts.push(("go env".to_owned(), format!("GOPROXY={SENTINEL}\nGOWORK=")));
    pending.before = Snapshot::new(
        pending.before.warning.clone(),
        Arc::clone(&pending.before.files),
        fastgate_cache::declared::RunInputs::from_handoff(
            pending
                .before
                .inputs()
                .to_handoff(&pending.before.files, "alpha", BeforeHandoff::MAX_BYTES)
                .unwrap(),
            &pending.before.files,
            None,
            "alpha",
            &coord.place,
            &coord.loaded.project,
            until(),
        )
        .unwrap(),
        facts,
        Outputs::from_handoff(
            pending.before.outputs.to_handoff(),
            pending.before.files.root(),
            Path::new(&coord.place.repo.prefix),
            &coord.place.exclude,
            &coord.loaded.root,
        )
        .unwrap(),
    );

    if let Some(handoff) = coord.before_handoff()
        && let Some(bytes) = handoff.to_bytes()
    {
        assert!(
            !bytes
                .windows(SENTINEL.len())
                .any(|w| w == SENTINEL.as_bytes()),
            "raw go env credentials must never appear in .before-handoff.bin"
        );
    }
}

#[test]
fn s4_shared_widened_checkout_is_encoded_once_and_cap_falls_back_cleanly() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join("extra")).unwrap();
    for i in 0..20 {
        fs::write(
            root.join(format!("extra/file_{i:02}.txt")),
            format!("payload-{i}-{}", "x".repeat(100)),
        )
        .unwrap();
    }
    for t in ["t1", "t2", "t3", "t4"] {
        fs::create_dir_all(root.join(t)).unwrap();
        fs::write(root.join(format!("{t}/run.sh")), "#!/bin/sh\n$CMD\n").unwrap();
    }
    let config = "\
[boundary.b1]\npaths = ['t1/**']\n\
[boundary.b2]\npaths = ['t2/**']\n\
[boundary.b3]\npaths = ['t3/**']\n\
[boundary.b4]\npaths = ['t4/**']\n\
[boundary.b_extra]\npaths = ['extra/**']\n\
[target.t1]\nboundary = 'b1'\nrunner = 'command'\ncommand = ['sh', 't1/run.sh']\n\
[target.t2]\nboundary = 'b2'\nrunner = 'command'\ncommand = ['sh', 't2/run.sh']\n\
[target.t3]\nboundary = 'b3'\nrunner = 'command'\ncommand = ['sh', 't3/run.sh']\n\
[target.t4]\nboundary = 'b4'\nrunner = 'command'\ncommand = ['sh', 't4/run.sh']\n\
[target.extra]\nboundary = 'b_extra'\nrunner = 'command'\ncommand = ['true']\n";
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);

    let home = Home::fixture(dir.path().join("home"));
    let loaded = load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let langs = Languages::new();
    let options = loaded.options.clone();
    let make_run = |name: &str| {
        let dir_claim = Folder::claim(&dir.path().join(name)).unwrap();
        (dir_claim, options.clone())
    };
    let (coord_dir, opts) = make_run("coord");
    let mut coord = Run::new(
        super::super::Scope {
            loaded: &loaded,
            scoped: &NONE_EMPTY,
            home: &home,
            project: &project,
            run_id: "s4-coord",
            dir: &coord_dir,
            languages: &langs,
            shadow: false,
            repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
        },
        Box::new(move || Some(opts.clone())),
    )
    .unwrap();
    coord.checks = super::super::check::Checks::Drawn;
    let asked: Vec<(String, BTreeMap<String, String>)> = ["t1", "t2", "t3", "t4"]
        .into_iter()
        .map(|t| (t.to_owned(), env.clone()))
        .collect();
    let _ = coord.decide_all(&asked);
    let handoff = coord.before_handoff().expect("exports handoff");
    assert!(
        !handoff.checkout_wide_bin.is_empty(),
        "computed targets must share one bundle-level widened checkout look"
    );
    let bytes = handoff.to_bytes().expect("fits under default cap");
    assert!(
        handoff.to_bytes_bounded(bytes.len() - 1).is_none(),
        "exceeding the byte cap must return None before writing"
    );

    let subset = coord.before_handoff_for(|name| name == "t2").unwrap();
    assert_eq!(subset.bundle.entries.len(), 1);
    assert_eq!(subset.bundle.entries[0].target, "t2");

    // Early termination: a small budget stops exporting before visiting all 4 targets.
    let mut visited = 0usize;
    let tight_budget = handoff.files_bin.len() + handoff.checkout_wide_bin.len() + 64;
    assert!(
        coord
            .before_handoff_with_budget(tight_budget, |_| {
                visited += 1;
                true
            })
            .is_none(),
        "tight budget must fail fast"
    );
    assert!(
        visited < 4,
        "budget check must stop early instead of encoding all 4 targets (visited={visited})"
    );

    // Round-trip into a worker for t1 succeeds cleanly.
    let (worker_dir, opts2) = make_run("worker");
    let mut worker = Run::new(
        super::super::Scope {
            loaded: &loaded,
            scoped: &NONE_EMPTY,
            home: &home,
            project: &project,
            run_id: "s4-worker",
            dir: &worker_dir,
            languages: &langs,
            shadow: false,
            repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
        },
        Box::new(move || Some(opts2.clone())),
    )
    .unwrap();
    worker.checks = super::super::check::Checks::Drawn;
    worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
    let decided = worker.decide_all(&[("t1".to_owned(), env)]);
    assert!(decided.snapshots.contains_key("t1"));
}

#[cfg(all(test, unix))]
mod manager_handoff {
    use super::*;

    use crate::verdict_cache::{Scope, check::Checks, decide::Decided};

    #[test]
    fn r2_warm_confirmation_reasks_version_manager_between_looks() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("repo");
        let rbenv_root = dir.path().join(".rbenv");
        let shims = rbenv_root.join("shims");
        let rbenv_bin = rbenv_root.join("bin");
        let installs = dir.path().join("installs");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&shims).unwrap();
        fs::create_dir_all(&rbenv_bin).unwrap();
        fs::create_dir_all(&installs).unwrap();
        fs::write(root.join("a.txt"), "ok\n").unwrap();

        let perm = fs::metadata(std::env::current_exe().unwrap())
            .unwrap()
            .permissions();
        let write_exe = |path: &Path, body: &str| {
            fs::write(path, body).unwrap();
            fs::set_permissions(path, perm.clone()).unwrap();
        };
        let ruby_a = installs.join("ruby-a");
        let ruby_b = installs.join("ruby-b");
        write_exe(&ruby_a, "#!/bin/sh\nexit 0\n");
        write_exe(&ruby_b, "#!/bin/sh\nexit 1\n");
        write_exe(&shims.join("ruby"), "#!/bin/sh\nexit 0\n");

        let global_file = rbenv_root.join("version");
        fs::write(&global_file, format!("{}\n", ruby_a.display())).unwrap();
        write_exe(
            &rbenv_bin.join("rbenv"),
            &format!(
                "#!/bin/sh\nIFS= read -r line < '{}'\nprintf '%s\\n' \"$line\"\n",
                global_file.display()
            ),
        );

        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            "[boundary.b1]\npaths = ['a.txt']\n\
         [target.t1]\nboundary = 'b1'\nrunner = 'command'\ncommand = ['ruby']\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .env("GIT_AUTHOR_NAME", "test")
                    .env("GIT_AUTHOR_EMAIL", "test@example.com")
                    .env("GIT_COMMITTER_NAME", "test")
                    .env("GIT_COMMITTER_EMAIL", "test@example.com")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let home = Home::fixture(dir.path().join("home"));
        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )))
        .unwrap();
        let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let base_path = env.get("PATH").cloned().unwrap_or_default();
        env.insert(
            "PATH".into(),
            format!("{}:{}:{base_path}", shims.display(), rbenv_bin.display()),
        );
        let langs = Languages::new();
        let options = loaded.options.clone();
        let asked = vec![("t1".to_owned(), env)];

        // Run 1: store a real pass under ruby-a.
        let d1 = Folder::claim(&dir.path().join("run1")).unwrap();
        let opts1 = options.clone();
        let mut run1 = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "r2-1",
                dir: &d1,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(opts1.clone())),
        )
        .unwrap();
        run1.checks = Checks::Drawn;
        let _ = run1.decide_all(&asked);
        let finished = run1.finish(&passing_report("t1"), Ok(()));
        assert!(
            finished.notes["t1"]
                .why
                .contains("a verified pass was stored"),
            "run 1 must store a pass under ruby-a: {:?}",
            finished.notes["t1"]
        );

        // Run 2: switch rbenv version from ruby-a to ruby-b between first look and confirmation.
        let d2 = Folder::claim(&dir.path().join("run2")).unwrap();
        let opts2 = options.clone();
        let mut run2 = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "r2-2",
                dir: &d2,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(opts2.clone())),
        )
        .unwrap();
        run2.checks = Checks::Drawn;
        let decided = run2.decide_all_with(&asked, || {
            fs::write(&global_file, format!("{}\n", ruby_b.display())).unwrap();
        });
        assert!(
            decided.reused.is_empty(),
            "warm confirmation must re-ask version manager between looks and refuse reuse: {:?}",
            decided.reused.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn r1_compiled_mise_winner_switch_with_old_binary_intact_stores_no_pass_and_never_reuses() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("repo");
        let bin = dir.path().join("bin");
        let shims = dir.path().join("shims");
        let installs = dir.path().join("installs");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&shims).unwrap();
        fs::create_dir_all(&installs).unwrap();
        fs::write(root.join("a.txt"), "ok\n").unwrap();

        let perm = fs::metadata(std::env::current_exe().unwrap())
            .unwrap()
            .permissions();
        let write_exe = |path: &Path, body: &str| {
            fs::write(path, body).unwrap();
            fs::set_permissions(path, perm.clone()).unwrap();
        };
        let node_a = installs.join("node-20.1.0");
        let node_b = installs.join("node-20.2.0");
        write_exe(&node_a, "#!/bin/sh\nexit 1\n");
        write_exe(&node_b, "#!/bin/sh\nexit 0\n");

        // Compile a real (non-script) fake `mise` binary that reads a sibling state file (`winner`)
        // not covered by `mise.toml` stamps, modelling prefix resolution or an adjacent lockfile.
        let winner = dir.path().join("winner");
        let calls_log = dir.path().join("mise-calls.log");
        fs::write(&winner, format!("{}\n", node_a.display())).unwrap();
        let mise_src = dir.path().join("fake_mise.rs");
        fs::write(
        &mise_src,
        format!(
            "use std::io::Write;\n\
             fn main() {{\n\
                 let mut f = std::fs::OpenOptions::new().create(true).append(true).open({:?}).unwrap();\n\
                 writeln!(f, \"call\").unwrap();\n\
                 print!(\"{{}}\", std::fs::read_to_string({:?}).unwrap());\n\
             }}\n",
            calls_log, winner
        ),
    )
    .unwrap();
        let mise_bin = bin.join("mise");
        assert!(
            Command::new("rustc")
                .args(["-C", "opt-level=0", "-o"])
                .arg(&mise_bin)
                .arg(&mise_src)
                .status()
                .expect("compile fake mise")
                .success()
        );
        fastgate_base::fs::link::symlink(&mise_bin, &shims.join("node")).unwrap();

        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            "[boundary.b1]\npaths = ['a.txt']\n\
         [target.t1]\nboundary = 'b1'\nrunner = 'command'\ncommand = ['node']\n\
         [target.t2]\nboundary = 'b1'\nrunner = 'command'\ncommand = ['node']\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .env("GIT_AUTHOR_NAME", "test")
                    .env("GIT_AUTHOR_EMAIL", "test@example.com")
                    .env("GIT_COMMITTER_NAME", "test")
                    .env("GIT_COMMITTER_EMAIL", "test@example.com")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let home = Home::fixture(dir.path().join("home"));
        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )))
        .unwrap();
        let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let base_path = env.get("PATH").cloned().unwrap_or_default();
        env.insert(
            "PATH".into(),
            format!("{}:{}:{base_path}", shims.display(), bin.display()),
        );
        let langs = Languages::new();
        let options = loaded.options.clone();
        let asked_both = vec![
            ("t1".to_owned(), env.clone()),
            ("t2".to_owned(), env.clone()),
        ];

        // Phase 1: coordinator snapshots t1 & t2 under node-20.1.0 (deduplicates within phase,
        // exports no shared metadata answer for mise, and attaches a keyed ManagerCheck to
        // before-handoff so workers verify mise fresh before accepting the checkout look).
        let d1 = Folder::claim(&dir.path().join("run1")).unwrap();
        let opts1 = options.clone();
        let mut run1 = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "r1-1",
                dir: &d1,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(opts1.clone())),
        )
        .unwrap();
        run1.checks = Checks::Drawn;
        run1.record_shared_metadata();
        let _ = run1.decide_all(&asked_both);
        assert_eq!(
            fs::read_to_string(&calls_log).unwrap().lines().count(),
            1,
            "two targets in the same phase must deduplicate mise which to a single probe"
        );
        let handoff = run1
            .before_handoff()
            .expect("before_handoff carries manager verification checks");
        let handoff_bytes = handoff.to_bytes().expect("encode");
        assert!(
            run1.shared_metadata().is_empty(),
            "mise which must never be exported in shared metadata"
        );

        // Imported path 1: if mise switches from A to B (keeping A intact) before the worker imports
        // the handoff, the worker verifies mise fresh, rejects the handoff, and never accepts A.
        fs::write(&winner, format!("{}\n", node_b.display())).unwrap();
        let dw1 = Folder::claim(&dir.path().join("worker-switched-before")).unwrap();
        let optsw1 = options.clone();
        let mut worker1 = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "r1-w1",
                dir: &dw1,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(optsw1.clone())),
        )
        .unwrap();
        worker1.checks = Checks::Drawn;
        worker1.with_before_handoff(BeforeHandoff::from_bytes(&handoff_bytes).expect("decode"));
        let mut decided_w1 = Decided::default();
        assert!(
            !worker1.try_apply_handoff(&[("t1".to_owned(), env.clone())], &mut decided_w1),
            "worker must reject handoff when mise switched from A to B before worker start"
        );

        // Imported path 2: when mise still returns A at worker start, worker verifies A fresh, then
        // switches to B during the run (A still intact) -> post-run asks mise fresh and stores no pass.
        fs::write(&winner, format!("{}\n", node_a.display())).unwrap();
        let dw2 = Folder::claim(&dir.path().join("worker-switched-during")).unwrap();
        let optsw2 = options.clone();
        let mut worker2 = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "r1-w2",
                dir: &dw2,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(optsw2.clone())),
        )
        .unwrap();
        worker2.checks = Checks::Drawn;
        worker2.with_before_handoff(BeforeHandoff::from_bytes(&handoff_bytes).expect("decode"));
        let _ = worker2.decide_all(&[("t1".to_owned(), env.clone())]);
        fs::write(&winner, format!("{}\n", node_b.display())).unwrap();
        let finished_w2 = worker2.finish(&passing_report("t1"), Ok(()));
        assert!(
            !finished_w2.notes["t1"]
                .why
                .contains("a verified pass was stored"),
            "imported worker must re-ask mise post-run and store no pass when winner changed to B: {:?}",
            finished_w2.notes["t1"]
        );

        // Local path: switch mise's winner from A to B while keeping A installed and unchanged,
        // then finish run1 with a passing report -> post-run asks mise fresh and stores no pass.
        let finished = run1.finish(&passing_report("t1"), Ok(()));
        assert!(
            !finished.notes["t1"]
                .why
                .contains("a verified pass was stored"),
            "switching mise's winner mid-run with A intact must store no pass: {:?}",
            finished.notes["t1"]
        );

        // Switch back to node-20.1.0: no stored pass may be reused.
        fs::write(&winner, format!("{}\n", node_a.display())).unwrap();
        let d2 = Folder::claim(&dir.path().join("run2")).unwrap();
        let opts2 = options.clone();
        let mut run2 = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "r1-2",
                dir: &d2,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(opts2.clone())),
        )
        .unwrap();
        run2.checks = Checks::Drawn;
        let decided = run2.decide_all(&[("t1".to_owned(), env)]);
        assert!(
            decided.reused.is_empty(),
            "returning to A after a B pass must never reuse: {:?}",
            decided.reused.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn u2_worker_verifies_only_its_own_directory_manager_checks() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("repo");
        let pkg_a = root.join("pkg-a");
        let pkg_b = root.join("pkg-b");
        let bin = dir.path().join("bin");
        let shims = dir.path().join("shims");
        let installs = dir.path().join("installs");
        for p in [&pkg_a, &pkg_b, &bin, &shims, &installs] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(pkg_a.join("a.txt"), "a\n").unwrap();
        fs::write(pkg_b.join("b.txt"), "b\n").unwrap();

        let perm = fs::metadata(std::env::current_exe().unwrap())
            .unwrap()
            .permissions();
        let write_exe = |path: &Path, body: &str| {
            fs::write(path, body).unwrap();
            fs::set_permissions(path, perm.clone()).unwrap();
        };
        let node_a = installs.join("node-a");
        let node_b = installs.join("node-b");
        write_exe(&node_a, "#!/bin/sh\nexit 0\n");
        write_exe(&node_b, "#!/bin/sh\nexit 0\n");

        // Fake mise records its cwd on every invocation and reads `<cwd>/../winner-<dir>`.
        let calls_log = dir.path().join("cwd-calls.log");
        let winner_a = dir.path().join("winner-pkg-a");
        let winner_b = dir.path().join("winner-pkg-b");
        fs::write(&winner_a, format!("{}\n", node_a.display())).unwrap();
        fs::write(&winner_b, format!("{}\n", node_a.display())).unwrap();
        let mise_src = dir.path().join("fake_mise_cwd.rs");
        fs::write(
            &mise_src,
            format!(
                "use std::io::Write;\n\
                 fn main() {{\n\
                     let cwd = std::env::current_dir().unwrap();\n\
                     let name = cwd.file_name().unwrap().to_string_lossy().into_owned();\n\
                     let mut f = std::fs::OpenOptions::new().create(true).append(true).open({:?}).unwrap();\n\
                     writeln!(f, \"{{name}}\").unwrap();\n\
                     let w = std::path::Path::new({:?}).join(format!(\"winner-{{name}}\"));\n\
                     print!(\"{{}}\", std::fs::read_to_string(w).unwrap());\n\
                 }}\n",
                calls_log,
                dir.path()
            ),
        )
        .unwrap();
        let mise_bin = bin.join("mise");
        assert!(
            Command::new("rustc")
                .args(["-C", "opt-level=0", "-o"])
                .arg(&mise_bin)
                .arg(&mise_src)
                .status()
                .expect("compile fake mise")
                .success()
        );
        fastgate_base::fs::link::symlink(&mise_bin, &shims.join("node")).unwrap();

        fastgate_workspace::config::migrate::write_test_project(
            root.join("fastgate.toml"),
            "[boundary.ba]\npaths = ['pkg-a/**']\n\
             [boundary.bb]\npaths = ['pkg-b/**']\n\
             [target.ta]\nboundary = 'ba'\nrunner = 'command'\ncwd = 'pkg-a'\ncommand = ['node']\n\
             [target.tb]\nboundary = 'bb'\nrunner = 'command'\ncwd = 'pkg-b'\ncommand = ['node']\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .env("GIT_AUTHOR_NAME", "test")
                    .env("GIT_AUTHOR_EMAIL", "test@example.com")
                    .env("GIT_COMMITTER_NAME", "test")
                    .env("GIT_COMMITTER_EMAIL", "test@example.com")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let home = Home::fixture(dir.path().join("home"));
        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )))
        .unwrap();
        let project = ProjectId::from_git_common_dir(&loaded.root.join(".git"));
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let base_path = env.get("PATH").cloned().unwrap_or_default();
        env.insert(
            "PATH".into(),
            format!("{}:{}:{base_path}", shims.display(), bin.display()),
        );
        let langs = Languages::new();
        let options = loaded.options.clone();

        let d1 = Folder::claim(&dir.path().join("coord")).unwrap();
        let opts1 = options.clone();
        let mut coord = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "u2-coord",
                dir: &d1,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(opts1.clone())),
        )
        .unwrap();
        coord.checks = Checks::Drawn;
        coord.record_shared_metadata();
        let _ = coord.decide_all(&[
            ("ta".to_owned(), env.clone()),
            ("tb".to_owned(), env.clone()),
        ]);
        let bytes = coord
            .before_handoff()
            .expect("exports handoff")
            .to_bytes()
            .expect("encode");

        // Switch only pkg-b's selection and clear the log: a worker for `ta` must verify only
        // `pkg-a` (1 call, not 2) and must still accept its own handoff.
        fs::write(&winner_b, format!("{}\n", node_b.display())).unwrap();
        fs::write(&calls_log, "").unwrap();

        let dw = Folder::claim(&dir.path().join("worker-ta")).unwrap();
        let optsw = options.clone();
        let mut worker = Run::new(
            Scope {
                loaded: &loaded,
                scoped: &NONE_EMPTY,
                home: &home,
                project: &project,
                run_id: "u2-worker",
                dir: &dw,
                languages: &langs,
                shadow: false,
                repo: fastgate_workspace::git::Repo::open(&loaded.root).unwrap(),
            },
            Box::new(move || Some(optsw.clone())),
        )
        .unwrap();
        worker.checks = Checks::Drawn;
        worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
        let mut decided = Decided::default();
        assert!(
            worker.try_apply_handoff(&[("ta".to_owned(), env)], &mut decided),
            "unrelated switch in pkg-b must not discard ta's valid handoff"
        );
        let calls: Vec<String> = fs::read_to_string(&calls_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            calls,
            vec!["pkg-a".to_owned()],
            "worker for ta must verify only pkg-a's manager check, not pkg-b's"
        );
    }
}

static NONE_EMPTY: BTreeMap<String, TargetConfig> = BTreeMap::new();

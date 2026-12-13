//! Parallel decision invariants: editing a file between looks refuses only its readers,
//! multi-target parallel decisions match a single-threaded decision in every result and note,
//! many targets sharing one language tool query run it once, and a panicking snapshot worker never
//! turns into a reused pass.

use super::{Mode, Run, Scope};
use crate::contract::{Runner, Schedule};
use crate::folder::Folder;
use crate::language::{Language, Languages, PassInputs, ToolQuery};
use crate::session::{Report, ReusedPass, TargetReport};
use crate::{CaseId, CaseResult, CaseStatus, Reported, TargetStatus};
use fastgate_cache::ordinary::{SampleRate, VerdictState};
use fastgate_store::{Home, Located, ProjectId, Source};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, Run as TargetConfig, RunKind, load};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn git(root: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default());
    assert!(command.status().unwrap().success());
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&src, &dst);
        } else {
            fs::copy(&src, &dst).unwrap();
        }
    }
}

fn open_home(dir: &Path) -> Home {
    let located = Located {
        path: dir.to_path_buf(),
        source: Source::Variable,
    };
    Home::open(&located).unwrap()
}

fn stub_cargo_env(dir: &Path) -> BTreeMap<String, String> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let cargo = bin.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    fs::copy(std::env::current_exe().unwrap(), &cargo).unwrap();
    let base = std::env::var_os("PATH").unwrap_or_default();
    let mut entries = vec![bin];
    entries.extend(std::env::split_paths(&base));
    let path = std::env::join_paths(entries)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), path);
    env
}

fn passing_report(names: &[&str]) -> Report {
    let targets = names
        .iter()
        .map(|name| {
            let mut result = CaseResult::new(CaseId(format!("{name}::ok")), Reported::Passed, None);
            result.retries = Some(0);
            TargetReport {
                name: (*name).to_owned(),
                status: TargetStatus::Passed,
                cases: vec![crate::verdict::Judged {
                    case_key: None,
                    result,
                    status: CaseStatus::Passed,
                    why: None,
                }],
                reused: None,
                skipped: 0,
                diagnostics: Vec::new(),
                filter_missed: false,
                tool: None,
                filterable: false,
                wall: Duration::from_millis(1),
                peak_bytes: None,
                build_placement: crate::placement::Placement::Disk("fixture".into()),
                writes: Err("fixture"),
                peak_scope: "none",
                busy: None,
                log: format!("{name}.log").into(),
                parts: Vec::new(),
                stale_guard: None,
                compiled_inputs: None,
                build_mode: None,
                shared_build: None,
                binaries: Vec::new(),
                phases: Default::default(),
            }
        })
        .collect();
    Report {
        no_work: None,
        targets,
        filter: None,
        steps: Vec::new(),
        width: 1,
        queue: "none".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    }
}

fn note_tuple(
    note: &fastgate_cache::ordinary::VerdictNote,
) -> (u8, String, Vec<String>, Option<String>, Option<String>) {
    let state = match note.state {
        VerdictState::Fresh => 0,
        VerdictState::Reused => 1,
        VerdictState::Sampled => 2,
    };
    (
        state,
        note.why.clone(),
        note.changed.clone(),
        note.changed_environment.describe(),
        note.origin.clone(),
    )
}

fn project_id(root: &Path) -> ProjectId {
    ProjectId::from_git_common_dir(&root.join(".git"))
}

fn claim_dir(path: &Path) -> Folder {
    Folder::claim(path).unwrap()
}

fn make_run<'a>(
    loaded: &'a Loaded,
    home: &'a Home,
    project: &'a ProjectId,
    dir: &'a Folder,
    languages: &'a Languages<'a>,
) -> Run<'a> {
    let options = loaded.options.clone();
    let mut run = Run::new(
        Scope {
            loaded,
            home,
            project,
            run_id: "test-run",
            dir,
            languages,
            mode: Mode::Rust,
            shadow: false,
        },
        Box::new(move || Some(options.clone())),
    )
    .expect("verdict cache run");
    run.sample = SampleRate::NEVER;
    run
}

fn prime_targets(
    loaded: &Loaded,
    home: &Home,
    project: &ProjectId,
    prime_dir: &Path,
    languages: &Languages<'_>,
    names: &[&str],
    env: &BTreeMap<String, String>,
) {
    let dir = claim_dir(prime_dir);
    let mut run = make_run(loaded, home, project, &dir, languages);
    let asked: Vec<_> = names
        .iter()
        .map(|name| ((*name).to_owned(), env.clone()))
        .collect();
    let decided = run.decide_all(&asked);
    assert!(
        decided.reused.is_empty(),
        "priming run should not reuse anything"
    );
    let finished = run.finish(&passing_report(names), Ok(()));
    for name in names {
        let note = &finished.notes[*name];
        assert!(
            note.why.contains("a verified pass was stored"),
            "target `{name}` failed to store pass: {}",
            note.why
        );
    }
}

/// Test language returning each target's package folder (`root/<pkg>`) as its derived folder,
/// optionally panicking on a chosen `(pkg, call_index)` to test worker panic safety.
struct StubRust {
    panic_pkg: Option<String>,
    panic_on_call: usize,
    calls: AtomicUsize,
}

impl StubRust {
    fn clean() -> Self {
        Self {
            panic_pkg: None,
            panic_on_call: 0,
            calls: AtomicUsize::new(0),
        }
    }
}

impl Language for StubRust {
    fn runs(&self, run: &TargetConfig) -> bool {
        matches!(run.kind, RunKind::Rust(_))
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
        run: &TargetConfig,
        _env: &BTreeMap<String, String>,
        _ask: &mut dyn FnMut(&ToolQuery) -> Result<String, String>,
    ) -> Option<Result<PassInputs, String>> {
        let RunKind::Rust(rust) = &run.kind else {
            return None;
        };
        let pkg = rust.build.packages.first()?;
        if self.panic_pkg.as_deref() == Some(pkg.as_str()) {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == self.panic_on_call {
                panic!("simulated snapshot worker panic");
            }
        }
        Some(Ok(PassInputs {
            folders: vec![root.join(pkg)],
            files: Vec::new(),
            facts: vec![("rustc".into(), "rustc 1.100.1".into())],
        }))
    }
}

#[test]
fn file_edited_between_looks_refuses_only_its_readers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();
    let config = r#"
[target.a]
runner = "rust"
packages = ["a"]
cache-inputs = "declared"
reads = ["ab.txt"]

[target.b]
runner = "rust"
packages = ["b"]
cache-inputs = "declared"
reads = ["ab.txt"]

[target.c]
runner = "rust"
packages = ["c"]
cache-inputs = "declared"
reads = ["cd.txt"]

[target.d]
runner = "rust"
packages = ["d"]
cache-inputs = "declared"
reads = ["cd.txt"]
"#;
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    for pkg in ["a", "b", "c", "d"] {
        fs::create_dir(root.join(pkg)).unwrap();
        fs::write(root.join(pkg).join("lib.rs"), format!("// {pkg}\n")).unwrap();
    }
    fs::write(root.join("ab.txt"), "before\n").unwrap();
    fs::write(root.join("cd.txt"), "stable\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "--", "."]);

    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let home = open_home(&dir.path().join("home"));
    let project = project_id(&loaded.root);
    let lang = StubRust::clean();
    let languages = Languages::new().with(&lang);
    let env = stub_cargo_env(dir.path());
    let names = ["a", "b", "c", "d"];
    prime_targets(
        &loaded,
        &home,
        &project,
        &dir.path().join("prime"),
        &languages,
        &names,
        &env,
    );

    let run_dir = claim_dir(&dir.path().join("check"));
    let mut run = make_run(&loaded, &home, &project, &run_dir, &languages);
    let asked: Vec<_> = names
        .iter()
        .map(|name| ((*name).to_owned(), env.clone()))
        .collect();
    let decided = run.decide_all_with(&asked, || {
        fs::write(root.join("ab.txt"), "edited between looks\n").unwrap();
    });

    let reused: BTreeSet<&str> = decided.reused.keys().map(String::as_str).collect();
    assert_eq!(reused, BTreeSet::from(["c", "d"]));
    let notes = run.decisions;
    assert!(notes["a"].1.state == VerdictState::Fresh);
    assert!(notes["b"].1.state == VerdictState::Fresh);
    assert!(notes["c"].1.state == VerdictState::Reused);
    assert!(notes["d"].1.state == VerdictState::Reused);
}

#[test]
fn parallel_decision_matches_single_thread_results_and_notes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();
    let mut config = String::new();
    let names: Vec<String> = (0..12).map(|i| format!("t{i:02}")).collect();
    for name in &names {
        config.push_str(&format!(
            "[target.{name}]\nrunner = \"rust\"\npackages = [\"{name}\"]\n\
             cache-inputs = \"declared\"\nreads = [\"shared.txt\"]\n\n"
        ));
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("lib.rs"), format!("// {name}\n")).unwrap();
    }
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    fs::write(root.join("shared.txt"), "shared\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "--", "."]);

    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let home_seed = dir.path().join("home-seed");
    let home = open_home(&home_seed);
    let project = project_id(&loaded.root);
    let lang = StubRust::clean();
    let languages = Languages::new().with(&lang);
    let env = stub_cargo_env(dir.path());

    // Prime targets 0..8; leave 8..12 unprimed (misses).
    let primed: Vec<&str> = names[..8].iter().map(String::as_str).collect();
    prime_targets(
        &loaded,
        &home,
        &project,
        &dir.path().join("prime"),
        &languages,
        &primed,
        &env,
    );
    // Edit 6 and 7 so they produce miss notes with change diffs, while 0..6 hit.
    fs::write(root.join("t06/lib.rs"), "// changed 6\n").unwrap();
    fs::write(root.join("t07/lib.rs"), "// changed 7\n").unwrap();

    let home_serial_dir = dir.path().join("home-serial");
    let home_parallel_dir = dir.path().join("home-parallel");
    copy_dir(&home_seed, &home_serial_dir);
    copy_dir(&home_seed, &home_parallel_dir);
    let home_serial = open_home(&home_serial_dir);
    let home_parallel = open_home(&home_parallel_dir);

    let asked: Vec<_> = names
        .iter()
        .map(|name| (name.clone(), env.clone()))
        .collect();

    let run_dir_s = claim_dir(&dir.path().join("run-serial"));
    let mut serial = make_run(&loaded, &home_serial, &project, &run_dir_s, &languages);
    serial.snapshot_threads = Some(1);
    let decided_s = serial.decide_all(&asked);
    let notes_s: BTreeMap<_, _> = serial
        .decisions
        .into_iter()
        .map(|(k, (_, note))| (k, note_tuple(&note)))
        .collect();

    let run_dir_p = claim_dir(&dir.path().join("run-parallel"));
    let mut parallel = make_run(&loaded, &home_parallel, &project, &run_dir_p, &languages);
    parallel.snapshot_threads = Some(8);
    let decided_p = parallel.decide_all(&asked);
    let notes_p: BTreeMap<_, _> = parallel
        .decisions
        .into_iter()
        .map(|(k, (_, note))| (k, note_tuple(&note)))
        .collect();

    let reused_of = |map: &BTreeMap<String, (ReusedPass, usize)>| -> BTreeMap<_, _> {
        map.iter()
            .map(|(k, (pass, skipped))| (k.clone(), (pass.origin.clone(), pass.passed, *skipped)))
            .collect()
    };
    assert_eq!(decided_p.reused.len(), 6);
    assert_eq!(reused_of(&decided_p.reused), reused_of(&decided_s.reused));
    assert_eq!(decided_p.sampled, decided_s.sampled);
    assert_eq!(decided_p.snapshots, decided_s.snapshots);
    assert_eq!(notes_p, notes_s);
}

#[test]
fn a_panicking_snapshot_worker_never_becomes_a_reused_pass() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();
    let mut config = String::new();
    let names: Vec<String> = (0..6).map(|i| format!("r{i}")).collect();
    for name in &names {
        config.push_str(&format!(
            "[target.{name}]\nrunner = \"rust\"\npackages = [\"{name}\"]\ncache-inputs = \"declared\"\n\n"
        ));
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("lib.rs"), format!("// {name}\n")).unwrap();
    }
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "--", "."]);

    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let home = open_home(&dir.path().join("home"));
    let project = project_id(&loaded.root);
    let env = stub_cargo_env(dir.path());

    // Prime all 6 targets cleanly without panicking.
    let clean_lang = StubRust::clean();
    let clean_langs = Languages::new().with(&clean_lang);
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    prime_targets(
        &loaded,
        &home,
        &project,
        &dir.path().join("prime"),
        &clean_langs,
        &name_refs,
        &env,
    );

    let asked: Vec<_> = names
        .iter()
        .map(|name| (name.clone(), env.clone()))
        .collect();

    // Panic during the second look (confirm_all) for r2: it matched look 1, so a panic on look 2
    // must refuse reuse rather than letting r2 slip through.
    let panic_on_confirm = StubRust {
        panic_pkg: Some("r2".into()),
        panic_on_call: 2,
        calls: AtomicUsize::new(0),
    };
    let langs = Languages::new().with(&panic_on_confirm);
    let run_dir = claim_dir(&dir.path().join("panic-confirm"));
    let mut run = make_run(&loaded, &home, &project, &run_dir, &langs);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&asked);

    assert!(
        !decided.reused.contains_key("r2"),
        "a target whose confirm snapshot panicked must never be reused"
    );
    assert!(run.decisions["r2"].1.state == VerdictState::Fresh);
    assert_eq!(decided.reused.len(), 5);
}

#[test]
fn many_targets_sharing_one_tool_query_run_the_tool_once() {
    struct SharedQueryLanguage;

    impl Language for SharedQueryLanguage {
        fn runs(&self, run: &TargetConfig) -> bool {
            matches!(run.kind, RunKind::Rust(_))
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
            run: &TargetConfig,
            _env: &BTreeMap<String, String>,
            ask: &mut dyn FnMut(&ToolQuery) -> Result<String, String>,
        ) -> Option<Result<PassInputs, String>> {
            let RunKind::Rust(rust) = &run.kind else {
                return None;
            };
            let pkg = rust.build.packages.first()?;
            let answer = ask(&ToolQuery {
                program: "git".into(),
                args: vec!["--version".into()],
                cwd: root.to_path_buf(),
            });
            Some(answer.map(|version| PassInputs {
                folders: vec![root.join(pkg)],
                files: Vec::new(),
                facts: vec![("rustc".into(), version)],
            }))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();

    let mut config = String::new();
    let names: Vec<String> = (0..8).map(|i| format!("r{i}")).collect();
    for name in &names {
        config.push_str(&format!(
            "[target.{name}]\nrunner = \"rust\"\npackages = [\"{name}\"]\ncache-inputs = \"declared\"\n\n"
        ));
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("lib.rs"), format!("// {name}\n")).unwrap();
    }
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "--", "."]);

    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let home = open_home(&dir.path().join("home"));
    let project = project_id(&loaded.root);
    let lang = SharedQueryLanguage;
    let langs = Languages::new().with(&lang);
    let env = stub_cargo_env(dir.path());
    let asked: Vec<_> = names
        .iter()
        .map(|name| (name.clone(), env.clone()))
        .collect();

    let run_dir = claim_dir(&dir.path().join("query-run"));
    let mut run = make_run(&loaded, &home, &project, &run_dir, &langs);
    run.answers.set_run_delay(Duration::from_millis(50));
    run.snapshot_threads = Some(8);
    let decided = run.decide_all(&asked);
    assert_eq!(decided.snapshots.len(), 8);
    assert_eq!(
        run.answers.calls(),
        1,
        "shared tool query must execute once across all targets"
    );
}

//! Parallel decision invariants: editing a file between looks refuses only its readers,
//! multi-target parallel decisions match a single-threaded decision in every result and note,
//! many targets sharing one language tool query run it once, a panicking snapshot worker never
//! turns into a reused pass, a finish checks the config once for every target it stores, and each
//! key of a target, hashed from one look, is the key that the store makes for that build alone.

use super::key::{Built, action, settings, written_environment};
use super::tests::{NONE, committed_checkout, drawn_run, passing_report, scope};
use super::{Mark, Run, Scope};
use crate::contract::{Runner, Schedule};
use crate::language::{Ask, Fact, Ignored, Language, Languages, PassInputs, TestsFrom, ToolQuery};
use crate::verdict::{CaseStatus, TargetStatus};
use fastgate_base::{fs::claimed::Claimed as Folder, test_git::git};
use fastgate_cache::ordinary::{
    KeyedRun, SampleRate, VerdictKey, VerdictNote, VerdictScope, VerdictState,
};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{
    Find, LoadOptions, Loaded, Run as TargetConfig, RunKind, RustGroup, RustTargets, load,
    test_project,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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

fn stub_cargo_env(dir: &Path) -> BTreeMap<String, String> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let cargo = bin.join(format!("cargo{}", std::env::consts::EXE_SUFFIX));
    // The language stub only needs executable input stamps. Copying the entire
    // test harness per checkout exhausts scratch space during parallel lookups.
    let mode = fs::metadata(std::env::current_exe().unwrap())
        .unwrap()
        .permissions();
    fs::write(&cargo, b"fixture").unwrap();
    fs::set_permissions(&cargo, mode).unwrap();
    // The machine's own compiler may be a version manager's stand-in, which would be asked too.
    let rustc = bin.join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    fs::hard_link(&cargo, rustc).unwrap();
    let path = crate::verdict_cache::test_path::with(&[bin]);
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), path);
    env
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

/// A checkout of Rust packages, each with a boundary of its name and one check in it, with a home for
/// their passes and a stub `cargo` on the search path they run with.
struct Checkout {
    dir: tempfile::TempDir,
    /// The checks, such as `a.unit` of the package `a`.
    names: Vec<String>,
    loaded: Loaded,
    home: Home,
    project: ProjectId,
    env: BTreeMap<String, String>,
}

impl Checkout {
    /// The checks of these `packages` all count the same sources and the file that each one reads.
    fn new(packages: Vec<String>, reads: impl Fn(&str) -> &'static str) -> Self {
        Self::with_sources(packages, reads, |_| "**/*.rs".to_owned())
    }

    /// The read and the source glob may vary independently for each package.
    fn with_sources(
        packages: Vec<String>,
        reads: impl Fn(&str) -> &'static str,
        sources: impl Fn(&str) -> String,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let boundary = |name: &String| {
            let (read, source) = (reads(name), sources(name));
            let text = format!(
                "language: rust\nroot: .\npaths: ['{source}', Cargo.toml]\n\
                 lint: false\nformat: false\ntypecheck: false\n\
                 test:\n  unit: {{ packages: [{name}], reads: [{read}] }}\n"
            );
            (format!("boundaries/{name}.yaml"), text)
        };
        let config: Vec<_> = packages.iter().map(boundary).collect();
        let config: Vec<_> = config.iter().map(|(at, text)| (&**at, &**text)).collect();
        test_project::write(&root, &config);
        for name in &packages {
            fs::write(root.join(reads(name)), "before\n").unwrap();
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join("lib.rs"), format!("// {name}\n")).unwrap();
        }
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        committed_checkout(&root);
        let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        Self {
            names: packages.iter().map(|name| format!("{name}.unit")).collect(),
            home: Home::fixture(dir.path().join("home")),
            project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
            env: stub_cargo_env(dir.path()),
            loaded,
            dir,
        }
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.loaded.root.join(path), text).unwrap();
    }

    fn claim(&self, name: &str) -> Folder {
        Folder::claim(&self.dir.path().join(name)).unwrap()
    }

    fn asked(&self, names: &[String]) -> Vec<(String, BTreeMap<String, String>)> {
        names
            .iter()
            .map(|name| (name.clone(), self.env.clone()))
            .collect()
    }

    fn run<'a>(&'a self, home: &'a Home, dir: &'a Folder, languages: &'a Languages<'a>) -> Run<'a> {
        drawn_run(scope(&self.loaded, (home, &self.project), dir, languages))
    }

    /// A run that narrows the targets in `scoped`.
    fn run_of<'a>(
        &'a self,
        scoped: &'a BTreeMap<String, TargetConfig>,
        home: &'a Home,
        dir: &'a Folder,
        languages: &'a Languages<'a>,
    ) -> Run<'a> {
        let whole = scope(&self.loaded, (home, &self.project), dir, languages);
        drawn_run(Scope { scoped, ..whole })
    }

    /// Stores a pass of each of `names`.
    fn prime(&self, names: &[String]) {
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = self.claim("prime");
        let mut run = self.run(&self.home, &dir, &languages);
        let decided = run.decide_all(&self.asked(names));
        assert!(
            decided.reused.is_empty(),
            "priming run should not reuse anything"
        );
        for name in names {
            run.mark(name, Mark::Start);
        }
        let finished = run.finish(&passing_report(names), Ok(()));
        for name in names {
            let note = &finished.notes[name];
            assert!(
                note.why.contains("a verified pass was stored"),
                "target `{name}` failed to store pass: {}",
                note.why
            );
        }
    }
}

#[test]
fn a_part_that_ran_without_a_key_cannot_look_complete() {
    let checkout = Checkout::new(vec!["part".into()], |_| "input");
    let languages = Languages::new();
    let dir = checkout.claim("audit");
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    run.audit_reads();
    run.refuse("part.unit", "the part had no key");
    run.part_ended(&passing_report(&checkout.names).targets[0]);
    let finished = run.finish(&passing_report(&["parent"]), Ok(()));
    assert_eq!(finished.audits.len(), 1);
    let audit = &finished.audits[0];
    assert_eq!(audit.target, "part.unit");
    assert_eq!(audit.unwatched.as_deref(), Some("the part had no key"));
}

/// A unit can end as a part and as a target of its own in one run. A red end wins in both orders.
#[test]
fn a_unit_that_is_red_as_a_part_or_as_a_target_stores_no_pass() {
    let red = || {
        let mut report = passing_report(&["a.unit"]);
        report.targets[0].status = TargetStatus::Failed;
        report.targets[0].cases[0].status = CaseStatus::Failed;
        report
    };
    let green = || passing_report(&["a.unit"]);
    for (part, target) in [(green(), red()), (red(), green())] {
        let checkout = Checkout::new(vec!["a".into()], |_| "input");
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = checkout.claim("run");
        let mut run = checkout.run(&checkout.home, &dir, &languages);
        run.decide_all(&checkout.asked(&checkout.names));
        run.part_ended(&part.targets[0]);
        assert!(run.finish(&target, Ok(())).stored.is_empty());
        let dir = checkout.claim("next");
        let mut next = checkout.run(&checkout.home, &dir, &languages);
        let decided = next.decide_all(&checkout.asked(&checkout.names));
        assert!(decided.reused.is_empty(), "red once in a run is red");
    }
}

/// Test language returning each target's package folder (`root/<pkg>`) as its derived folder,
/// optionally asking a tool for the compiler version, or panicking on a chosen
/// `(pkg, call_index)` to test worker panic safety.
#[derive(Default)]
struct StubRust {
    warning: Option<&'static str>,
    asks_a_tool: bool,
    panic_pkg: Option<&'static str>,
    panic_on_call: usize,
    calls: AtomicUsize,
    /// The folders that a build writes: of every target, or of the package `builds_for`.
    builds: Vec<std::path::PathBuf>,
    builds_for: Option<&'static str>,
    /// The one of them that the tool marks as its own when it makes it, with the mark.
    build_mark: Option<(std::path::PathBuf, &'static str)>,
    /// Which build gives every target its tests.
    tests_from: Option<TestsFrom>,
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
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        let RunKind::Rust(rust) = &run.kind else {
            return None;
        };
        let pkg = rust.build.packages.first()?;
        if self.panic_pkg == Some(pkg.as_str()) {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == self.panic_on_call {
                panic!("simulated snapshot worker panic");
            }
        }
        let version = if self.asks_a_tool {
            ask(&ToolQuery {
                program: "git".into(),
                args: vec!["--version".into()],
                cwd: root.to_path_buf(),
            })
        } else {
            Ok("rustc 1.100.1".into())
        };
        Some(version.map(|version| PassInputs {
            warning: self.warning.map(str::to_owned),
            folders: vec![root.join(pkg)],
            files: Vec::new(),
            facts: vec![Fact::plain("rustc", version)],
            build_mark: self.build_mark.clone(),
            build_outputs: match self.builds_for {
                Some(name) if name != pkg => Vec::new(),
                _ => self.builds.clone(),
            },
            ignored: Ignored::OwnPackages,
            tests_from: self.tests_from,
            ..PassInputs::default()
        }))
    }
}

/// The run of the check `t.unit` of `checkout`, narrowed to the package `u`.
fn narrowed(checkout: &Checkout) -> BTreeMap<String, TargetConfig> {
    let mut run = checkout.loaded.config.runs["t.unit"].clone();
    let RunKind::Rust(rust) = &mut run.kind else {
        panic!("a Rust target");
    };
    rust.build.packages = vec!["u".into()];
    BTreeMap::from([("t.unit".into(), run)])
}

#[test]
fn a_pass_of_the_whole_target_answers_a_part_and_is_not_drawn_for_a_check() {
    let names = ["t", "u"].map(str::to_owned).to_vec();
    let checkout = Checkout::new(names, |_| "read.txt");
    let one = &checkout.names[..1];
    checkout.prime(one);
    let scoped = narrowed(&checkout);
    let (lang, dir) = (StubRust::default(), checkout.claim("part"));
    let languages = Languages::new().with(&lang);
    let mut run = checkout.run_of(&scoped, &checkout.home, &dir, &languages);
    run.checks = super::check::Checks::One(SampleRate::ALWAYS);
    let decided = run.decide_all(&checkout.asked(one));
    assert!(decided.reused.contains_key("t.unit") && decided.sampled.is_empty());
}

/// A key's selector, parts and variables, which `VerdictKey` does not compare itself.
type Bytes = (String, BTreeMap<String, String>, BTreeMap<String, String>);

fn bytes(key: &VerdictKey) -> Bytes {
    (
        key.selector.clone(),
        key.parts.clone(),
        key.environment.clone(),
    )
}

/// The key that the store makes by itself for each build of `t.unit`, from one look at its inputs.
struct EachBuild {
    /// Of the part that the run narrows `t` to, built alone and with the group.
    part: Option<[Bytes; 2]>,
    alone: Bytes,
    group: Bytes,
    any: Bytes,
}

/// The keys that `run` makes of the one target in `asked`, as own, grouped, whole and failed, and
/// the key that the store makes for each of its builds by itself from the same look.
fn keys_and_each_build(
    run: &mut Run<'_>,
    asked: &[(String, BTreeMap<String, String>)],
) -> ([Option<Bytes>; 4], EachBuild) {
    let listing = run.moment(asked, false).expect("a look at the checkout");
    let jobs = run.prepare_jobs(asked);
    let before = run.take(&jobs, &listing).remove(0).expect("a snapshot");
    let (job, loaded) = (&jobs[0], run.loaded);
    let target = job.target.as_str();
    let keys = run.keys(target, &job.effective, &before).expect("keys");
    let made = [
        Some(&keys.own.alone),
        keys.own.grouped.as_ref(),
        keys.whole.as_ref().map(|whole| &whole.alone),
        Some(&keys.failed),
    ];
    let whole = &loaded.config.runs[target];
    let scope = VerdictScope {
        root: &loaded.root,
        common_git_dir: &run.common_git_dir,
        project_prefix: &run.place.repo.prefix,
    };
    let environment = written_environment(loaded, target, &job.effective);
    let alone = |of: &TargetConfig, built| {
        let action = action(loaded, (target, of), built).expect("a Rust target's action");
        let keyed = KeyedRun {
            action: &action,
            settings: &settings(loaded, target, of),
            environment: &environment,
            inputs: before.inputs().stamps(),
            whole: Some(before.inputs().whole()),
            facts: before.facts(),
        };
        bytes(&run.store.verdict_key(scope, target, keyed))
    };
    let each = EachBuild {
        part: run
            .scoped
            .get(target)
            .map(|part| [Built::Alone, Built::Group].map(|built| alone(part, built))),
        alone: alone(whole, Built::Alone),
        group: alone(whole, Built::Group),
        any: alone(whole, Built::Any),
    };
    (made.map(|key| key.map(bytes)), each)
}

/// A `whole` build that creates a declared ignored file (`Created::Declared`) must not store its
/// green under the `alone` key and answer a later `OwnBuild` run (in either `beside` or `decide`).
#[test]
fn a_whole_build_creating_a_declared_file_does_not_answer_an_own_build() {
    use TestsFrom::{GroupBuild, OwnBuild};
    let names = ["t", "u"].map(str::to_owned).to_vec();
    let mut checkout = Checkout::new(names, |_| "read.txt");
    let root = checkout.loaded.root.clone();
    let boundary = root.join(".fastgate/boundaries/t.yaml");
    let yaml = fs::read_to_string(&boundary)
        .unwrap()
        .replace("paths: ['**/*.rs', Cargo.toml]", "paths: ['**']")
        .replace("reads: [read.txt]", "writes: [gen/made.txt]");
    fs::write(&boundary, yaml).unwrap();
    fs::write(root.join(".gitignore"), "/gen/\n").unwrap();
    git(&root, &["add", ".gitignore", ".fastgate/boundaries/t.yaml"]);
    git(&root, &["commit", "-qm", "declare ignored gen/made.txt"]);
    checkout.loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    share_a_build(&mut checkout.loaded);
    let one = &checkout.names[..1];
    let lang = StubRust {
        tests_from: Some(GroupBuild),
        ..StubRust::default()
    };
    let known = Languages::new().with(&lang);
    let dir = checkout.claim("first");
    let mut run = checkout.run(&checkout.home, &dir, &known);
    run.part_of("whole-build-created");
    run.decide_all(&checkout.asked(one));
    run.mark("t.unit", Mark::Start);
    fs::create_dir_all(checkout.loaded.root.join("gen")).unwrap();
    fs::write(checkout.loaded.root.join("gen/made.txt"), "made").unwrap();
    let mut report = passing_report(one);
    report.targets[0].build_mode = Some("whole");
    let finished = run.finish(&report, Ok(()));
    assert_eq!(finished.stored.len(), 1, "{:?}", finished.notes);

    let own = StubRust {
        tests_from: Some(OwnBuild),
        ..StubRust::default()
    };
    let own_langs = Languages::new().with(&own);
    let dir2 = checkout.claim("second");
    let mut run2 = checkout.run(&checkout.home, &dir2, &own_langs);
    run2.part_of("own-build-after-clean");
    let decided = run2.decide_all(&checkout.asked(one));
    assert!(
        decided.reused.is_empty(),
        "OwnBuild must not reuse a whole-build green stored via Created::Declared"
    );
}

/// Lets `t.unit` take its tests from one build with `u.unit` or from its own.
fn share_a_build(loaded: &mut Loaded) {
    let held = loaded.config.runs.get_mut("t.unit").expect("t.unit");
    let RunKind::Rust(rust) = &mut held.kind else {
        panic!("a Rust target");
    };
    rust.build.group = Some(Box::new(RustGroup {
        members: vec!["t.unit".into(), "u.unit".into()],
        packages: vec!["t".into(), "u".into()],
        features: Vec::new(),
        targets: RustTargets::default(),
        shares: Vec::new(),
        guests: Vec::new(),
        build_settings: Default::default(),
        only_held: true,
        guest: false,
    }));
}

/// A pass is stored under the build that made it. It answers a run that surely makes that build, in
/// any worktree. Where the language says nothing, the group's pass answers in its own alone, and
/// the run graph would not answer with it, because nobody looked into the build folder.
#[test]
fn a_pass_answers_only_a_run_that_makes_its_build() {
    use TestsFrom::{GroupBuild, HeldBuild, OwnBuild};
    for (made, here, elsewhere) in [
        ("alone", [None, Some(OwnBuild)], [None, Some(OwnBuild)]),
        ("group", [None, Some(GroupBuild)], [Some(GroupBuild); 2]),
    ] {
        let names = ["t", "u"].map(str::to_owned).to_vec();
        let mut checkout = Checkout::new(names, |_| "read.txt");
        share_a_build(&mut checkout.loaded);
        let one = &checkout.names[..1];
        let languages = |tests_from| StubRust {
            tests_from,
            ..StubRust::default()
        };
        let lang = languages(Some(HeldBuild));
        let known = Languages::new().with(&lang);
        let dir = checkout.claim("made");
        let mut run = checkout.run(&checkout.home, &dir, &known);
        run.part_of("another run than those below");
        run.decide_all(&checkout.asked(one));
        run.mark("t.unit", Mark::Start);
        let mut report = passing_report(one);
        report.targets[0].build_mode = Some(made);
        assert_eq!(run.finish(&report, Ok(())).stored.len(), 1);

        let worktree = checkout.dir.path().join("worktree");
        let place = worktree.to_str().expect("a path");
        let add = ["worktree", "add", "-q", "--detach", place];
        git(&checkout.loaded.root, &add);
        let mut other = load(&LoadOptions::files_only(Find::Upward(worktree))).expect("loads");
        share_a_build(&mut other);
        for (loaded, answered) in [(&checkout.loaded, here), (&other, elsewhere)] {
            for from in [None, Some(OwnBuild), Some(GroupBuild), Some(HeldBuild)] {
                let lang = languages(from);
                let languages = Languages::new().with(&lang);
                let dir = checkout.claim(&format!("{from:?}-{}", loaded.root.ends_with("repo")));
                let whole = scope(
                    loaded,
                    (&checkout.home, &checkout.project),
                    &dir,
                    &languages,
                );
                let mut run = drawn_run(whole);
                let reused = run.decide_all(&checkout.asked(one)).reused;
                let expected = answered.contains(&from);
                let graph = expected && (made == "alone" || from.is_some());
                let want_reused = graph;
                assert_eq!(
                    reused.contains_key("t.unit"),
                    want_reused,
                    "{made} {from:?}"
                );
                if let (false, Some(from)) = (expected, from) {
                    let why = &run.decisions["t.unit"].1.why;
                    let says = match from {
                        HeldBuild => "the build folder decides",
                        OwnBuild => "this run builds the target's own packages alone",
                        GroupBuild => "takes the tests from the build of the whole group",
                    };
                    assert!(why.contains(says), "{why}");
                }
            }
        }
    }
}

/// Every key of a target is hashed from one look at its inputs, and each is the key that the store
/// makes for that build by itself: for the part of a target that a run narrows to, and for a target
/// and a part whose build folder decides whether they take the tests from their group's build.
#[test]
fn keys_equal_one_verdict_key_per_build() {
    let names = ["t", "u"].map(str::to_owned).to_vec();
    let mut checkout = Checkout::new(names, |_| "read.txt");
    let asked = checkout.asked(&checkout.names[..1]);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);

    let (made, each) = {
        let (scoped, dir) = (narrowed(&checkout), checkout.claim("keys-part"));
        let mut run = checkout.run_of(&scoped, &checkout.home, &dir, &languages);
        keys_and_each_build(&mut run, &asked)
    };
    let [part, _] = each.part.expect("the run narrows `t.unit`");
    assert_ne!(part, each.alone, "a part and its whole target key apart");
    assert_eq!(made, [Some(part), None, Some(each.alone), Some(each.any)]);

    share_a_build(&mut checkout.loaded);
    {
        let (scoped, dir) = (narrowed(&checkout), checkout.claim("keys-part-held"));
        let mut run = checkout.run_of(&scoped, &checkout.home, &dir, &languages);
        let (made, each) = keys_and_each_build(&mut run, &asked);
        let [part, grouped] = each.part.expect("the run narrows `t.unit`");
        assert_ne!(part, grouped, "`u` can turn on features for the part too");
        let own = [Some(part), Some(grouped)];
        assert_eq!(made[..2], own);
        assert_eq!(made[2..], [Some(each.alone), Some(each.any)]);
    }
    let dir = checkout.claim("keys-held");
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    let (made, each) = keys_and_each_build(&mut run, &asked);
    assert!(each.part.is_none(), "the run narrows nothing");
    assert_ne!(each.alone, each.group, "the group's build keys apart");
    assert_eq!(
        made,
        [Some(each.alone), Some(each.group), None, Some(each.any)]
    );
}

/// `count` package names that start with `prefix`.
fn names(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|i| format!("{prefix}{i}")).collect()
}

#[test]
fn only_the_first_fresh_run_with_an_input_warning_reports_it() {
    let checkout = Checkout::new(names("t", 2), |_| "shared.txt");
    checkout.prime(&checkout.names);
    let lang = StubRust {
        warning: Some("cannot list https://user:private@produced.invalid"),
        ..StubRust::default()
    };
    let languages = Languages::new().with(&lang);
    let invoke = |name: &str, hits: usize| {
        let dir = checkout.claim(name);
        let mut run = checkout.run(&checkout.home, &dir, &languages);
        let decided = run.decide_all(&checkout.asked(&checkout.names));
        assert_eq!(decided.reused.len(), hits);
        let mut report = passing_report(&checkout.names);
        for target in &mut report.targets {
            if let Some((pass, _)) = decided.reused.get(&target.name) {
                target.cases.clear();
                target.reused = Some(pass.clone());
            } else {
                run.mark(&target.name, Mark::Start);
            }
        }
        // A host that cannot watch omitted reads says so once per checkout, whatever the inputs
        // say, so that notice is not this test's subject; its own test pins when it shows.
        let notice = fastgate_diag::codes::config::NO_RUNTIME_WATCH.id;
        let wrong = run.finish(&report, Ok(())).wrong.into_iter();
        wrong
            .filter(|said| said.code.id != notice)
            .collect::<Vec<_>>()
    };
    let first = invoke("hit", 2);
    assert!(first.is_empty(), "{first:?}");
    checkout.write("shared.txt", "second");
    let warnings = invoke("fresh", 0);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].code.id, "FG4022");
    assert_eq!(warnings[0].severity, fastgate_diag::Severity::Warning);
    assert!(warnings[0].cause.contains("[redacted]"));
    assert!(!warnings[0].cause.contains("private"));
    assert!(invoke("reused", 2).is_empty());
    checkout.write("shared.txt", "third");
    assert!(invoke("fresh-again", 0).is_empty());
}

#[test]
fn file_edited_between_looks_refuses_only_its_readers() {
    let names = ["a", "b", "c", "d"].map(str::to_owned).to_vec();
    let checkout = Checkout::new(names, |name| match name {
        "a" | "b" => "ab.txt",
        _ => "cd.txt",
    });
    checkout.prime(&checkout.names);

    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let run_dir = checkout.claim("check");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    let decided = run.decide_all_with(&checkout.asked(&checkout.names), || {
        checkout.write("ab.txt", "edited between looks\n");
    });

    let reused: BTreeSet<&str> = decided.reused.keys().map(String::as_str).collect();
    assert_eq!(reused, BTreeSet::from(["c.unit", "d.unit"]));
    let notes = run.decisions;
    assert!(notes["a.unit"].1.state == VerdictState::Fresh);
    assert!(notes["b.unit"].1.state == VerdictState::Fresh);
    assert!(notes["c.unit"].1.state == VerdictState::Reused);
    assert!(notes["d.unit"].1.state == VerdictState::Reused);
}

/// Another run was red over the same files after this one found their pass.
#[test]
fn a_failure_between_the_looks_refuses_the_pass_it_ended() {
    let names = ["a", "b"].map(str::to_owned).to_vec();
    let checkout = Checkout::new(names, |_| "shared.txt");
    checkout.prime(&checkout.names);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let run_dir = checkout.claim("check");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    let decided = run.decide_all_with(&checkout.asked(&checkout.names), || {
        let beside = checkout.claim("beside");
        let mut red = checkout.run(&checkout.home, &beside, &languages);
        let asked = checkout.asked(&checkout.names[..1]);
        red.failed(&asked, &BTreeSet::new(), None);
    });
    let reused: Vec<&str> = decided.reused.keys().map(String::as_str).collect();
    assert_eq!(reused, ["b.unit"]);
}

/// Only a decision whose passes a later look confirms starts from a listing a reader made.
#[test]
fn a_look_that_nothing_confirms_lists_the_files_as_they_are() {
    let names = vec!["a".to_owned()];
    let checkout = Checkout::new(names, |_| "ab.txt");
    let repo = fastgate_workspace::git::Repo::open(&checkout.loaded.root).unwrap();
    repo.listing().unwrap();
    checkout.write("came-later.rs", "// x\n");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let run_dir = checkout.claim("failed");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    let listing = run.moment(&checkout.asked(&checkout.names), false).unwrap();
    assert!(listing.files().file(Path::new("came-later.rs")).is_some());
}

/// Whatever runner a match is of, the run checks one of them all, and a later decision none.
#[test]
fn a_run_checks_one_of_its_matches_and_reuses_the_others() {
    let checkout = Checkout::new(names("t", 4), |_| "shared.txt");
    checkout.prime(&checkout.names);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let run_dir = checkout.claim("draws");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    run.checks = super::check::Checks::One(SampleRate::ALWAYS);
    let first = run.decide_all(&checkout.asked(&checkout.names[..3]));
    assert_eq!((first.sampled.len(), first.reused.len()), (1, 2));
    let drawn = first.sampled.first().expect("one");
    assert!(run.decisions[drawn].1.state == VerdictState::Sampled);
    let later = run.decide_all(&checkout.asked(&checkout.names[3..]));
    assert_eq!((later.sampled.len(), later.reused.len()), (0, 1));
}

/// The notes of a run that decides every target of `checkout` and finishes it with each passing,
/// asking `reload` for the config's load options and calling `decided` between the two.
fn decide_and_finish<'a>(
    checkout: &'a Checkout,
    reload: super::Reload<'a>,
    decided: impl FnOnce(),
) -> super::Notes {
    let (lang, dir) = (StubRust::default(), checkout.claim("finish"));
    let languages = Languages::new().with(&lang);
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    run.reload = reload;
    let first = run.decide_all(&checkout.asked(&checkout.names));
    assert!(first.reused.is_empty());
    for name in &checkout.names {
        run.mark(name, Mark::Start);
    }
    decided();
    run.finish(&passing_report(&checkout.names), Ok(())).notes
}

#[test]
fn one_config_check_covers_every_target_a_finish_stores() {
    let checkout = Checkout::new(names("t", 4), |_| "shared.txt");
    let (calls, options) = (Cell::new(0_usize), checkout.loaded.options.clone());
    let reload = Box::new(|| {
        calls.set(calls.get() + 1);
        Some(options.clone())
    });
    let mut before = 0;
    let notes = decide_and_finish(&checkout, reload, || before = calls.get());
    assert_eq!(calls.get() - before, 1, "the finish checks the config once");
    let stored = |note: &VerdictNote| note.why.contains("a verified pass was stored");
    assert!(notes.len() == 4 && notes.values().all(stored), "{notes:?}");
}

#[test]
fn a_config_change_during_the_run_stores_no_target() {
    let checkout = Checkout::new(names("t", 4), |_| "shared.txt");
    let (changed, options) = (Cell::new(false), checkout.loaded.options.clone());
    let reload = Box::new(|| (!changed.get()).then(|| options.clone()));
    let notes = decide_and_finish(&checkout, reload, || changed.set(true));
    let refused = |note: &VerdictNote| note.why.contains("config changed during the run");
    assert!(notes.len() == 4 && notes.values().all(refused), "{notes:?}");
    let (lang, dir) = (StubRust::default(), checkout.claim("again"));
    let languages = Languages::new().with(&lang);
    let mut again = checkout.run(&checkout.home, &dir, &languages);
    let later = again.decide_all(&checkout.asked(&checkout.names));
    assert!(later.reused.is_empty(), "a refused finish stores no pass");
}

#[test]
fn a_config_change_is_told_with_its_file_and_when_it_came() {
    let checkout = Checkout::new(names("t", 1), |_| "shared.txt");
    let (changed, options) = (Cell::new(false), checkout.loaded.options.clone());
    let (lang, dir) = (StubRust::default(), checkout.claim("looks"));
    let languages = Languages::new().with(&lang);
    checkout.prime(&checkout.names);
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    run.reload = Box::new(|| (!changed.get()).then(|| options.clone()));
    run.decide_all_with(&checkout.asked(&checkout.names), || changed.set(true));
    let why = &run.decisions["t0.unit"].1.why;
    let moved = "the config changed during the lookup, or the checkout is another one now";
    assert_eq!(why, moved);

    let file = ".fastgate/boundaries/t0.yaml";
    checkout.write("shared.txt", "a new file, so no pass matches\n");
    let reload = Box::new(|| Some(options.clone()));
    let edit = || checkout.write(file, "paths: ['other/**']\n");
    let why = &decide_and_finish(&checkout, reload, edit)["t0.unit"].why;
    let named = format!("the config changed during the run (`{file}`), so no pass is stored");
    assert!(why.contains(&named), "{why}");

    let late = checkout.claim("late");
    let mut run = checkout.run(&checkout.home, &late, &languages);
    run.reload = Box::new(|| Some(options.clone()));
    run.decide_all(&checkout.asked(&checkout.names));
    let named = format!("the config changed before the run looked for a pass (`{file}`)");
    assert_eq!(run.decisions["t0.unit"].1.why, named);
}

#[test]
fn replacing_the_checkout_at_the_same_path_refuses_every_pass() {
    let checkout = Checkout::new(names("t", 4), |_| "shared.txt");
    let replacement = Checkout::new(names("t", 4), |_| "shared.txt");
    let root = checkout.loaded.root.clone();
    let backup = checkout.dir.path().join("repo-old");
    let options = checkout.loaded.options.clone();
    let reload = Box::new(move || Some(options.clone()));

    let notes = decide_and_finish(&checkout, reload, || {
        fs::rename(&root, &backup).expect("move original checkout aside");
        fs::rename(&replacement.loaded.root, &root).expect("move replacement into same path");
    });
    let refused = |note: &VerdictNote| {
        !note.why.contains("a verified pass was stored")
            && note.why.contains("config changed during the run")
    };
    assert!(notes.len() == 4 && notes.values().all(refused), "{notes:?}");

    let (lang, dir) = (StubRust::default(), checkout.claim("after-swap"));
    let languages = Languages::new().with(&lang);
    let mut again = checkout.run(&checkout.home, &dir, &languages);
    let later = again.decide_all(&checkout.asked(&checkout.names));
    assert!(
        later.reused.is_empty(),
        "a swapped checkout must not publish a pass"
    );
}

#[test]
fn parallel_decision_matches_single_thread_results_and_notes() {
    let checkout = Checkout::with_sources(
        names("t", 12),
        |_| "shared.txt",
        |name| format!("{name}/**"),
    );
    // Prime targets 0..8; leave 8..12 unprimed (misses).
    checkout.prime(&checkout.names[..8]);
    // Edit 6 and 7 so they produce miss notes with change diffs, while 0..6 hit.
    checkout.write("t6/lib.rs", "// changed 6\n");
    checkout.write("t7/lib.rs", "// changed 7\n");

    // Each width decides over its own copy of the primed home.
    let decide = |width: usize| {
        let home = checkout.dir.path().join(format!("home-{width}"));
        copy_dir(&checkout.dir.path().join("home"), &home);
        let home = Home::fixture(&home);
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let run_dir = checkout.claim(&format!("run-{width}"));
        let mut run = checkout.run(&home, &run_dir, &languages);
        run.snapshot_threads = Some(width);
        let decided = run.decide_all(&checkout.asked(&checkout.names));
        let notes: BTreeMap<_, _> = run
            .decisions
            .into_iter()
            .map(|(k, (_, note))| (k, note_tuple(&note)))
            .collect();
        let reused: BTreeMap<_, _> = decided
            .reused
            .into_iter()
            .map(|(k, (pass, skipped))| (k, (pass.origin, pass.passed, skipped)))
            .collect();
        (reused, decided.sampled, decided.snapshots, notes)
    };
    let parallel = decide(8);
    assert_eq!(parallel.0.len(), 6);
    assert_eq!(parallel, decide(1));
}

#[test]
fn a_panicking_snapshot_worker_never_becomes_a_reused_pass() {
    let checkout = Checkout::new(names("r", 6), |_| "shared.txt");
    // Prime all 6 targets cleanly without panicking.
    checkout.prime(&checkout.names);

    // Panic during the second look (confirm_all) for r2: it matched look 1, so a panic on look 2
    // must refuse reuse rather than letting r2 slip through.
    let panic_on_confirm = StubRust {
        panic_pkg: Some("r2"),
        panic_on_call: 2,
        ..StubRust::default()
    };
    let languages = Languages::new().with(&panic_on_confirm);
    let run_dir = checkout.claim("panic-confirm");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    run.snapshot_threads = Some(4);
    let decided = run.decide_all(&checkout.asked(&checkout.names));

    assert!(
        !decided.reused.contains_key("r2.unit"),
        "a target whose confirm snapshot panicked must never be reused"
    );
    assert!(run.decisions["r2.unit"].1.state == VerdictState::Fresh);
    assert_eq!(decided.reused.len(), 5);
}

#[test]
fn many_targets_sharing_one_tool_query_run_the_tool_once() {
    let checkout = Checkout::new(names("r", 8), |_| "shared.txt");
    let lang = StubRust {
        asks_a_tool: true,
        ..StubRust::default()
    };
    let languages = Languages::new().with(&lang);
    let run_dir = checkout.claim("query-run");
    let mut run = checkout.run(&checkout.home, &run_dir, &languages);
    run.answers.set_run_delay(Duration::from_millis(50));
    run.snapshot_threads = Some(8);
    let decided = run.decide_all(&checkout.asked(&checkout.names));
    assert_eq!(decided.snapshots.len(), 8);
    assert_eq!(
        run.answers.calls(),
        1,
        "shared tool query must execute once across all targets"
    );
}

#[test]
fn a_runner_can_only_read_the_same_question_in_the_same_environment_and_phase() {
    let checkout = Checkout::new(vec!["t".into()], |_| "shared.txt");
    let lang = StubRust {
        asks_a_tool: true,
        ..StubRust::default()
    };
    let languages = Languages::new().with(&lang);
    let dir = checkout.claim("probe-run");
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    let query = ToolQuery::new("git", ["--version"], &checkout.loaded.root);
    let env = &checkout.env;
    assert!(run.probes("t.unit").is_none());
    run.decide_all(&checkout.asked(&checkout.names));
    let probes = run.probes("t.unit").expect("a pending target");
    assert!(
        probes
            .get(&query, env)
            .is_some_and(|version| version.contains("git version"))
    );
    assert!(run.probes("other").is_none());
    let mut different = env.clone();
    different.insert("VIRTUAL_ENV".into(), "/other".into());
    assert!(probes.get(&query, &different).is_none());
    let other = ToolQuery::new("git", ["--version"], checkout.dir.path());
    assert!(probes.get(&other, env).is_none());
    let other = ToolQuery::new("git", ["status"], &checkout.loaded.root);
    assert!(probes.get(&other, env).is_none());
    fastgate_base::started::count();
    run.commands_ended();
    assert!(run.probes("t.unit").unwrap().get(&query, env).is_none());
    assert_eq!(run.answers.calls(), 1, "a lookup starts no tool");
}

#[cfg(all(test, unix))]
mod always;
#[cfg(all(test, unix))]
mod ask_once;
#[cfg(all(test, unix))]
mod beside_mise;
mod build_folders;
mod cargo_advice;
mod deciding;
mod graph;
mod graph_checks;
mod graph_fields;
#[cfg(all(test, unix))]
mod ignored_script;
mod refused;
mod replaced;
mod told;

#[cfg(all(test, unix))]
mod resources;

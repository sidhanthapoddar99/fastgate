use super::*;
use crate::contract::{Runner, Schedule};
use crate::language::{Ask, Fact, Language, Languages, PassInputs};
use crate::verdict_cache::Always;
use crate::verdict_cache::tests::{committed_checkout, drawn_run, passing_report, scope};
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_cache::graph;
use fastgate_cache::ordinary::{Cases, PassCounts, VerdictPass};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::load::{Find, LoadOptions, load};
use fastgate_workspace::config::{Loaded, Run as TargetConfig, test_project};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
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
    /// A checkout of the one Rust check `alpha.unit`.
    fn alpha() -> Self {
        let alpha = "language: rust\nroot: .\npaths: ['alpha/**']\n\
                     lint: false\nformat: false\ntypecheck: false\n\
                     test: { unit: { packages: [alpha] } }\n";
        Self::new(
            &[("alpha/src/lib.rs", "pub fn v() -> i32 { 1 }\n")],
            &[("boundaries/alpha.yaml", alpha)],
        )
    }

    /// A checkout of `files` under the files of its `config`, with a home beside it.
    fn new(files: &[(impl AsRef<Path>, impl AsRef<str>)], config: &[(&str, &str)]) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("repo");
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text.as_ref()).unwrap();
        }
        test_project::write(&root, config);
        committed_checkout(&root);
        let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        Self {
            home: Home::fixture(dir.path().join("home")),
            project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
            env: crate::verdict_cache::test_path::host_env(),
            loaded,
            dir,
        }
    }

    fn claim(&self, name: &str) -> Folder {
        Folder::claim(&self.dir.path().join(name)).unwrap()
    }

    fn run<'a>(&'a self, dir: &'a Folder, languages: &'a Languages<'a>) -> Run<'a> {
        drawn_run(scope(
            &self.loaded,
            (&self.home, &self.project),
            dir,
            languages,
        ))
    }

    fn asked(&self, targets: &[&str]) -> Vec<(String, BTreeMap<String, String>)> {
        let asked = targets.iter();
        asked
            .map(|&target| (target.to_owned(), self.env.clone()))
            .collect()
    }
}

#[derive(Default)]
struct CountingLang {
    calls: AtomicUsize,
    /// One fact more than the usual one.
    fact: Option<Fact>,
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
            facts: [Fact::plain("stub", "1")]
                .into_iter()
                .chain(self.fact.clone())
                .collect(),
            ..PassInputs::default()
        }))
    }
}

#[test]
fn handoff_round_trips_skips_worker_before_snapshot_and_stores_pass() {
    let fixture = Fixture::alpha();
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let decided = coord.decide_all(&fixture.asked(&["alpha.unit"]));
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
    let worker_decided = worker.decide_all(&fixture.asked(&["alpha.unit"]));
    assert!(worker_decided.reused.is_empty());
    assert_eq!(
        worker_decided.snapshots.get("alpha.unit"),
        decided.snapshots.get("alpha.unit"),
        "worker handoff must keep the exact coordinator snapshot digest"
    );
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        0,
        "worker with valid handoff must skip its before snapshot"
    );

    let finished = worker.finish(&passing_report(&["alpha.unit"]), Ok(()));
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        1,
        "worker still takes its after snapshot before storing a pass"
    );
    assert!(
        finished.notes["alpha.unit"]
            .why
            .contains("a verified pass was stored"),
        "expected stored pass: {:?}",
        finished.notes["alpha.unit"]
    );
    let work = coord.decisions["alpha.unit"].1.told.work;
    assert!(work.is_some());
    assert_eq!(finished.notes["alpha.unit"].told.work, work);

    // A follow-up run must reuse the pass stored by the worker.
    let next_lang = CountingLang::default();
    let next_langs = Languages::new().with(&next_lang);
    let next_dir = fixture.claim("next");
    let mut next = fixture.run(&next_dir, &next_langs);
    let next_decided = next.decide_all(&fixture.asked(&["alpha.unit"]));
    assert!(
        next_decided.reused.contains_key("alpha.unit"),
        "follow-up run must reuse the pass stored via handoff"
    );
}

#[test]
fn edit_between_coordinator_snapshot_and_worker_start_stores_no_pass() {
    let fixture = Fixture::alpha();
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked(&["alpha.unit"]));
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
    let _ = worker.decide_all(&fixture.asked(&["alpha.unit"]));
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        0,
        "worker accepted coordinator before snapshot"
    );

    let finished = worker.finish(&passing_report(&["alpha.unit"]), Ok(()));
    assert!(
        !finished.notes["alpha.unit"]
            .why
            .contains("a verified pass was stored"),
        "edit between coordinator snapshot and worker start must store no pass: {:?}",
        finished.notes["alpha.unit"]
    );

    // Follow-up run must NOT reuse a stale pass.
    let next_lang = CountingLang::default();
    let next_langs = Languages::new().with(&next_lang);
    let next_dir = fixture.claim("next");
    let mut next = fixture.run(&next_dir, &next_langs);
    let next_decided = next.decide_all(&fixture.asked(&["alpha.unit"]));
    assert!(
        !next_decided.reused.contains_key("alpha.unit"),
        "follow-up run must not reuse after edit between coordinator and worker"
    );
}

#[test]
fn handoff_rejects_wrong_env_tampered_bytes_and_omits_secret_values() {
    const SECRET: &str = "super-secret-handoff-token-987654";
    let mut fixture = Fixture::alpha();
    let env = &mut fixture.env;
    env.insert("MY_PRIVATE_TOKEN".to_owned(), SECRET.to_owned());
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked(&["alpha.unit"]));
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
    let _ = worker.decide_all(&[("alpha.unit".to_owned(), other_env)]);
    assert_eq!(
        worker_lang.calls.load(Ordering::SeqCst),
        1,
        "mismatched env must fall back cleanly to taking a fresh before snapshot"
    );
}

#[test]
fn handoff_preserves_computed_warnings_and_test_files_without_duplicating_data_note() {
    let fixture = Fixture::alpha();
    let coord_lang = CountingLang::default();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked(&["alpha.unit"]));

    let pending = coord.pending.get_mut("alpha.unit").expect("pending alpha");
    pending
        .before
        .computed
        .insert("scripts/run.sh:4".to_owned());
    pending.before.test_files = Some(vec!["a.test.ts".to_owned(), "b.test.ts".to_owned()]);
    pending.before.leads_back = true;
    pending.before.data_note = " (data note once)".to_owned();
    if let Some((_, note)) = coord.decisions.get_mut("alpha.unit") {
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
    let _ = worker.decide_all(&fixture.asked(&["alpha.unit"]));
    assert_eq!(worker_lang.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        worker.test_files("alpha.unit"),
        Some(&["a.test.ts".to_owned(), "b.test.ts".to_owned()][..]),
        "worker must preserve keyed test_files from coordinator handoff"
    );
    assert!(
        worker.leads_back("alpha.unit") == Some(true),
        "the worker asks no `wrap` again"
    );
    assert!(
        worker.wrong.iter().any(
            |d| d.code.id == fastgate_diag::codes::select::COMPUTED_PROGRAM.id
                && d.cause.contains("scripts/run.sh:4")
        ),
        "worker must emit COMPUTED_PROGRAM warning from handoff: {:?}",
        worker.wrong
    );
    let why = &worker.decisions["alpha.unit"].1.why;
    assert_eq!(
        why.matches("(data note once)").count(),
        1,
        "data_note must not be appended twice: {why}"
    );
}

/// The fact of Go's settings holds the credentials of a private proxy. No list says so: its language
/// does, as it makes the fact.
#[test]
fn s1_a_value_that_a_person_set_is_never_in_the_file_and_a_worker_takes_the_look() {
    const SENTINEL: &str = "https://user:s3cr3t-goproxy-sentinel@proxy.internal";
    let fixture = Fixture::alpha();
    let root = &fixture.loaded.root;
    let lang = || CountingLang {
        fact: Some(Fact::set_by_a_person("go env", SENTINEL, root)),
        ..CountingLang::default()
    };
    let coord_lang = lang();
    let coord_langs = Languages::new().with(&coord_lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked(&["alpha.unit"]));
    let handoff = coord.before_handoff().expect("coordinator exports handoff");
    let bytes = handoff.to_bytes().expect("encode");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("go env"));
    assert!(!text.contains("s3cr3t"), "{text}");

    let worker_lang = lang();
    let worker_langs = Languages::new().with(&worker_lang);
    let worker_dir = fixture.claim("worker");
    let mut worker = fixture.run(&worker_dir, &worker_langs);
    worker.with_before_handoff(handoff);
    let _ = worker.decide_all(&fixture.asked(&["alpha.unit"]));
    assert_eq!(worker_lang.calls.load(Ordering::SeqCst), 0);
    let before = |run: &Run<'_>| run.pending["alpha.unit"].before.key().to_owned();
    assert_eq!(before(&worker), before(&coord));
}

/// Each field holds what no default gives, so one that is lost on the way shows.
#[test]
fn a_worker_gets_every_field_of_the_decision_and_the_look() {
    let fixture = Fixture::alpha();
    let langs = Languages::new();
    let lang = CountingLang::default();
    let coord_langs = Languages::new().with(&lang);
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &coord_langs);
    let _ = coord.decide_all(&fixture.asked(&["alpha.unit"]));

    let pending = coord.pending.get_mut("alpha.unit").expect("pending alpha");
    let key = |selector: &str| {
        let mut key = pending.choice.key.clone();
        key.selector = selector.to_owned();
        key
    };
    pending.choice = Choice {
        missed: false,
        matched: true,
        key: key("own"),
        grouped: Some(key("grouped")),
        builds: graph::Builds {
            sure: vec![graph::Built::Alone],
            if_held: vec![graph::Built::Group(b"these".to_vec())],
        },
        failed: key("failed"),
        taken_back: Some("then".into()),
        sampled: Some(VerdictPass {
            names: Some("names".into()),
            left_over: vec![1],
            ..VerdictPass::new(
                "an earlier run",
                PassCounts {
                    passed: std::num::NonZeroUsize::MIN,
                    skipped: 3,
                },
                Cases::named("cases".into()),
            )
        }),
    };
    pending.before.looked = (7, 3);
    pending.before.warning = Some("a warning".into());
    pending.before.computed = ["scripts/run.sh:4".to_owned()].into();
    pending.before.wrapped = Some("a wrapper".into());
    pending.before.test_files = Some(vec!["a.test.ts".to_owned()]);
    pending.before.tests_from = Some(crate::language::TestsFrom::GroupBuild);
    let handoff = coord.before_handoff().expect("coordinator exports handoff");
    let bytes = handoff.to_bytes().expect("encode");

    let worker_dir = fixture.claim("worker");
    let mut worker = fixture.run(&worker_dir, &langs);
    worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
    let decided = worker.decide_all(&fixture.asked(&["alpha.unit"]));
    assert!(decided.sampled.contains("alpha.unit"));
    let (sent, got) = (&coord.pending["alpha.unit"], &worker.pending["alpha.unit"]);
    let written = |choice: &Choice| serde_json::to_value(choice).unwrap();
    assert_eq!(written(&got.choice), written(&sent.choice));
    assert_eq!(got.before.key(), sent.before.key());
    assert_eq!(got.before.looked, sent.before.looked);
    assert_eq!(got.before.warning, sent.before.warning);
    assert_eq!(got.before.computed, sent.before.computed);
    assert_eq!(got.before.wrapped, sent.before.wrapped);
    assert_eq!(got.before.test_files, sent.before.test_files);
    assert_eq!(got.before.tests_from, sent.before.tests_from);
    assert_eq!(got.before.facts(), sent.before.facts());
    assert_eq!(got.environment, sent.environment);
    assert_eq!(got.launched, sent.launched);
}

#[test]
fn half_a_decision_and_a_file_of_another_version_are_refused() {
    let fixture = Fixture::alpha();
    let lang = CountingLang::default();
    let langs = Languages::new().with(&lang);
    let dir = fixture.claim("coord");
    let mut coord = fixture.run(&dir, &langs);
    let _ = coord.decide_all(&fixture.asked(&["alpha.unit"]));
    let handoff = coord.before_handoff().expect("coordinator exports handoff");

    let whole = serde_json::to_value(&handoff.bundle.entries[0]).unwrap();
    assert!(serde_json::from_value::<TargetHandoff>(whole.clone()).is_ok());
    for (part, count) in [("", 7), ("/choice", 8), ("/before", 10)] {
        let fields = whole.pointer(part).unwrap().as_object().unwrap();
        assert_eq!(fields.len(), count, "{part}");
        for field in fields.keys() {
            let mut half = whole.clone();
            let fields = half.pointer_mut(part).unwrap().as_object_mut().unwrap();
            fields.remove(field);
            let read = serde_json::from_value::<TargetHandoff>(half);
            assert!(read.is_err(), "an entry without `{part}/{field}` was read");
        }
    }

    let mut older = handoff.to_bytes().expect("encode");
    assert!(BeforeHandoff::from_bytes(&older).is_some());
    older[..WIRE_MAGIC.len()].copy_from_slice(b"fgbh2");
    assert!(BeforeHandoff::from_bytes(&older).is_none());
}

#[test]
fn s4_shared_widened_checkout_is_encoded_once_and_cap_falls_back_cleanly() {
    let extra = (0..20).map(|i| {
        let payload = format!("payload-{i}-{}", "x".repeat(100));
        (format!("extra/file_{i:02}.txt"), payload)
    });
    let scripts =
        ["t1", "t2", "t3", "t4"].map(|t| (format!("{t}/run.sh"), "#!/bin/sh\n$CMD\n".to_owned()));
    let files: Vec<_> = extra.chain(scripts).collect();
    let names = ["t1.run", "t2.run", "t3.run", "t4.run"];
    let config = ["t1", "t2", "t3", "t4"].map(|name| {
        let run = format!("custom: {{ run: {{ type: test, run: [sh, {name}/run.sh] }} }}");
        let text = format!("paths: ['{name}/**']\n{run}\n");
        (format!("boundaries/{name}.yaml"), text)
    });
    let config = config.each_ref().map(|(at, text)| (&**at, &**text));
    let fixture = Fixture::new(&files, &config);
    let langs = Languages::new();
    let coord_dir = fixture.claim("coord");
    let mut coord = fixture.run(&coord_dir, &langs).with_always(Always::Answers);
    let _ = coord.decide_all(&fixture.asked(&names));
    let handoff = coord.before_handoff().expect("exports handoff");
    assert!(
        !handoff.checkout_wide_bin.is_empty(),
        "checks that count the whole checkout must share one widened look in the bundle"
    );
    let bytes = handoff.to_bytes().expect("fits under default cap");
    assert!(
        handoff.to_bytes_bounded(bytes.len() - 1).is_none(),
        "exceeding the byte cap must return None before writing"
    );

    let subset = coord.before_handoff_for(|name| name == "t2.run").unwrap();
    assert_eq!(subset.bundle.entries.len(), 1);
    assert_eq!(subset.bundle.entries[0].target, "t2.run");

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
    let worker_dir = fixture.claim("worker");
    let mut worker = fixture
        .run(&worker_dir, &langs)
        .with_always(Always::Answers);
    worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
    let decided = worker.decide_all(&fixture.asked(&names[..1]));
    assert!(decided.snapshots.contains_key("t1.run"));
}

#[cfg(all(test, unix))]
mod manager_handoff {
    use super::*;
    use std::{path::PathBuf, process::Command};

    use crate::language::{ToolQuery, ToolStart};
    use crate::verdict_cache::{decide::Decided, test_path};

    /// The boundary `b` over `a.txt` with one command, which has these `options`.
    fn command(name: &str, options: &str) -> String {
        format!("paths: [a.txt]\ncustom: {{ {name}: {{ type: test, reads: [], {options} }} }}\n")
    }

    impl Fixture {
        /// A checkout whose Vitest tests `b.t` run under the program `inside`.
        fn vitest_inside() -> Self {
            let tests = "language: typescript\nroot: .\npaths: [a.test.ts]\n\
                         lint: false\nformat: false\ntypecheck: false\n\
                         test: { t: { tool: vitest, wrap: [inside] } }\n";
            Self::new(&[("a.test.ts", "a\n")], &[("boundaries/b.yaml", tests)])
        }

        /// Writes the program `path` beside the checkout.
        fn program(&self, path: &str, body: &str) -> PathBuf {
            let path = self.dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
            let own = fs::metadata(std::env::current_exe().unwrap()).unwrap();
            fs::set_permissions(&path, own.permissions()).unwrap();
            path
        }

        /// Puts `folders`, which lie beside the checkout, first on the search path.
        fn search(&mut self, folders: &[&str]) {
            let folders = folders.iter().map(|folder| self.dir.path().join(folder));
            let path = test_path::with(&folders.collect::<Vec<_>>());
            self.env.insert("PATH".into(), path);
        }

        /// Compiles `source` into a `mise`, because a script would count by its text, and puts it
        /// on the search path behind a shim of `node` that leads to it.
        fn mise(&mut self, source: &str) {
            let beside = self.dir.path();
            let (bin, shims) = (beside.join("bin"), beside.join("shims"));
            fs::create_dir(&bin).unwrap();
            fs::create_dir(&shims).unwrap();
            let (main, mise) = (beside.join("fake_mise.rs"), bin.join("mise"));
            fs::write(&main, source).unwrap();
            assert!(
                Command::new("rustc")
                    .args(["-C", "opt-level=0", "-o"])
                    .args([&mise, &main])
                    .status()
                    .expect("compile fake mise")
                    .success()
            );
            fastgate_base::fs::link::symlink(&mise, &shims.join("node")).unwrap();
            self.search(&["shims", "bin"]);
        }
    }

    /// The answer of the first look names what a run would have started then, so the second look asks
    /// no version manager again. The next run sees a switch that came after it.
    #[test]
    fn r2_a_version_manager_is_asked_by_the_first_look_of_a_run_and_again_by_the_next_run() {
        let mut fixture = Fixture::new(
            &[("a.txt", "ok\n")],
            &[("boundaries/b.yaml", &command("t1", "run: [ruby]"))],
        );
        let ruby_a = fixture.program("installs/ruby-a", "#!/bin/sh\nexit 0\n");
        let ruby_b = fixture.program("installs/ruby-b", "#!/bin/sh\nexit 1\n");
        fixture.program(".rbenv/shims/ruby", "#!/bin/sh\nexit 0\n");
        let global_file = fixture.dir.path().join(".rbenv/version");
        fs::write(&global_file, format!("{}\n", ruby_a.display())).unwrap();
        fixture.program(
            ".rbenv/bin/rbenv",
            &format!(
                "#!/bin/sh\nIFS= read -r line < '{}'\nprintf '%s\\n' \"$line\"\n",
                global_file.display()
            ),
        );
        fixture.search(&[".rbenv/shims", ".rbenv/bin"]);
        let langs = Languages::new();
        let asked = fixture.asked(&["b.t1"]);

        // Run 1: store a real pass under ruby-a.
        let d1 = fixture.claim("run1");
        let mut run1 = fixture.run(&d1, &langs);
        let _ = run1.decide_all(&asked);
        let finished = run1.finish(&passing_report(&["b.t1"]), Ok(()));
        assert!(
            finished.notes["b.t1"]
                .why
                .contains("a verified pass was stored"),
            "run 1 must store a pass under ruby-a: {:?}",
            finished.notes["b.t1"]
        );

        // Run 2: switch rbenv version from ruby-a to ruby-b between the first look and its confirmation.
        let d2 = fixture.claim("run2");
        let mut run2 = fixture.run(&d2, &langs);
        let decided = run2.decide_all_with(&asked, || {
            fs::write(&global_file, format!("{}\n", ruby_b.display())).unwrap();
        });
        assert!(decided.reused.contains_key("b.t1"));
        drop(run2);

        // Run 3 starts after the switch.
        let d3 = fixture.claim("run3");
        let decided = fixture.run(&d3, &langs).decide_all(&asked);
        assert!(
            decided.reused.is_empty(),
            "the next look must ask the version manager again: {:?}",
            decided.reused.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn r1_compiled_mise_winner_switch_with_old_binary_intact_stores_no_pass_and_never_reuses() {
        let mut fixture = Fixture::new(
            &[("a.txt", "ok\n")],
            &[(
                "boundaries/b.yaml",
                "paths: [a.txt]\ncustom:\n  t1: { type: test, run: [node], reads: [] }\n  \
                 t2: { type: test, run: [node], reads: [] }\n",
            )],
        );
        let node_a = fixture.program("installs/node-20.1.0", "#!/bin/sh\nexit 1\n");
        let node_b = fixture.program("installs/node-20.2.0", "#!/bin/sh\nexit 0\n");

        // Compile a real (non-script) fake `mise` binary that reads a sibling state file (`winner`)
        // not covered by `mise.toml` stamps, modelling prefix resolution or an adjacent lockfile.
        let winner = fixture.dir.path().join("winner");
        let calls_log = fixture.dir.path().join("mise-calls.log");
        fs::write(&winner, format!("{}\n", node_a.display())).unwrap();
        fixture.mise(&format!(
            "use std::io::Write;\n\
             fn main() {{\n\
                 if std::env::args().nth(1).as_deref() == Some(\"config\") {{ return print!(\"[]\"); }}\n\
                 let mut f = std::fs::OpenOptions::new().create(true).append(true).open({:?}).unwrap();\n\
                 if std::env::args().nth(1).as_deref() == Some(\"which\") {{ writeln!(f, \"call\").unwrap(); }}\n\
                 print!(\"{{}}\", std::fs::read_to_string({:?}).unwrap());\n\
             }}\n",
            calls_log, winner
        ));
        let langs = Languages::new();

        // Phase 1: coordinator snapshots both checks under node-20.1.0 (deduplicates within phase,
        // exports no shared metadata answer for mise, and attaches a keyed ManagerCheck to
        // before-handoff so workers verify mise fresh before accepting the checkout look).
        let d1 = fixture.claim("run1");
        let mut run1 = fixture.run(&d1, &langs);
        run1.record_shared_metadata();
        let _ = run1.decide_all(&fixture.asked(&["b.t1", "b.t2"]));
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
        let dw1 = fixture.claim("worker-switched-before");
        let mut worker1 = fixture.run(&dw1, &langs);
        worker1.with_before_handoff(BeforeHandoff::from_bytes(&handoff_bytes).expect("decode"));
        let mut decided_w1 = Decided::default();
        assert!(
            !worker1.try_apply_handoff(&fixture.asked(&["b.t1"]), &mut decided_w1),
            "worker must reject handoff when mise switched from A to B before worker start"
        );

        // Imported path 2: when mise still returns A at worker start, worker verifies A fresh, then
        // switches to B during the run (A still intact) -> post-run asks mise fresh and stores no pass.
        fs::write(&winner, format!("{}\n", node_a.display())).unwrap();
        let dw2 = fixture.claim("worker-switched-during");
        let mut worker2 = fixture.run(&dw2, &langs);
        worker2.with_before_handoff(BeforeHandoff::from_bytes(&handoff_bytes).expect("decode"));
        let _ = worker2.decide_all(&fixture.asked(&["b.t1"]));
        fs::write(&winner, format!("{}\n", node_b.display())).unwrap();
        let finished_w2 = worker2.finish(&passing_report(&["b.t1"]), Ok(()));
        assert!(
            !finished_w2.notes["b.t1"]
                .why
                .contains("a verified pass was stored"),
            "imported worker must re-ask mise post-run and store no pass when winner changed to B: {:?}",
            finished_w2.notes["b.t1"]
        );

        // Local path: switch mise's winner from A to B while keeping A installed and unchanged,
        // then finish run1 with a passing report -> post-run asks mise fresh and stores no pass.
        let finished = run1.finish(&passing_report(&["b.t1"]), Ok(()));
        assert!(
            !finished.notes["b.t1"]
                .why
                .contains("a verified pass was stored"),
            "switching mise's winner mid-run with A intact must store no pass: {:?}",
            finished.notes["b.t1"]
        );

        // Switch back to node-20.1.0: no stored pass may be reused.
        fs::write(&winner, format!("{}\n", node_a.display())).unwrap();
        let d2 = fixture.claim("run2");
        let mut run2 = fixture.run(&d2, &langs);
        let decided = run2.decide_all(&fixture.asked(&["b.t1"]));
        assert!(
            decided.reused.is_empty(),
            "returning to A after a B pass must never reuse: {:?}",
            decided.reused.keys().collect::<Vec<_>>()
        );
    }

    /// Under a `wrap` a program is asked for with the variables that the `wrap` sets. A worker asks
    /// with the same ones before it takes the coordinator's look, and takes none when the `wrap`
    /// itself sets another value by then.
    #[test]
    fn a_worker_behind_a_wrap_refuses_the_look_when_the_manager_or_the_wrap_changed() {
        for changes in ["", "winner", "flavour"] {
            let mut fixture = Fixture::new(
                &[("a.txt", "ok\n")],
                &[(
                    "boundaries/b.yaml",
                    &command("t1", "run: [ruby], wrap: [inside]"),
                )],
            );
            let ruby = ["one", "two"]
                .map(|name| fixture.program(&format!("installs/{name}/ruby"), "#!/bin/sh\n"));
            let beside = fixture.dir.path().to_owned();
            fs::write(beside.join("winner"), format!("{}\n", ruby[0].display())).unwrap();
            fs::write(beside.join("flavour"), "one\n").unwrap();
            fixture.program(".rbenv/shims/ruby", "#!/bin/sh\n");
            // It answers only to a question with the variable that the `wrap` sets.
            let rbenv = format!(
                "#!/bin/sh\ntest -n \"$FLAVOUR\" || exit 1\nread -r line < '{}/winner'\necho \"$line\"\n",
                beside.display()
            );
            fixture.program(".rbenv/bin/rbenv", &rbenv);
            let inside = format!(
                "#!/bin/sh\nread -r FLAVOUR < '{}/flavour'\nexport FLAVOUR\nexec \"$@\"\n",
                beside.display()
            );
            fixture.program("bin/inside", &inside);
            fixture.search(&[".rbenv/shims", ".rbenv/bin", "bin"]);
            let langs = Languages::new();
            let asked = fixture.asked(&["b.t1"]);

            let claim = fixture.claim("coordinator");
            let mut coordinator = fixture.run(&claim, &langs);
            coordinator.record_shared_metadata();
            let _ = coordinator.decide_all(&asked);
            let handoff = coordinator.before_handoff().expect("a look to hand over");

            match changes {
                "winner" => fs::write(beside.join(changes), format!("{}\n", ruby[1].display())),
                "flavour" => fs::write(beside.join(changes), "two\n"),
                _ => Ok(()),
            }
            .unwrap();
            let claim = fixture.claim("worker");
            let mut worker = fixture.run(&claim, &langs);
            worker.with_before_handoff(handoff);
            let took = worker.try_apply_handoff(&asked, &mut Decided::default());
            assert_eq!(took, changes.is_empty(), "{changes:?} changed");
        }
    }

    #[test]
    fn u2_worker_verifies_only_its_own_directory_manager_checks() {
        let mut fixture = Fixture::new(
            &[("pkg-a/a.txt", "a\n"), ("pkg-b/b.txt", "b\n")],
            &[
                (
                    "boundaries/a.yaml",
                    "paths: ['pkg-a/**']\n\
                     custom: { t: { type: test, run: [node], root: pkg-a, reads: [] } }\n",
                ),
                (
                    "boundaries/b.yaml",
                    "paths: ['pkg-b/**']\n\
                     custom: { t: { type: test, run: [node], root: pkg-b, reads: [] } }\n",
                ),
            ],
        );
        let node_a = fixture.program("installs/node-a", "#!/bin/sh\nexit 0\n");
        let node_b = fixture.program("installs/node-b", "#!/bin/sh\nexit 0\n");

        // Fake mise records its cwd on every invocation and reads `<cwd>/../winner-<dir>`.
        let beside = fixture.dir.path().to_owned();
        let calls_log = beside.join("cwd-calls.log");
        let winner_a = beside.join("winner-pkg-a");
        let winner_b = beside.join("winner-pkg-b");
        fs::write(&winner_a, format!("{}\n", node_a.display())).unwrap();
        fs::write(&winner_b, format!("{}\n", node_a.display())).unwrap();
        fixture.mise(&format!(
            "use std::io::Write;\n\
             fn main() {{\n\
                 if std::env::args().nth(1).as_deref() == Some(\"config\") {{ return print!(\"[]\"); }}\n\
                 let cwd = std::env::current_dir().unwrap();\n\
                 let name = cwd.file_name().unwrap().to_string_lossy().into_owned();\n\
                 let mut f = std::fs::OpenOptions::new().create(true).append(true).open({:?}).unwrap();\n\
                 if std::env::args().nth(1).as_deref() == Some(\"which\") {{ writeln!(f, \"{{name}}\").unwrap(); }}\n\
                 let w = std::path::Path::new({:?}).join(format!(\"winner-{{name}}\"));\n\
                 print!(\"{{}}\", std::fs::read_to_string(w).unwrap());\n\
             }}\n",
            calls_log, beside
        ));
        let langs = Languages::new();

        let d1 = fixture.claim("coord");
        let mut coord = fixture.run(&d1, &langs);
        coord.record_shared_metadata();
        let _ = coord.decide_all(&fixture.asked(&["a.t", "b.t"]));
        let bytes = coord
            .before_handoff()
            .expect("exports handoff")
            .to_bytes()
            .expect("encode");

        // Switch only pkg-b's selection and clear the log: a worker for `a.t` must verify only
        // `pkg-a` (1 call, not 2) and must still accept its own handoff.
        fs::write(&winner_b, format!("{}\n", node_b.display())).unwrap();
        fs::write(&calls_log, "").unwrap();

        let dw = fixture.claim("worker-ta");
        let mut worker = fixture.run(&dw, &langs);
        worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
        let mut decided = Decided::default();
        assert!(
            worker.try_apply_handoff(&fixture.asked(&["a.t"]), &mut decided),
            "unrelated switch in pkg-b must not discard `a.t`'s valid handoff"
        );
        let calls: Vec<String> = fs::read_to_string(&calls_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            calls,
            vec!["pkg-a".to_owned()],
            "the worker for `a.t` must verify only pkg-a's manager check, not pkg-b's"
        );
    }

    /// Asks `tool`, which its runner starts with a variable of its own.
    struct Asks;

    impl Language for Asks {
        fn runs(&self, _: &TargetConfig) -> bool {
            true
        }

        fn runner<'a>(
            &'a self,
            _: &'a TargetConfig,
            _: Schedule<'a>,
        ) -> Option<Box<dyn Runner + 'a>> {
            None
        }

        fn tool_start(&self, _: &TargetConfig) -> ToolStart {
            ToolStart {
                env: &[("CI", "true")],
                ..ToolStart::default()
            }
        }

        fn pass_inputs(
            &self,
            root: &Path,
            _: &TargetConfig,
            _: &BTreeMap<String, String>,
            ask: &Ask<'_>,
        ) -> Option<Result<PassInputs, String>> {
            let said = ask(&ToolQuery::new("tool", ["--version"], root));
            Some(said.map(|said| PassInputs {
                facts: vec![Fact::plain("tool", said)],
                ..PassInputs::default()
            }))
        }
    }

    /// A worker takes the coordinator's answer of what its target's `wrap` sets and does not start the
    /// `wrap` for its key before its commands. It asks once after them, and stores no pass when the
    /// tool is another one then. The coordinator asks twice, because nobody knows whether the value
    /// of `INSIDE` stays.
    #[test]
    fn a_worker_asks_the_tool_under_the_wrap_only_after_its_commands() {
        let mut fixture = Fixture::vitest_inside();
        let (log, chosen) = (
            fixture.dir.path().join("starts"),
            fixture.dir.path().join("chosen"),
        );
        fs::write(&chosen, "1\n").unwrap();
        // It chooses the tool by a file that no key holds, as a version manager can.
        let inside = format!(
            "#!/bin/sh\nread -r INSIDE < '{}'\nexport INSIDE\necho $INSIDE$CI >> '{}'\nexec \"$@\"\n",
            chosen.display(),
            log.display()
        );
        fixture.program("bin/tool", "#!/bin/sh\necho \"tool $INSIDE\"\n");
        fixture.program("bin/inside", &inside);
        fixture.search(&["bin"]);
        let langs = Languages::new().with(&Asks);
        let asked = fixture.asked(&["b.t"]);
        let d1 = fixture.claim("coord");
        let mut coord = fixture.run(&d1, &langs);
        coord.record_shared_metadata();
        let _ = coord.decide_all(&asked);
        let handoff = coord.before_handoff().expect("the look");
        let bytes = handoff.to_bytes().expect("encode");
        let starts = || fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(starts(), "1true\n1true\n");

        for (name, release, stored) in [("another", "2", false), ("same", "1", true)] {
            fs::remove_file(&log).unwrap();
            let folder = fixture.claim(name);
            let mut worker = fixture.run(&folder, &langs);
            worker.with_shared_metadata(coord.shared_metadata());
            worker.with_before_handoff(BeforeHandoff::from_bytes(&bytes).expect("decode"));
            assert!(worker.try_apply_handoff(&asked, &mut Decided::default()));
            assert!(!log.exists(), "{name}: {}", starts());
            fs::write(&chosen, format!("{release}\n")).unwrap();
            let finished = worker.finish(&passing_report(&["b.t"]), Ok(()));
            let why = &finished.notes["b.t"].why;
            assert_eq!(why.contains("a verified pass was stored"), stored, "{why}");
            assert_eq!(starts(), format!("{release}true\n"), "{name}");
        }
    }

    /// A plan starts nothing of the project's own, and a `wrap` can start a container.
    #[test]
    fn a_look_for_a_plan_does_not_start_the_wrap() {
        let mut fixture = Fixture::vitest_inside();
        let started = fixture.dir.path().join("started");
        fixture.program("bin/tool", "#!/bin/sh\necho tool\n");
        let inside = format!("#!/bin/sh\ntouch '{}'\nexec \"$@\"\n", started.display());
        fixture.program("bin/inside", &inside);
        fixture.search(&["bin"]);
        let langs = Languages::new().with(&Asks);
        let asked = fixture.asked(&["b.t"]);
        for selecting in [true, false] {
            let folder = fixture.claim(if selecting { "plan" } else { "run" });
            let mut run = fixture.run(&folder, &langs);
            run.selecting = selecting;
            assert!(run.decide_all(&asked).reused.is_empty());
            assert_eq!(started.exists(), !selecting);
        }
    }
}

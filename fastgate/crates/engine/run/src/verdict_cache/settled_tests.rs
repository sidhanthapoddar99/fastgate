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
    ) -> Option<SettledAnswer> {
        let lists = query
            .args
            .last()
            .is_some_and(|words| words.ends_with("/list"));
        if !lists {
            return Some(SettledAnswer::default());
        }
        Some(SettledAnswer {
            folders: vec![query.cwd.join("pkg")],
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
    assert!(
        go.ran("env") >= 4,
        "confirmation must re-ask settings fresh (ran env {} times)",
        go.ran("env")
    );
}

#[test]
fn out_of_scope_file_edit_during_run_asks_list_again() {
    let checkout = Checkout::new();
    let root = checkout.loaded.root.clone();
    fs::create_dir_all(root.join("other")).unwrap();
    fs::write(root.join("other/lib.go"), "package other\n").unwrap();
    super::tests::committed_checkout(&root);
    let edit_outside_boundary =
        || fs::write(root.join("other/lib.go"), "package other\n// edited\n").unwrap();
    let (ran, why) = checkout.run("first", edit_outside_boundary);
    assert_eq!(
        ran.0, 2,
        "editing an out-of-scope file must ask list again instead of reusing: {why}"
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

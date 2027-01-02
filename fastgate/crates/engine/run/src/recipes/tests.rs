//! What runs, what is kept, and what is told, with real commands in a small project.

use super::{Blocks, Making, Moment};
use crate::language::Languages;
use crate::process::redact::Redactor;
use fastgate_base::fs::claimed::Claimed;
use fastgate_base::test_git::git;
use fastgate_exec::process::capture::Session;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load, test_project};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A recipe by the name and the text of its file.
type Recipe = (&'static str, String);

/// A project whose recipes note each of their runs in a file beside it, which they call `RAN`.
struct Project {
    dir: tempfile::TempDir,
    loaded: Loaded,
    home: Home,
    project: ProjectId,
    runs: AtomicUsize,
}

impl Project {
    /// The check `all.t` waits for the recipes `named`, the entries of a list.
    fn new(recipes: &[Recipe], named: &str, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let ran = dir.path().join("ran");
        let all = format!(
            "paths: ['**']\ncustom:\n  \
             t: {{ type: test, run: ['true'], reads: [], recipes: [{named}] }}\n"
        );
        let recipes = recipes.iter().map(|(name, text)| {
            let text = text.replace("RAN", ran.to_str().unwrap());
            (format!("recipes/{name}.yaml"), text)
        });
        let recipes: Vec<_> = recipes.collect();
        let mut config = vec![("boundaries/all.yaml", all.as_str())];
        config.extend(recipes.iter().map(|(name, text)| (&**name, &**text)));
        test_project::write(&root, &config);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone())));
        let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
        git(&root, &["init", "--quiet"]);
        Self {
            home: Home::fixture(dir.path().join("home")),
            project: ProjectId::from_git_common_dir(&root.join(".git")),
            loaded,
            dir,
            runs: AtomicUsize::new(0),
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.loaded.root.join(path)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.path(path), text).unwrap();
    }

    fn with<T>(&self, grant: Option<&str>, look: impl FnOnce(&Blocks<'_>) -> T) -> T {
        let languages = Languages::new().under(grant.map(str::to_owned));
        let store = (&self.home, &self.project);
        let blocks = Blocks::open(&self.loaded, store, &languages);
        look(&blocks.expect("the home takes records"))
    }

    /// Makes every block as one run, and gives the blocks that ran, sorted, a failed one with `!`
    /// and its reason.
    fn make(&self) -> Vec<String> {
        let grant = format!("grant-{}", self.runs.fetch_add(1, Ordering::Relaxed));
        self.make_under(&grant, false)
    }

    fn make_under(&self, grant: &str, fresh: bool) -> Vec<String> {
        let ran = self.dir.path().join("ran");
        let _ = std::fs::remove_file(&ran);
        let logs = self.runs.fetch_add(1, Ordering::Relaxed);
        let dir = Claimed::claim(&self.dir.path().join(format!("logs-{logs}"))).unwrap();
        let session = Session::new().unwrap();
        let making = Making {
            folders: None,
            session: &session,
            check: &|_, _, allow| allow(),
            cleanup_check: &|_, _, allow| allow(),
            dir: &dir,
            redactor: &Redactor::default(),
            env: &|_| Vec::new(),
            width: 4,
            fresh,
            stopped: &|| false,
        };
        let reports = self.with(Some(grant), |blocks| {
            let mut moment = Moment::default();
            let due = blocks.due(["all.t"], (fresh, &moment));
            blocks
                .make(&due, &making, (&|_, _| {}, &mut moment), None, None)
                .unwrap()
        });
        let failed = reports.iter().filter(|report| !report.passed);
        let log = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
        let failed = failed.map(|report| {
            let why = report
                .why
                .clone()
                .unwrap_or_else(|| log(&report.log).trim().to_owned());
            format!("!{}: {why}", report.name)
        });
        let ran = log(&ran);
        let mut all: Vec<String> = ran.lines().map(str::to_owned).chain(failed).collect();
        all.sort();
        all
    }

    fn due(&self) -> Vec<(String, String)> {
        // Whatever the clock says, a file of this moment is too new to be vouched for by its times.
        self.with(None, |blocks| {
            blocks.due(["all.t"], (false, &Moment::default()))
        })
        .into_iter()
        .collect()
    }
}

/// A recipe that notes its name and copies its first word of `reads` to `out`.
fn copies(name: &'static str, from: &str, out: &str, more: &str) -> Recipe {
    let text = format!(
        "run: [[sh, -c, 'echo {name} >> RAN; head -n 1 {from} > {out}']]\nwrites: [{out}]\n{more}\n"
    );
    (name, text)
}

fn chain() -> Project {
    let recipes = [
        copies("a", "in", "a.out", "reads: [in]"),
        copies("b", "a.out", "b.out", "recipes: [a]\nreads: [b.in]"),
        copies("other", "in2", "other.out", "reads: [in2]"),
    ];
    let files = [("in", "one\n"), ("in2", "two\n"), ("b.in", "")];
    Project::new(&recipes, "b, other", &files)
}

const NONE: [&str; 0] = [];

mod code;
mod looked;
#[cfg(all(test, unix))]
mod made;
mod moments;
mod parts;
mod requested;
mod scripts;
mod spelled;

#[test]
fn a_block_runs_again_only_when_what_it_builds_on_or_what_it_made_moved() {
    if crate::test_process::reran() {
        return;
    }
    let project = chain();
    assert_eq!(project.make(), ["a", "b", "other"]);
    assert_eq!(project.make(), NONE);
    assert_eq!(project.due(), []);
    // The first line decides what `a` makes, so the second one spares all behind it.
    project.write("in", "one\nmore\n");
    let due = project.due();
    assert_eq!(due[0], ("a".into(), "`in` changed".into()));
    assert_eq!(due[1].1, "`a`, which it waits for, runs first");
    assert_eq!(project.make(), ["a"]);
    project.write("in", "other\n");
    assert_eq!(project.make(), ["a", "b"]);
    assert_eq!(
        std::fs::read_to_string(project.path("b.out")).unwrap(),
        "other\n"
    );
    project.write("b.out", "edited\n");
    assert_eq!(project.make(), ["b"]);
    std::fs::remove_file(project.path("other.out")).unwrap();
    assert_eq!(
        project.due(),
        [(
            "other".into(),
            "`other.out`, which it makes, is not there".into()
        )]
    );
    assert_eq!(project.make(), ["other"]);
    assert_eq!(project.make_under("fresh", true), ["a", "b", "other"]);
    assert_eq!(
        project.make_under("fresh", true),
        NONE,
        "once for one grant"
    );
}

#[test]
fn a_block_records_made_diff_only_when_its_output_changes() {
    if crate::test_process::reran() {
        return;
    }
    let project = chain();
    assert_eq!(project.make(), ["a", "b", "other"]);
    // Same first line -> identical output -> no diff recorded.
    project.write("in", "one\nmore\n");
    assert_eq!(project.make(), ["a"]);
    let same = project.with(None, |blocks| blocks.last_diff("a", &Moment::default()));
    assert_eq!(same, None, "identical output leaves no diff");
    // Different first line -> modified output recorded in last_diff.
    project.write("in", "other\n");
    assert_eq!(project.make(), ["a", "b"]);
    let diff = project
        .with(None, |blocks| blocks.last_diff("a", &Moment::default()))
        .expect("diff recorded");
    assert_eq!(diff.modified, vec!["a.out"]);
    assert_eq!(diff.modified_count, 1);
    assert_eq!(diff.added_or_removed, 0);
}

#[test]
fn a_failed_command_stops_the_later_ones_and_what_waits_for_the_block() {
    if crate::test_process::reran() {
        return;
    }
    let run = "run:\n- [sh, -c, 'echo a1 >> RAN']\n- [sh, -c, 'echo no; exit 3']\n\
               - [sh, -c, 'echo a3 >> RAN']\nwrites: [a.out]\nreads: [in]\n";
    let recipes = [
        ("a", run.to_owned()),
        copies("b", "in", "b.out", "recipes: [a]\nreads: [in]"),
        copies("c", "in", "c.out", "reads: [in]"),
    ];
    let project = Project::new(&recipes, "b, c", &[("in", "one\n")]);
    let ran = project.make_under("g", false);
    assert_eq!(ran, ["!a: no\n`sh` ended with status 3", "a1", "c"]);
    let blocked = project
        .with(Some("g"), |blocks| {
            blocks.blocked("all.t", &Moment::default())
        })
        .unwrap();
    assert_eq!(blocked.block, "a");
    assert!(blocked.log.ends_with("recipe.a.log"), "{blocked:?}");
    let later = project.make();
    assert_eq!(
        later,
        ["!a: no\n`sh` ended with status 3", "a1"],
        "`c` is kept"
    );
}

#[test]
fn a_good_end_without_the_files_that_it_names_is_a_failure() {
    if crate::test_process::reran() {
        return;
    }
    let makes = |run: &str, writes: &str| format!("run: [{run}]\nwrites: ['{writes}']\n");
    let recipes = [
        ("a", makes("['true']", "a.out")),
        ("b", makes("[sh, -c, 'echo x > x.a.b']", "*.b")),
        ("c", makes("['true']", "*.a.?")),
    ];
    let project = Project::new(&recipes, "a, b", &[]);
    assert_eq!(
        project.make(),
        [
            "!a: `a.out`, which it makes, is not there",
            "!b: both b and c write `x.a.b`; one block makes a file",
        ]
    );
}

#[test]
fn independent_blocks_run_side_by_side() {
    if crate::test_process::reran() {
        return;
    }
    // Each waits until the other has started, which one after the other never ends well.
    let meets = |own: &'static str, other: &str| {
        let text = format!(
            "run: [[sh, -c, 'touch RAN.{own}; n=0; until [ -e RAN.{other} ]; do n=$((n+1)); \
             [ $n -lt 200 ] || exit 1; sleep 0.05; done; echo {own} > {own}.out']]\n\
             writes: [{own}.out]\nreads: [in]\n"
        );
        (own, text)
    };
    let recipes = [meets("a", "b"), meets("b", "a")];
    let project = Project::new(&recipes, "a, b", &[("in", "")]);
    if !Session::new().unwrap().can_overlap() {
        return;
    }
    assert_eq!(project.make(), NONE);
    assert_eq!(project.due(), []);
}

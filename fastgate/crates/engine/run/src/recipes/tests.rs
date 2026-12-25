//! What runs, what is kept, and what is told, with real commands in a small project.

use super::{Blocks, Making};
use crate::language::Languages;
use crate::process::redact::Redactor;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::Session;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A project whose blocks note each of their runs in a file beside it.
struct Project {
    dir: tempfile::TempDir,
    loaded: Loaded,
    home: Home,
    project: ProjectId,
    runs: AtomicUsize,
}

impl Project {
    fn new(recipes: &str, files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let ran = dir.path().join("ran");
        write(
            "fastgate.toml",
            &recipes.replace("RAN", ran.to_str().unwrap()),
        );
        write(".fastgate/boundaries/all.toml", "paths = ['**']\n");
        files.iter().for_each(|(path, text)| write(path, text));
        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join("fastgate.toml"),
        )));
        let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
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
            session: &session,
            check: &|_, _, allow| allow(),
            dir: &dir,
            redactor: &Redactor::default(),
            env: &[],
            width: 4,
            fresh,
            stopped: &|| false,
        };
        let reports = self.with(Some(grant), |blocks| {
            blocks.make(&["t"], &making, &|_, _| {})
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
        self.with(None, |blocks| blocks.due(["t"], false))
            .into_iter()
            .collect()
    }
}

/// A block that notes its name and copies its first word of `reads` to `out`.
fn copies(name: &str, from: &str, out: &str, more: &str) -> String {
    format!(
        "[recipe.\"{name}\"]\nrun = [['sh', '-c', 'echo {name} >> RAN; head -n 1 {from} > {out}']]\n\
         writes = ['{out}']\n{more}\n"
    )
}

/// The targets of a project, which read what `recipes` make.
fn target(recipes: &str) -> String {
    format!("[target.t]\nrunner = 'command'\ncommand = ['true']\nrecipes = {recipes}\n")
}

fn chain() -> Project {
    let recipes = copies("a", "in", "a.out", "reads = ['in']")
        + &copies(
            "b",
            "a.out",
            "b.out",
            "depends-on = ['a']\nreads = ['b.in']",
        )
        + &copies("other", "in2", "other.out", "reads = ['in2']");
    let target = target("['b', 'other']");
    Project::new(
        &recipes,
        &[
            ("in", "one\n"),
            ("in2", "two\n"),
            ("b.in", ""),
            (
                ".fastgate/boundaries/all.toml",
                &format!("paths = ['**']\n{target}"),
            ),
        ],
    )
}

const NONE: [&str; 0] = [];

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
fn only_the_part_of_a_large_copy_that_a_block_names_counts_for_it() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['part', 'whole']"));
    let recipes = "[recipe.copy]\nrun = [['sh', '-c', 'echo copy >> RAN; cp -r src/. out']]\n\
                   reads = ['src/**']\nwrites = ['out/**']\n"
        .to_owned()
        + &copies(
            "part",
            "out/a",
            "part.out",
            "depends-on = ['copy']\nreads = ['out/a']",
        )
        + &copies(
            "whole",
            "out/a",
            "whole.out",
            "depends-on = ['copy']\nreads = ['in']",
        );
    let files = [
        ("in", ""),
        ("out/.keep", ""),
        ("src/a", "a\n"),
        ("src/b", "b\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    assert_eq!(project.make(), ["copy", "part", "whole"]);
    project.write("src/b", "other\n");
    assert_eq!(project.make(), ["copy", "whole"]);
    project.write("src/a", "other\n");
    assert_eq!(project.make(), ["copy", "part", "whole"]);
}

#[test]
fn an_input_that_was_written_while_the_block_ran_has_it_run_again() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['a']"));
    let recipe = "[recipe.a]\nrun = [['sh', '-c', 'echo a >> RAN; cp in a.out; echo b > in']]\n\
                  reads = ['in']\nwrites = ['a.out']\n";
    let files = [
        ("in", "one\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(recipe, &files);
    assert_eq!(project.make(), ["a"]);
    // The old content is back, but the block may have read the other one.
    project.write("in", "one\n");
    let why = "a file that it depends on was written while it last ran";
    assert_eq!(project.due(), [("a".into(), why.into())]);
}

#[test]
fn a_failed_command_stops_the_later_ones_and_what_waits_for_the_block() {
    if crate::test_process::reran() {
        return;
    }
    let recipes =
        "[recipe.a]\nrun = [['sh', '-c', 'echo a1 >> RAN'], ['sh', '-c', 'echo no; exit 3'], \
                   ['sh', '-c', 'echo a3 >> RAN']]\nwrites = ['a.out']\nreads = ['in']\n"
            .to_owned()
            + &copies("b", "in", "b.out", "depends-on = ['a']\nreads = ['in']")
            + &copies("c", "in", "c.out", "reads = ['in']");
    let boundary = format!("paths = ['**']\n{}", target("['b', 'c']"));
    let files = [
        ("in", "one\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    let ran = project.make_under("g", false);
    assert_eq!(ran, ["!a: no\n`sh` ended with status 3", "a1", "c"]);
    let blocked = project
        .with(Some("g"), |blocks| blocks.blocked("t"))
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
    let boundary = format!("paths = ['**']\n{}", target("['a', 'b']"));
    let recipes = "[recipe.a]\nrun = [['true']]\nwrites = ['a.out']\n\
                   [recipe.b]\nrun = [['sh', '-c', 'echo x > x.a.b']]\nwrites = ['*.b']\n\
                   [recipe.c]\nrun = [['true']]\nwrites = ['*.a.?']\n";
    let project = Project::new(recipes, &[(".fastgate/boundaries/all.toml", &boundary)]);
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
    let meets = |own: &str, other: &str| {
        format!(
            "[recipe.{own}]\nrun = [['sh', '-c', 'touch RAN.{own}; n=0; until [ -e RAN.{other} ]; do \
             n=$((n+1)); [ $n -lt 200 ] || exit 1; sleep 0.05; done; echo {own} > {own}.out']]\n\
             writes = ['{own}.out']\nreads = ['in']\n"
        )
    };
    let boundary = format!("paths = ['**']\n{}", target("['a', 'b']"));
    let recipes = meets("a", "b") + &meets("b", "a");
    let files = [
        ("in", ""),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    if !Session::new().unwrap().can_overlap() {
        return;
    }
    assert_eq!(project.make(), NONE);
    assert_eq!(project.due(), []);
}

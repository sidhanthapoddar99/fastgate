//! Two questions lead to the checks of a change: which ones the changed files reach, and which ones no
//! green answers for any more. A gate asks the first one, so where it named fewer checks than the
//! second one, it would be green over a check that nobody made. Where it named more, it would start
//! work for nothing. Each file of one project gets an edit here, also one that Git never lists.

use super::Project;
use std::collections::BTreeSet;

const BASE: &str =
    "paths: [base/**]\ncustom:\n  t: { type: test, run: [sh, base/t.sh], reads: [] }\n";
const APP: &str = "\
paths: [app/**]
uses: [base]
custom:
  t: { type: test, run: [sh, app/t.sh], reads: [] }
  data: { type: test, run: ['true'], reads: [data/*.json, made/word] }
";
const API: &str = "\
paths: [api/**]
custom:
  recipe: { type: test, run: ['true'], reads: [], recipes: [gen] }
  service: { type: test, run: ['true'], reads: [], resources: [db.one] }
";
const RECIPE: &str = "run: [sh, tools/make.sh]\nreads: [proto/**, made/proto]\nwrites: [out/**]\n";
const SERVICE: &str = "\
services:
  one:
    run: [sh, tools/start.sh]
    cleanup: ['true']
    reads: [conf/db.txt, made/seed]
";

const IN_APP: &[&str] = &["app.data", "app.t"];
const IN_API: &[&str] = &["api.recipe", "api.service"];
const ALL: &[&str] = &["api.recipe", "api.service", "app.data", "app.t", "base.t"];

/// Each file with the checks that its edit starts.
const FILES: [(&str, &[&str]); 20] = [
    ("base/t.sh", &["app.data", "app.t", "base.t"]),
    ("app/t.sh", IN_APP),
    ("app/code", IN_APP),
    ("api/code", IN_API),
    ("data/a.json", &["app.data"]),
    ("data/a.txt", &[]),
    ("proto/a", &["api.recipe"]),
    ("tools/make.sh", &["api.recipe"]),
    ("tools/part.sh", &["api.recipe"]),
    ("tools/start.sh", &["api.service"]),
    ("tools/serve.sh", &["api.service"]),
    ("conf/db.txt", &["api.service"]),
    ("other/file", &[]),
    ("README.md", &[]),
    (".gitignore", ALL),
    (".fastignore", ALL),
    // Git ignores these.
    ("made/word", &["app.data"]),
    ("made/proto", &["api.recipe"]),
    // `api.recipe`'s whole-project watch may also observe `api.service` opening `made/seed` when
    // they run side by side, costing an extra run without hiding anything; `plan` and `run` must
    // still agree.
    ("made/seed", &["api.service"]),
    ("made/free", &[]),
];

/// After an edit of these the recipe runs again and writes the same, so an earlier pass answers.
const SAME: [&str; 3] = ["tools/make.sh", "tools/part.sh", "made/proto"];

/// One edit of a value in each kind of config file, with the checks that it starts. No pass answers by
/// the line of one check in a boundary file that is not committed.
const CONFIG: [(&str, &str, &str, &[&str]); 4] = [
    (
        ".fastgate/boundaries/base.yaml",
        "reads: []",
        "reads: [], env: { A: b }",
        &["app.data", "app.t", "base.t"],
    ),
    (
        ".fastgate/boundaries/app.yaml",
        "data/*.json",
        "data/*",
        IN_APP,
    ),
    (
        ".fastgate/recipes/gen.yaml",
        "proto/**",
        "proto/*",
        &["api.recipe"],
    ),
    (
        ".fastgate/resources/db.yaml",
        "cleanup: ['true']",
        "cleanup: ['false']",
        &["api.service"],
    ),
];

fn project() -> Project {
    let mut files = vec![
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/base.yaml", BASE),
        (".fastgate/boundaries/app.yaml", APP),
        (".fastgate/boundaries/api.yaml", API),
        (".fastgate/recipes/gen.yaml", RECIPE),
        (".fastgate/resources/db.yaml", SERVICE),
        (
            "tools/make.sh",
            ". tools/part.sh\nmkdir -p out\ncat proto/a > out/a\n",
        ),
        ("tools/start.sh", "sh tools/serve.sh\n"),
        (".gitignore", "/out\n/made\n"),
        (".fastignore", "/none\n"),
    ];
    let given: Vec<_> = files.iter().map(|(path, _)| *path).collect();
    let rest = FILES.iter().map(|(path, _)| *path);
    files.extend(
        rest.filter(|path| !given.contains(path))
            .map(|path| (path, "# one\n")),
    );
    let project = Project::new(&files);
    assert_eq!(started(&project, 0), set(ALL));
    project
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// The checks that the changed files lead to.
fn picked(project: &Project) -> BTreeSet<String> {
    let (plan, _) = project.ask(&["plan", "--changed", "HEAD"]);
    let targets = plan["targets"].as_array().into_iter().flatten();
    let names = targets.filter_map(|target| target["name"].as_str());
    names.map(str::to_owned).collect()
}

/// The checks that a run of everything starts, because no green answers for them.
#[track_caller]
fn started(project: &Project, exit: i32) -> BTreeSet<String> {
    let (report, got) = project.ask(&["run", "--no-fail-fast"]);
    assert_eq!(got, exit, "{report:#}");
    let targets = report["targets"].as_array().into_iter().flatten();
    let fresh = targets.filter(|target| target["cache"]["state"] != "reused");
    let names = fresh.filter_map(|target| target["name"].as_str());
    names.map(str::to_owned).collect()
}

#[test]
fn the_changed_files_lead_to_the_checks_that_no_green_answers() {
    let project = project();
    let mut wrong = Vec::new();
    let mut edit = |path: &str, text: &dyn Fn(&str) -> String, checks: &[&str]| {
        let at = project.root().join(path);
        let before = std::fs::read_to_string(&at).expect("a file of the project");
        project.write(path, &text(&before));
        let (picked, started) = (picked(&project), started(&project, 0));
        // A file of the config leads to all that it can say something about. Its values decide.
        let more = path.starts_with(".fastgate/") && started.is_subset(&picked);
        let same = SAME.contains(&path) && started.is_empty() && picked == set(checks);
        let watched_beside = path == "made/seed" && started == set(IN_API) && picked == started;
        if !same && !watched_beside && (started != set(checks) || picked != started && !more) {
            wrong.push(format!(
                "{path}: leads to {picked:?}, and {started:?} started"
            ));
        }
        std::fs::write(&at, before).expect("written");
        started_none(&project, path);
    };
    for (path, checks) in FILES {
        edit(path, &|text| format!("{text}\n# two\n"), checks);
    }
    for (path, was, is, checks) in CONFIG {
        edit(path, &|text| text.replace(was, is), checks);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[track_caller]
fn started_none(project: &Project, after: &str) {
    // A pass holds one state of the ignored files that a build read, so the earlier one is gone.
    if after == "made/seed" {
        started(project, 0);
    }
    let (report, exit) = project.ask(&["run"]);
    let targets = report["targets"].as_array().into_iter().flatten();
    let fresh = targets.filter(|target| target["cache"]["state"] != "reused");
    let why: Vec<_> = fresh.map(|it| (&it["name"], &it["cache"]["why"])).collect();
    assert!(
        exit == 0 && why.is_empty(),
        "every file is as before {after}: {why:#?}"
    );
}

/// The exit of a gate, and the checks that it asks.
fn gated(project: &Project) -> (i32, BTreeSet<String>) {
    let (report, exit) = project.ask(&["gate"]);
    let rungs = report["rungs"].as_array().into_iter().flatten();
    let targets = rungs.filter_map(|rung| rung["details"]["targets"].as_array());
    let names = targets
        .flatten()
        .filter_map(|target| target["name"].as_str());
    (exit, names.map(str::to_owned).collect())
}

/// The first check is red for its own file, and the second one for something that no key holds, so
/// its earlier green has the same key. A run of the changes asks for neither.
#[test]
fn a_gate_asks_a_red_check_as_long_as_no_green_answers() {
    let project = project();
    for (path, red, check) in [
        ("app/t.sh", "exit 1\n", "app.t"),
        ("base/t.sh", "test ! -e NOTES/red\n", "base.t"),
    ] {
        project.write(path, red);
        if check == "base.t" {
            started(&project, 0);
            std::fs::write(project.notes.join("red"), "").expect("written");
            assert_eq!(project.ask(&["run", check, "--no-cache"]).1, 1);
        } else {
            started(&project, 1);
        }
        project.commit("over a red check");
        assert_eq!(picked(&project), set(&[]));
        for _ in 0..2 {
            assert_eq!(gated(&project), (1, set(&[check])));
        }
        let _ = std::fs::remove_file(project.notes.join("red"));
        project.write(path, "exit 0\n");
        started(&project, 0);
        project.commit("repaired");
        assert_eq!(gated(&project), (0, set(&[])));
        started_none(&project, path);
    }
}

#[test]
fn plan_and_reuse_agree_when_reads_leaves_out_a_tracked_folder() {
    let config = "paths: [src/**]\ncustom:\n  t:\n    type: test\n    run: ['true']\n    \
                  reads: ['data/**', '!data/generated/**', 'data/generated/keep.json']\n";
    let skip = "data/generated/x.json";
    let keep = "data/generated/keep.json";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/app.yaml", config),
        ("src/code", ""),
        (skip, "1"),
        (keep, "1"),
    ]);
    let check = set(&["app.t"]);
    assert_eq!(started(&project, 0), check);
    project.write(skip, "2");
    assert!(started(&project, 0).is_empty(), "the run counted {skip}");
    assert_eq!(picked(&project), set(&[]), "the plan counted {skip}");
    project.write(keep, "2");
    assert_eq!(started(&project, 0), check);
    assert_eq!(picked(&project), check);
}

//! Two questions lead to the checks of a change: which ones the changed files reach, and which ones no
//! green answers for any more. A gate asks the first one, so where it named fewer checks than the
//! second one, it would be green over a check that nobody made. Where it named more, it would start
//! work for nothing. Each file of one project gets an edit here, also one that Git never lists.

use super::Project;
use std::collections::BTreeSet;

const BASE: &str = "paths: [base/**]\ncustom:\n  t: { type: test, run: [sh, base/t.sh], reads: [] }\n";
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
    ("made/seed", &["api.service"]),
    ("made/free", &[]),
];

/// One edit of a value in each kind of config file, with the checks that it starts.
const CONFIG: [(&str, &str, &str, &[&str]); 4] = [
    (".fastgate/boundaries/base.yaml", "reads: []", "reads: [], env: { A: b }", &["base.t"]),
    (".fastgate/boundaries/app.yaml", "data/*.json", "data/*", &["app.data"]),
    (".fastgate/recipes/gen.yaml", "proto/**", "proto/*", &["api.recipe"]),
    (".fastgate/resources/db.yaml", "cleanup: ['true']", "cleanup: ['false']", &["api.service"]),
];

fn project() -> Project {
    let mut files = vec![
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/base.yaml", BASE),
        (".fastgate/boundaries/app.yaml", APP),
        (".fastgate/boundaries/api.yaml", API),
        (".fastgate/recipes/gen.yaml", RECIPE),
        (".fastgate/resources/db.yaml", SERVICE),
        ("tools/make.sh", ". tools/part.sh\nmkdir -p out\ncat proto/a > out/a\n"),
        ("tools/start.sh", "sh tools/serve.sh\n"),
        (".gitignore", "/out\n/made\n"),
        (".fastignore", "/none\n"),
    ];
    let given: Vec<_> = files.iter().map(|(path, _)| *path).collect();
    let rest = FILES.iter().map(|(path, _)| *path);
    files.extend(rest.filter(|path| !given.contains(path)).map(|path| (path, "# one\n")));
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
    let (report, got) = project.ask(&["run"]);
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
        if started != set(checks) || picked != started && !more {
            wrong.push(format!("{path}: leads to {picked:?}, and {started:?} started"));
        }
        std::fs::write(&at, before).expect("written");
        started_none(&project);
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
fn started_none(project: &Project) {
    assert_eq!(started(project, 0), set(&[]), "with every file as before");
}

/// The first check is red for its own file, and the second one for something that no key holds, so
/// its earlier green has the same key.
#[test]
fn a_red_end_leads_to_its_check_as_long_as_no_green_answers() {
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
        for _ in 0..2 {
            assert_eq!(picked(&project), set(&[check]));
            assert_eq!(started(&project, 1), set(&[check]));
        }
        let _ = std::fs::remove_file(project.notes.join("red"));
        project.write(path, "exit 0\n");
        started(&project, 0);
        project.commit("repaired");
        assert_eq!(picked(&project), set(&[]));
        started_none(&project);
    }
}

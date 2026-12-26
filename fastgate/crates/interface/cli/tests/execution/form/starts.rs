//! Which checks a run starts, and in which folder.

use super::Project;
use crate::common::{target, write_script};
use serde_json::Value;

/// Copies what `data/seed` holds into a folder that Git does not know.
const VIEW: &str = "echo make >> NOTES/log\nmkdir -p made/view\ncp data/seed made/view/seed\n";
const RECIPE: &str = "run: [sh, tools/view]\nreads: [data/seed]\nwrites: [made/**]\n";

/// A boundary of the file `data/<name>` with the check `run`, which notes its name.
fn noting(name: &str, more: &str) -> String {
    let script = format!("echo {name} >> NOTES/log");
    format!(
        "paths: [data/{name}]\n{more}custom:\n  \
         run: {{ type: test, run: [sh, -c, '{script}'], reads: [] }}\n"
    )
}

/// The checks of `report` by name, in order.
fn names(report: &Value) -> Vec<&str> {
    let rows = report["targets"].as_array().expect("the checks").iter();
    let mut names: Vec<_> = rows
        .map(|row| row["name"].as_str().expect("a name"))
        .collect();
    names.sort_unstable();
    names
}

/// A project with one check that starts in `root` and needs the recipe, and one that starts at the top.
fn starting_in(root: &str) -> Project {
    let boundary = format!(
        "paths: [data/**]\ncustom:\n  \
         there: {{ type: test, root: {root}, run: [sh, -c, 'cat seed >> NOTES/log'], reads: [], \
         recipes: [view] }}\n  \
         top: {{ type: test, run: [test, -f, data/seed], reads: [] }}\n"
    );
    Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/recipes/view.yaml", RECIPE),
        (".fastgate/boundaries/data.yaml", &boundary),
        ("tools/view", VIEW),
        ("data/seed", "one\n"),
        (".gitignore", "made\n"),
    ])
}

#[test]
fn run_changed_starts_exactly_the_checks_that_plan_names() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/lib.yaml", &noting("lib", "")),
        (
            ".fastgate/boundaries/api.yaml",
            &noting("api", "uses: [lib]\n"),
        ),
        (".fastgate/boundaries/web.yaml", &noting("web", "")),
        ("data/lib", ""),
        ("data/api", ""),
        ("data/web", ""),
    ]);
    project.write("data/lib", "changed");
    let (plan, exit) = project.ask(&["plan", "--changed", "main"]);
    assert_eq!(exit, 0, "{plan:#}");
    assert_eq!(names(&plan), ["api.run", "lib.run"], "{plan:#}");
    let (report, exit) = project.ask(&["run", "--changed", "main"]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(names(&report), names(&plan), "{report:#}");
    let mut noted = project.noted();
    noted.sort();
    assert_eq!(noted, ["api", "lib"], "{report:#}");
}

/// On a fresh checkout the folder is not there when the run first looks. When it is gone later, the
/// recipe makes it again, and the pass from before still holds.
#[test]
fn a_check_starts_in_a_folder_that_its_recipe_makes() {
    let project = starting_in("made/view");
    let run = |what: &str| {
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{what}: {report:#}");
        project.noted()
    };
    assert_eq!(run("a fresh checkout"), ["make", "one"]);
    assert!(run("nothing changed").is_empty());
    std::fs::remove_dir_all(project.root().join("made")).expect("removed");
    let noted = run("the folder is gone");
    assert!(noted.iter().all(|line| line == "make"), "{noted:?}");
    project.write("data/seed", "two\n");
    assert_eq!(run("the seed is new"), ["make", "two"]);
}

#[test]
fn a_check_whose_folder_nobody_makes_is_no_pass_and_names_the_folder() {
    let project = starting_in("made/never");
    let (report, exit) = project.ask(&["run", "--no-fail-fast"]);
    assert_eq!(exit, 3, "{report:#}");
    assert_eq!(
        target(&report, "data.there")["status"],
        "not_run",
        "{report:#}"
    );
    assert_eq!(
        target(&report, "data.top")["status"],
        "passed",
        "{report:#}"
    );
    let told = report["diagnostics"].to_string();
    let why = "target `data.there` cannot start in `made/never`";
    assert!(told.contains("FG6024") && told.contains(why), "{report:#}");
}

/// A tool of a language is asked its version in the folder where its tests start. The stand-in for
/// Bun answers that, writes the caches a bundler leaves and passes one test.
fn bundler() -> tempfile::TempDir {
    let bin = tempfile::tempdir().expect("a folder");
    let passed = "<testsuites tests=\"1\"><testsuite name=\"a.test.ts\" file=\"a.test.ts\" tests=\"1\">\
                  <testcase name=\"adds\" classname=\"\" time=\"0.1\" file=\"a.test.ts\"/>\
                  </testsuite></testsuites>";
    let bun = format!(
        "#!/bin/sh\ntest \"$*\" != --version || {{ echo 1.4.5; exit; }}\n\
         for word; do case $word in --reporter-outfile=*) out=${{word#*=}} ;; esac; done\n\
         mkdir -p node_modules/.vite/vitest/hash node_modules/.vite-temp\n\
         echo $$ > node_modules/.vite/vitest/hash/results.json\n\
         echo $$ > node_modules/.vite-temp/config.timestamp-$$.mjs\n\
         if test -f change; then echo changed >> a.test.ts; fi\n\
         echo 'bun test v1.4.5 (abc)'\nprintf '%s' '{passed}' > \"$out\"\n\
         printf 'a.test.ts:\\n(pass) adds\\n' >&2\n"
    );
    write_script(&bin.path().join("bun"), &bun);
    bin
}

#[test]
fn the_tests_of_a_language_start_in_a_folder_that_a_recipe_makes() {
    let bin = bundler();
    let boundary = format!(
        "language: typescript\npaths: [web/**]\nroot: made/web\nrecipes: [copy]\nlint: false\n\
         format: false\ntypecheck: false\nenv: {{ PATH: '{}:/usr/bin:/bin' }}\n\
         test: {{ unit: {{ tool: bun, reads: [made/web/**] }} }}\n",
        bin.path().display()
    );
    let copy = "run: [sh, -c, 'mkdir -p made && cp -r web made && mkdir -p made/web/node_modules']\n\
                reads: [web/**]\nwrites: [made/**]\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/recipes/copy.yaml", copy),
        (".fastgate/boundaries/web.yaml", &boundary),
        ("web/a.test.ts", "test('adds', () => {})\n"),
        ("web/package.json", "{ \"private\": true }\n"),
        (".gitignore", "made\n"),
    ]);
    let run = |checked: &str| {
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{report:#}");
        let row = target(&report, "web.unit");
        assert_eq!(row["status"], "passed", "{report:#}");
        let reused = checked == "reused";
        if !reused {
            assert_eq!(row["proof"]["checked"], checked, "{report:#}");
        }
        assert_eq!(!row["reused"].is_null(), reused, "{report:#}");
        let steps = report["steps"].as_array().expect("recipe steps");
        assert_eq!(steps.len(), usize::from(!reused), "{report:#}");
    };
    run("stored");
    run("reused");
    project.write("elsewhere.txt", "another edit");
    run("reused");
    // A rewrite of the copied source still costs the recipe and the test their passes.
    project.write("web/change", "");
    run("not_stored");
    run("not_stored");
}

/// The first check puts a folder where the log of the second one goes.
#[test]
fn a_later_check_whose_log_cannot_be_made_leaves_the_earlier_result_standing() {
    let first = "paths: [data/first]\ncustom:\n  \
                 run: { type: test, run: [sh, tools/block], reads: [] }\n";
    let second = "paths: [data/second]\ncustom:\n  \
                  run: { type: test, run: ['true'], reads: [], after: [first.run] }\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/first.yaml", first),
        (".fastgate/boundaries/second.yaml", second),
        ("data/first", ""),
        ("data/second", ""),
    ]);
    let logs = project.sample.home.path().join("fastgate/logs");
    let block = format!(
        "own=$(ls -td '{}'/*/*/ | head -1)\nmkdir \"${{own}}second.run.log\"\n",
        logs.display()
    );
    project.write("tools/block", &block);
    let (report, exit) = project.ask(&["run"]);
    assert_eq!(exit, 3, "{report:#}");
    assert_eq!(
        target(&report, "first.run")["status"],
        "passed",
        "{report:#}"
    );
    assert_eq!(
        target(&report, "second.run")["status"],
        "not_run",
        "{report:#}"
    );
}

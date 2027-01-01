//! A test that opens what a recipe makes. That counts by the recipe, so nobody has to name it, and
//! nobody is told that nothing matches when `reads` does name it.

use super::Project;
use serde_json::Value;

/// The recipe `second` waits for `first`, and the check names only `second`.
fn project() -> Project {
    let recipe = |word: &str, more: &str| {
        format!(
            "{more}run: [sh, tools/make.sh, {word}]\nreads: [data/{word}]\n\
             writes: ['made/{word}.*']\n"
        )
    };
    Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (".fastgate/recipes/first.yaml", &recipe("first", "")),
        (
            ".fastgate/recipes/second.yaml",
            &recipe("second", "recipes: [first]\n"),
        ),
        ("api/code", "1"),
        ("data/first", "1"),
        ("data/second", "1"),
        (
            "tools/make.sh",
            "mkdir -p made\ncat data/$1 > made/$1.txt\n",
        ),
        (
            "tools/test.sh",
            "cat made/first.txt made/second.txt > /dev/null\necho ran >> NOTES/log\n",
        ),
        (".gitignore", "made\n"),
    ])
}

/// The warnings about what the check reads.
fn told(report: &Value) -> Vec<&'static str> {
    let text = report.to_string();
    let codes = ["FG2048", "FG4014"].into_iter();
    codes.filter(|code| text.contains(code)).collect()
}

/// Each row has the `reads` of the check, whether they get a warning, and how many of the files that
/// the test opens lie beside the part that they name. The watch counts such a file.
#[test]
fn what_a_recipe_made_counts_and_nobody_is_warned_of_it() {
    let project = project();
    for (count, (reads, warned, beside)) in [
        (", reads: []", false, 0),
        (", reads: [made/first.txt, made/second.txt]", false, 0),
        (", reads: ['made/second.*']", false, 1),
        (", reads: [made/third.txt]", true, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let check = format!(
            "paths: [api/**]\ncustom:\n  \
             t: {{ type: test, run: [sh, tools/test.sh], recipes: [second]{reads} }}\n"
        );
        project.write(".fastgate/boundaries/api.yaml", &check);
        project.write("data/first", &format!("new {count}"));
        project.commit("other reads");
        let want: &[&str] = if warned { &["FG4014"] } else { &[] };
        let gate = |what: &str, ran: usize| {
            let (report, exit) = project.ask(&["gate", "--all"]);
            assert_eq!(exit, 0, "{reads}, {what}: {report:#}");
            assert_eq!(project.noted().len(), ran, "{reads}, {what}: {report:#}");
            assert_eq!(told(&report), want, "{reads}, {what}: {report:#}");
        };
        gate("a first run", 1);
        gate("nothing changed", 0);
        project.write("data/first", &format!("newer {count}"));
        gate("the file of the first recipe is new", 1);
        let (report, _) = project.ask(&["check"]);
        assert_eq!(told(&report), want, "{reads}: {report:#}");
        let (report, _) = project.ask(&["check", "--reads", "api.t"]);
        let files = &report["reads"]["files"];
        assert_eq!(
            files.as_array().map(Vec::len),
            Some(beside),
            "{reads}: {report:#}"
        );
        project.noted();
    }
}

/// `reads` can name a part of what one recipe makes. Then only that part counts, so `check --reads`
/// names a file beside it.
#[test]
fn an_audit_names_what_a_test_opens_beside_the_part_that_it_reads() {
    let project = project();
    let recipe = "run: [sh, -c, 'mkdir -p made; echo 1 > made/first.txt; echo 1 > made/second.txt']\n\
                  reads: []\nwrites: [made/**]\n";
    let _ = std::fs::remove_file(project.root().join(".fastgate/recipes/first.yaml"));
    project.write(".fastgate/recipes/second.yaml", recipe);
    project.write(
        ".fastgate/boundaries/api.yaml",
        "paths: [api/**]\ncustom:\n  t: { type: test, run: [sh, tools/test.sh], recipes: [second], \
         reads: [made/first.txt] }\n",
    );
    project.commit("one recipe");
    let (report, _) = project.ask(&["check", "--reads", "api.t"]);
    let files = report["reads"]["files"].as_array().expect("the files");
    let names: Vec<_> = files.iter().map(|file| &file["path"]).collect();
    assert_eq!(names, ["made/second.txt"], "{report:#}");
}

/// A recipe can leave a link to a folder of the project. Its key holds where the link leads, and what
/// the test opens behind it counts for the test itself.
#[test]
#[cfg(unix)]
fn a_change_behind_a_link_that_a_recipe_made_brings_the_test_back() {
    for (ignored, reads) in [
        ("", ", reads: []"),
        ("", ", reads: [made/**]"),
        ("shared\n", ", reads: []"),
        ("shared\n", ", reads: [made/**]"),
    ] {
        let check = format!(
            "paths: [api/**]\ncustom:\n  \
             t: {{ type: test, run: [sh, tools/test.sh], recipes: [view]{reads} }}\n"
        );
        let project = Project::new(&[
            (".fastgate/fastgate.yaml", ""),
            (
                ".fastgate/recipes/view.yaml",
                "run: [sh, tools/view.sh]\nreads: [data/view]\nwrites: [made/**]\n",
            ),
            (".fastgate/boundaries/api.yaml", &check),
            ("api/code", "1"),
            ("data/view", "1"),
            ("shared/text", "1"),
            (
                "tools/view.sh",
                "mkdir -p made\ncp data/view made/own\nln -sfn ../shared made/link\n",
            ),
            (
                "tools/test.sh",
                "cat made/link/text > /dev/null\necho ran >> NOTES/log\n",
            ),
            (".gitignore", &format!("made\n{ignored}")),
        ]);
        let gate = |what: &str, ran: usize| {
            let (report, exit) = project.ask(&["gate", "--all"]);
            let noted = project.noted().len();
            let when = format!("{ignored:?} {reads}, {what}");
            assert_eq!((exit, noted), (0, ran), "{when}: {report:#}");
        };
        gate("a first run", 1);
        gate("nothing changed", 0);
        project.write("shared/text", "2");
        gate("the file behind the link is new", 1);
    }
}

/// The files of the recipe are good, so the check behind it passes, and one warning says what is wrong.
#[test]
#[cfg(unix)]
fn a_recipe_whose_record_is_too_large_says_so_once() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/recipes/large.yaml",
            "run: [sh, tools/large.sh]\nreads: [data/large]\nwrites: [made/**]\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [sh, tools/test.sh], recipes: [large], reads: [] }\n",
        ),
        ("api/code", "1"),
        ("data/large", "1"),
        // 5,200 names of 3,400 letters.
        (
            "tools/large.sh",
            "d=$(printf %0200d 0)\nfor n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17; do\n\
             mkdir -p made/$d && cd made/$d\ndone\ntouch $(seq 5200)\n",
        ),
        ("tools/test.sh", "echo ran >> NOTES/log\n"),
        (".gitignore", "made\n"),
    ]);
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert_eq!((exit, project.noted().len()), (0, 1), "{report:#}");
    // The step says it where it happened, and the list of open warnings names it with its ID.
    let mut steps = report.clone();
    let open = steps.as_object_mut().unwrap().remove("warnings");
    let times = |doc: &str| doc.matches("\"FG6049\"").count();
    assert_eq!(times(&steps.to_string()), 1, "{report:#}");
    assert_eq!(times(&open.unwrap().to_string()), 1, "{report:#}");
    let told = report.to_string();
    let named = "the record of the recipe `large` could not be kept: it takes 17.";
    assert!(told.contains(named), "{report:#}");
}

/// Many Linux systems export a shell function for everybody, and no shell can unset such a name.
#[test]
fn names_that_no_shell_knows_stop_no_recipe() {
    let mut project = project();
    project.env = vec![("BASH_FUNC_which%%", "() { :; }"), ("my-mode", "1")];
    let check = "paths: [api/**]\ncustom:\n  \
                 t: { type: test, run: [sh, tools/test.sh], recipes: [second], reads: [] }\n";
    project.write(".fastgate/boundaries/api.yaml", check);
    project.commit("a check");
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert_eq!((exit, project.noted().len()), (0, 1), "{report:#}");
}

/// Only the recipe reads the original. The check must see each version of the copy,
/// even under a folder whose name elsewhere can mean a report or a cache.
fn copied_input(path: &str) {
    let (folder, _) = path.rsplit_once('/').unwrap();
    let recipe =
        format!("mkdir -p made/{folder}\necho fixed > made/other\ncp data/seed made/{path}\n");
    let test = format!("cat made/{path} >> NOTES/log\n");
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/recipes/view.yaml",
            "run: [sh, tools/view.sh]\nreads: [data/seed]\nwrites: [made/**]\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [sh, tools/test.sh], recipes: [view], reads: [made/**] }\n",
        ),
        ("api/code", "1"),
        ("data/seed", "one\n"),
        ("tools/view.sh", &recipe),
        ("tools/test.sh", &test),
        (".gitignore", "made\n"),
    ]);
    let run = |expected: &[&str]| {
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 0, "{report:#}");
        assert_eq!(project.noted(), expected, "{path}: {report:#}");
    };
    run(&["one"]);
    run(&[]);
    project.write("data/seed", "two\n");
    run(&["two"]);
}

#[test]
fn a_copied_source_in_a_coverage_folder_changes_the_pass() {
    copied_input("src/coverage/report.ts");
}

#[test]
fn a_vite_build_manifest_in_the_copy_changes_the_pass() {
    copied_input("dist/.vite/manifest.json");
}

#[test]
fn a_projects_own_vitest_folder_in_the_copy_changes_the_pass() {
    copied_input("web/.vitest/setup.ts");
}

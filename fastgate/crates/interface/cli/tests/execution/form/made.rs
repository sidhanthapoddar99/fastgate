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
    let codes = ["FG2048", "FG2050", "FG4014"].into_iter();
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
        (", reads: ['made/*.txt']", false, 0),
        (", reads: ['made/f*']", false, 0),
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

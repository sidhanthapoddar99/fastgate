//! A check that opens a file of a recipe and does not name the recipe. The file of an earlier run is
//! still there, and nothing makes it again.

use super::Project;

const RECIPE: &str = "run: [sh, -c, 'mkdir -p out/gen; cat seed > out/gen/x.txt; cat seed > out/gen/x']\nreads: [seed]\nwrites: [out/gen/**]\n";
const LINE: &str = "Add `recipes: [gen]`";
/// The checks that must name the recipe.
const FORGETS: [&str; 6] = [
    "api.always",
    "api.folder",
    "api.plain",
    "api.script",
    "api.silent",
    "api.words",
];

fn boundary(more: &str) -> String {
    let group = |name: &str, run: &str, more: &str| {
        format!("  {name}: {{ type: test, run: {run}{more} }}\n")
    };
    let said = format!(", reads: []{more}");
    [
        // A variable for all checks of the boundary says nothing about one of them.
        "paths: [api/**]\nenv: { MADE: '{project}/out/gen/x.txt' }\ncustom:\n".to_owned(),
        group("words", "[grep, -q, good, out/gen/x.txt]", &said),
        group("folder", "[grep, -rq, good, out/gen]", &said),
        group("script", "[sh, tools/look]", &said),
        group("plain", "[sh, tools/plain]", &said),
        group("silent", "[sh, tools/look]", more),
        group(
            "always",
            "[sh, tools/look]",
            &format!(", reuse: false{more}"),
        ),
        // Its words hide which file it opens.
        group("hides", "[sh, tools/hides]", ", reads: []"),
        // A script that knows the folder need not read there, and a plain word can be anything.
        group("other", "[sh, tools/other, gen]", ", reads: []"),
    ]
    .concat()
}

fn project() -> Project {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (".fastgate/recipes/gen.yaml", RECIPE),
        (".fastgate/boundaries/api.yaml", &boundary("")),
        ("api/code", "1"),
        ("seed", "good\n"),
        (
            "tools/look",
            "echo look >> NOTES/log\ngrep -q good out/gen/x.txt\n",
        ),
        ("tools/plain", "grep -q good out/gen/x\n"),
        ("tools/hides", "cat \"$(echo zut/gen/x.txt | tr z o)\"\n"),
        ("tools/other", "made=out/gen\necho \"$made\"\n"),
        (".gitignore", "out\n"),
    ]);
    project.write("out/gen/x.txt", "good\n");
    project.write("out/gen/x", "good\n");
    project
}

/// The error says the line to add, and the check does not start: a green one could be one over an old
/// file. With the line, it gets the new one.
#[test]
fn a_command_that_names_a_file_of_a_recipe_must_name_the_recipe() {
    let project = project();
    let (report, exit) = project.ask(&["check"]);
    let found = report["diagnostics"].as_array().into_iter().flatten();
    let causes = found.filter_map(|found| found["cause"].as_str());
    let mut told: Vec<_> = causes.filter(|cause| cause.contains(LINE)).collect();
    told.sort_unstable();
    let want = FORGETS.map(|name| format!("`{name}` names `out/gen"));
    let as_wanted = told
        .iter()
        .zip(&want)
        .all(|(cause, start)| cause.starts_with(start));
    assert!(
        exit == 2 && told.len() == want.len() && as_wanted,
        "{told:#?}"
    );
    let run = |name: &str| project.ask(&["run", name]);
    for name in FORGETS {
        let (report, exit) = run(name);
        assert_eq!(exit, 3, "{name}: {report:#}");
        assert!(report.to_string().contains(LINE), "{name}: {report:#}");
    }
    // Side by side they get their files from one look of the run.
    let (report, exit) = project.ask(&[&["run"][..], &FORGETS].concat());
    let told = report
        .to_string()
        .matches("which the recipe `gen` makes")
        .count();
    assert!(exit == 3 && told >= FORGETS.len(), "{told}: {report:#}");
    assert_eq!(project.noted(), [""; 0]);
    assert_eq!(run("api.other").1, 0);
    project.write(
        ".fastgate/boundaries/api.yaml",
        &boundary(", recipes: [gen]"),
    );
    project.commit("the checks name the recipe");
    for (seed, want) in [("good\n", 0), ("bad\n", 1)] {
        project.write("seed", seed);
        for name in FORGETS {
            let (report, exit) = run(name);
            assert_eq!(exit, want, "{name}, {seed}: {report:#}");
        }
    }
}

/// Only Linux tells which files a program opens.
#[cfg(target_os = "linux")]
mod audit {
    use super::project;

    /// A `reads` with that file would be refused, so the audit gives the line that is right.
    #[test]
    fn it_says_to_name_the_recipe_and_not_its_file() {
        let project = project();
        let (report, _) = project.ask(&["check", "--reads", "api.hides"]);
        let lines = report["reads"]["lines"].as_array().expect("the lines");
        let lines: Vec<_> = lines.iter().map(|line| &line["line"]).collect();
        assert_eq!(lines, ["recipes: [\"gen\"]"], "{report:#}");
        assert_eq!(report["reads"]["files"][0]["recipe"], "gen", "{report:#}");
    }
}

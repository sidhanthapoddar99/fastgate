//! A script that builds the name of another one when it runs. Nobody can follow it, so every file
//! counts, unless the `reads` of its recipe or its service say what it opens.

use super::Project;

#[test]
fn a_name_that_a_script_builds_makes_every_file_count_only_without_reads() {
    let service = |name: &str, reads: &str| {
        format!("  {name}:\n    run: [sh, tools/start.sh]\n    cleanup: [sh, -c, 'true']\n{reads}")
    };
    let check = |name: &str, needs: &str| {
        format!(
            "  {name}: {{ type: test, run: [sh, tools/note.sh, {name}], reads: [], {needs} }}\n"
        )
    };
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, tools/make.sh]\nreads: [data/**]\nwrites: [out/**]\n",
        ),
        (
            ".fastgate/resources/db.yaml",
            &format!(
                "services:\n{}{}",
                service("said", "    reads: [data/**]\n"),
                service("unsaid", "")
            ),
        ),
        (
            ".fastgate/boundaries/api.yaml",
            &format!(
                "paths: [api/**]\ncustom:\n{}{}{}",
                check("recipe", "recipes: [gen]"),
                check("said", "resources: [db.said]"),
                check("unsaid", "resources: [db.unsaid]")
            ),
        ),
        ("api/code", "1"),
        ("data/word", "one"),
        ("other/file", "1"),
        (
            "tools/make.sh",
            "part=$(cat data/word)\nmkdir -p out\nsh \"tools/$part.sh\" > out/made\n",
        ),
        (
            "tools/start.sh",
            "part=$(cat data/word)\nsh \"tools/$part.sh\" > /dev/null\n",
        ),
        ("tools/one.sh", "echo 1\n"),
        ("tools/note.sh", "echo $1 >> NOTES/log\n"),
        (".gitignore", "out\n"),
    ]);
    let run = || {
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{report:#}");
        let mut ran = project.noted();
        ran.sort();
        (ran, report.to_string())
    };
    assert_eq!(run().0, ["recipe", "said", "unsaid"]);
    assert_eq!(run().0, [""; 0]);
    project.write("other/file", "2");
    let (ran, report) = run();
    assert_eq!(ran, ["unsaid"]);
    let (check, _) = project.ask(&["check"]);
    for said in [report, check.to_string()] {
        assert!(
            said.contains("Name the files that it opens in `reads`"),
            "{said}"
        );
        assert!(said.contains(".unsaid` runs `tools/start.sh:"), "{said}");
        assert!(!said.contains(".said` runs `tools/start.sh:"), "{said}");
    }
    let hidden = |name: &str| project.ask(&["why", name]).0.to_string();
    assert!(hidden("api.unsaid").contains("runs `tools/start.sh:"));
    assert!(!hidden("api.said").contains("tools/start.sh:"));
}

/// Such a check counts every file, and only its own script can end that.
#[test]
fn why_names_the_line_of_a_checks_own_script_that_hides_a_name() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             open: { type: test, run: [sh, tools/run.sh], reads: [] }\n  \
             plain: { type: test, run: [sh, tools/one.sh], reads: [] }\n  \
             always: { type: test, run: [sh, tools/run.sh] }\n",
        ),
        ("api/word", "one"),
        (
            "tools/run.sh",
            "part=$(cat api/word)\nsh \"tools/$part.sh\"\n",
        ),
        ("tools/one.sh", "true\n"),
    ]);
    let why = |name: &str| project.ask(&["why", name]).0.to_string();
    let open = why("api.open");
    assert!(
        open.contains("tools/run.sh:2 computes a program name"),
        "{open}"
    );
    assert!(open.contains("Write the program's name as it is"), "{open}");
    for name in ["api.plain", "api.always"] {
        let said = why(name);
        assert!(!said.contains("FG4024"), "{said}");
    }
}

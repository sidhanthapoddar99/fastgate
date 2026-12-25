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
            // It ends long after the checks that do not wait for it.
            "part=$(cat data/word)\nsleep 1\nmkdir -p out\nsh \"tools/$part.sh\" > out/made\n",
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
    let (ran, report) = run();
    assert_eq!(ran, [""; 0], "{report}");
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

/// What the project says in `reads` holds, for a `custom` too. Only the hidden name is left to it:
/// each name that stands in a script as it is still counts.
#[test]
fn the_reads_of_a_custom_end_that_every_file_counts() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             said: { type: test, run: [sh, tools/run.sh], reads: [data/**] }\n",
        ),
        ("api/word", "one"),
        ("data/word", "1"),
        ("other/file", "1"),
        (
            "tools/run.sh",
            "part=$(cat data/word)\nsh tools/plain.sh\n\
             test $part -gt 5 && sh \"tools/$part.sh\"\ntrue\n",
        ),
        ("tools/plain.sh", "echo said >> NOTES/log\n"),
    ]);
    let run = || {
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{report:#}");
        assert!(!report.to_string().contains("FG4024"), "{report:#}");
        project.noted().len()
    };
    let planned = || {
        let (plan, _) = project.ask(&["plan", "--changed", "HEAD"]);
        plan["targets"].as_array().unwrap().len()
    };
    assert_eq!((run(), run()), (1, 0));
    project.write("other/file", "2");
    assert_eq!((planned(), run()), (0, 0));
    for counted in ["tools/plain.sh", "data/word"] {
        let old = std::fs::read_to_string(project.root().join(counted)).unwrap();
        project.write(counted, &format!("{old}\n"));
        assert_eq!((planned(), run()), (1, 1), "{counted}");
        project.commit(counted);
    }
}

/// Without `reads` it runs every time, and nobody but the script says why.
#[test]
fn why_and_check_name_the_line_of_a_checks_own_script_that_hides_a_name() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             silent: { type: test, run: [sh, tools/run.sh] }\n  \
             said: { type: test, run: [sh, tools/run.sh], reads: [] }\n  \
             plain: { type: test, run: [sh, tools/one.sh], reads: [] }\n  \
             always: { type: test, run: [sh, tools/run.sh], reuse: false }\n",
        ),
        ("api/word", "one"),
        (
            "tools/run.sh",
            "part=$(cat api/word)\nsh \"tools/$part.sh\"\nsh \"tools/$part.sh\"\n",
        ),
        ("tools/one.sh", "true\n"),
    ]);
    let why = |name: &str| project.ask(&["why", name]).0.to_string();
    let silent = why("api.silent");
    let words = "tools/run.sh:2 computes a program name, and `api.silent` has no `reads`";
    assert!(silent.contains(words), "{silent}");
    let (doc, _) = project.ask(&["why", "api.silent"]);
    assert_eq!(doc["diagnostics"].as_array().unwrap().len(), 1, "{doc}");
    for name in ["api.said", "api.plain", "api.always"] {
        let said = why(name);
        assert!(!said.contains("FG4024"), "{said}");
    }
    let (check, _) = project.ask(&["check"]);
    let check = check.to_string();
    let words = "`fastgate check --reads api.said` names the files that it opens";
    assert_eq!(check.matches(words).count(), 1, "{check}");
    assert_eq!(
        check.matches("starts a program by a name").count(),
        1,
        "{check}"
    );
}

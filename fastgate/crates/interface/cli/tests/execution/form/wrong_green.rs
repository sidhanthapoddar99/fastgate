//! An edit that makes a check red: the gate asks for that check, and no earlier pass answers for
//! it. Each table is one small project whose checks are green before every edit.

use super::Project;
use serde_json::Value;

/// What was edited, the file, its new text, and the checks that are red then.
type Edit<'a> = (&'a str, &'a str, &'a str, &'a [&'a str]);

const ALL: &str = "checks: { fail-fast: false }\n";

/// The checks of a report that failed.
fn failed(report: &Value) -> Vec<String> {
    let rungs = report["rungs"].as_array().into_iter().flatten();
    let tests = rungs.map(|rung| &rung["details"]).chain([report]);
    let targets = tests.flat_map(|at| at["targets"].as_array().into_iter().flatten());
    let red = targets.filter(|target| target["status"] == "failed");
    red.map(|target| target["name"].as_str().expect("a name").to_owned())
        .collect()
}

/// Makes each edit alone and says which of them the gate or a run answered with something else than
/// the red checks.
fn each_edit_is_seen(project: &Project, edits: &[Edit<'_>]) {
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert_eq!(exit, 0, "the start: {report:#}");
    let mut wrong = Vec::new();
    for (what, file, text, red) in edits {
        let path = project.root().join(file);
        // A file that is not there yet is a new one, and goes again.
        let before = std::fs::read_to_string(&path).ok();
        project.write(file, text);
        for command in ["gate", "run"] {
            let (report, exit) = project.ask(&[command]);
            if (failed(&report), exit) != (red.iter().map(|at| (*at).to_owned()).collect(), 1) {
                let got = failed(&report);
                wrong.push(format!(
                    "{what}: `{command}` has the exit {exit}, red {got:?}"
                ));
            }
        }
        match before {
            Some(before) => std::fs::write(path, before).expect("written"),
            None => std::fs::remove_file(path).expect("removed"),
        }
        let (report, exit) = project.ask(&["run"]);
        if exit != 0 {
            let got = failed(&report);
            wrong.push(format!("{what}, taken back: the exit {exit}, red {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_edit_of_what_a_recipe_uses_brings_its_checks_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, tools/make.sh]\nreads: [data/**]\nwrites: [out/**]\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [grep, -qx, ok1, out/made], reads: [], recipes: [gen] }\n",
        ),
        ("api/code", "1"),
        ("data/word", "ok"),
        (
            "tools/make.sh",
            ". tools/part.sh\nmkdir -p out\necho \"$(cat data/word)$PART\" > out/made\n",
        ),
        ("tools/part.sh", "PART=1\n"),
        (".gitignore", "out\n"),
    ]);
    let red: &[&str] = &["api.t"];
    each_edit_is_seen(
        &project,
        &[
            ("a file in its `reads`", "data/word", "bad", red),
            ("its script", "tools/make.sh", "echo bad > out/made\n", red),
            ("a script behind it", "tools/part.sh", "PART=2\n", red),
        ],
    );
}

#[test]
fn an_edit_of_what_a_command_names_brings_its_check_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             script: { type: test, run: [sh, tools/run.sh], reads: [] }\n  \
             make: { type: test, run: [make, -s, check], reads: [] }\n",
        ),
        ("api/code", "1"),
        ("tools/run.sh", ". tools/part.sh\ntest \"$PART\" = 1\n"),
        ("tools/part.sh", "PART=1\n"),
        ("Makefile", "check:\n\ttrue\n"),
    ]);
    let red: &[&str] = &["api.script"];
    each_edit_is_seen(
        &project,
        &[
            ("its script", "tools/run.sh", "exit 1\n", red),
            ("a script behind it", "tools/part.sh", "PART=2\n", red),
            (
                "its Makefile",
                "Makefile",
                "check:\n\tfalse\n",
                &["api.make"],
            ),
        ],
    );
}

#[test]
fn an_edit_of_what_a_service_uses_brings_its_checks_back() {
    let service = |start: &str, more: &str| {
        format!(
            "    run: {start}\n    cleanup: [sh, -c, 'true']\n    env: {{ SEEN: 'NOTES' }}\n    \
             export: [SEEN]\n{more}"
        )
    };
    let services = format!(
        "services:\n  script:\n{}  folder:\n{}",
        service("[sh, tools/start.sh]", "    reads: [data/**]\n"),
        service("[cp, -r, image, NOTES/image]", ""),
    );
    let check = |name: &str, file: &str| {
        format!(
            "  {name}: {{ type: test, run: [grep, -qx, ok1, NOTES/{file}], reads: [], \
             resources: [db.{name}] }}\n"
        )
    };
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (".fastgate/resources/db.yaml", &services),
        (
            ".fastgate/boundaries/api.yaml",
            &format!(
                "paths: [api/**]\ncustom:\n{}{}",
                check("script", "made"),
                check("folder", "image/word")
            ),
        ),
        ("api/code", "1"),
        ("data/word", "ok"),
        ("image/word", "ok1"),
        (
            "tools/start.sh",
            ". tools/part.sh\necho \"$(cat data/word)$PART\" > NOTES/made\n",
        ),
        ("tools/part.sh", "PART=1\n"),
    ]);
    let red: &[&str] = &["api.script"];
    each_edit_is_seen(
        &project,
        &[
            ("a file in its `reads`", "data/word", "bad", red),
            (
                "its script",
                "tools/start.sh",
                "echo bad > NOTES/made\n",
                red,
            ),
            ("a script behind it", "tools/part.sh", "PART=2\n", red),
            (
                "a folder that a command names",
                "image/word",
                "bad",
                &["api.folder"],
            ),
        ],
    );
}

/// pytest reads its settings and each `conftest.py` from the folder of the tests up to the main
/// folder, and a file that is new there counts as much as one that is edited.
#[cfg(unix)]
mod unix {
    use super::{ALL, Project, each_edit_is_seen};
    use std::path::Path;

    /// The project on a computer where a run gets the memory that pytest or Vitest needs.
    fn roomy(files: &[(&str, &str)]) -> Project {
        let project = Project::new(files);
        // Only the test queue reads this text, by the project's folder.
        let machine = project.root().join("fastgate.toml");
        crate::common::write_test_project(&machine, "[machine]\ncpu = '3'\nmemory = '8GiB'\n").expect("written");
        std::fs::remove_file(machine).expect("removed");
        project
    }

    #[test]
    #[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
    fn an_edit_of_pytests_settings_above_the_tests_brings_them_back() {
        let python = std::env::var("FG_PYTEST_PYTHON").expect("a Python with pytest");
        let tests = "import os\nimport warnings\n\n\ndef test_a():\n    \
                     warnings.warn(\"old\")\n    assert \"BAD\" not in os.environ\n";
        let project = roomy(&[
            (".fastgate/fastgate.yaml", ALL),
            (
                ".fastgate/boundaries/api.yaml",
                "paths: [api/**]\nlanguage: python\nlint: false\nformat: false\n",
            ),
            (".gitignore", ".venv\n__pycache__\n.pytest_cache\n"),
            (
                "pyproject.toml",
                "[tool.pytest.ini_options]\naddopts = \"-q\"\n",
            ),
            ("conftest.py", "\n"),
            ("api/tests/test_a.py", tests),
        ]);
        let programs = Path::new(&python).parent().and_then(Path::parent);
        let venv = project.root().join(".venv");
        std::os::unix::fs::symlink(programs.expect("a virtual environment"), venv).expect("a link");
        let strict = "[tool.pytest.ini_options]\nfilterwarnings = [\"error\"]\n";
        let bad = "import os\n\nos.environ[\"BAD\"] = \"1\"\n";
        let new = "[pytest]\nfilterwarnings = error\n";
        let red: &[&str] = &["api.unit"];
        each_edit_is_seen(
            &project,
            &[
                ("the settings", "pyproject.toml", strict, red),
                ("a conftest", "conftest.py", bad, red),
                ("new settings", "pytest.ini", new, red),
            ],
        );
    }

    #[test]
    #[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
    fn an_edit_of_vitests_settings_above_the_tests_brings_them_back() {
        let packages = std::env::var("FG_WEB_VITEST").expect("a node_modules folder with Vitest");
        let tests = "import { expect, test } from \"vitest\"\n\ntest(\"a\", () => {\n  \
                     expect(process.env.BAD).toBeUndefined()\n})\n";
        let config = "export default { test: { setupFiles: [\"./set-up.mjs\"] } }\n";
        let project = roomy(&[
            (".fastgate/fastgate.yaml", ALL),
            (
                ".fastgate/boundaries/web.yaml",
                "paths: [web/**]\nlanguage: javascript\nlint: false\nformat: false\n",
            ),
            (".gitignore", "node_modules\n"),
            (
                "package.json",
                "{ \"devDependencies\": { \"vitest\": \"*\" } }\n",
            ),
            ("vitest.config.mjs", config),
            ("set-up.mjs", "export {}\n"),
            ("web/a.test.mjs", tests),
        ]);
        let link = project.root().join("node_modules");
        std::os::unix::fs::symlink(packages, link).expect("a link");
        let bad = "export default { test: { env: { BAD: \"1\" } } }\n";
        let red: &[&str] = &["web.unit"];
        each_edit_is_seen(
            &project,
            &[
                ("the settings", "vitest.config.mjs", bad, red),
                (
                    "a file that they name",
                    "set-up.mjs",
                    "process.env.BAD = \"1\"\n",
                    red,
                ),
            ],
        );
    }
}

//! What the file of a language and the lines for all checks reach, and what they do not reach.

use super::{Project, lock, package};
use crate::common::LIGHT_JOBS;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};
use std::collections::BTreeSet;
use std::time::Duration;

const TYPESCRIPT: &str = ".fastgate/languages/typescript.yaml";
const JAVASCRIPT: &str = ".fastgate/languages/javascript.yaml";
const VITEST: &str = "{ \"devDependencies\": { \"vitest\": \"4.0.0\" } }\n";

fn loaded(project: &Project) -> Loaded {
    let main = project.root().join(".fastgate/fastgate.yaml");
    load(&LoadOptions::files_only(Find::File(main))).unwrap_or_else(|why| panic!("{why:#?}"))
}

/// A JavaScript boundary takes the file of TypeScript first, and its own file wins key by key.
#[test]
fn the_file_of_javascript_changes_only_javascript() {
    let boundary = |language: &str, folder: &str| {
        format!("language: {language}\npaths: [{folder}/**]\ntest: {{ unit: {{}} }}\n")
    };
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/boundaries/one.yaml",
            &boundary("typescript", "one"),
        ),
        (
            ".fastgate/boundaries/two.yaml",
            &boundary("javascript", "two"),
        ),
        ("one/package.json", VITEST),
        ("two/package.json", VITEST),
        ("one/a.test.ts", ""),
        ("two/a.test.js", ""),
    ]);
    for (typescript, javascript, expected) in [
        ("", "", [30, 30]),
        ("case-limit: 70s\n", "", [70, 70]),
        ("case-limit: 70s\n", "case-limit: 90s\n", [70, 90]),
        ("case-limit: 70s\n", "isolate: false\n", [70, 70]),
        ("", "case-limit: 90s\n", [30, 90]),
    ] {
        project.write(TYPESCRIPT, typescript);
        project.write(JAVASCRIPT, javascript);
        let loaded = loaded(&project);
        let limits = ["one.unit", "two.unit"].map(|name| loaded.config.runs[name].budget);
        let expected = expected.map(|seconds| Some(Duration::from_secs(seconds)));
        assert_eq!(limits, expected, "{typescript:?}, {javascript:?}");
    }
}

/// Recipes and services need the project's tools too, and have variables of their own.
#[test]
fn the_wrap_of_all_checks_reaches_recipes_and_services_and_their_variables_do_not() {
    let project = Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "checks: { wrap: [sh, wrap], env: { PLAIN: yes } }\n",
        ),
        (
            ".fastgate/recipes/made.yaml",
            "run: [sh, note, recipe]\nreads: [note]\nwrites: [made]\n",
        ),
        (
            ".fastgate/resources/db.yaml",
            "services:\n  s: { run: [sh, note, service], cleanup: ['true'], reads: [], \
             export: [A], env: { A: x } }\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  t: { type: test, run: [sh, note, check], reads: [], \
             recipes: [made], resources: [db] }\n",
        ),
        ("api/code", "1"),
        ("wrap", "WRAPPED=yes exec \"$@\"\n"),
        (
            "note",
            "echo \"$1 ${WRAPPED-no} ${PLAIN-no}\" >> NOTES/log\n[ \"$1\" != recipe ] || : > made\n",
        ),
    ]);
    let (report, exit) = project.ask(&["run", "api.t"]);
    assert_eq!(exit, 0, "{report:#}");
    let noted: BTreeSet<_> = project.noted().into_iter().collect();
    let expected = ["recipe yes no", "service yes no", "check yes yes"];
    assert_eq!(noted, expected.map(str::to_owned).into(), "{report:#}");
}

const LIB: &str = "#[cfg(test)]
mod tests {
    #[test]
    fn reads() {
        use std::io::Write;
        std::fs::read_to_string(\"both.json\").unwrap();
        let log = std::fs::OpenOptions::new().create(true).append(true).open(\"NOTES/log\");
        log.unwrap().write_all(b\"rust\\n\").unwrap();
    }
}
";
const TSC: &str = r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in *--listFilesOnly*) ;; *) echo types >> NOTES/log ;; esac
printf '%s\n' "$PWD/main.ts" "$PWD/both.json"
"#;

/// Two boundaries hold the same folder, each for its own language.
fn two_languages() -> Project {
    Project::new(&[
        (".fastgate/fastgate.yaml", "gate: { without: [lint] }\n"),
        (
            TYPESCRIPT,
            "tools: { typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] } }\n",
        ),
        (
            ".fastgate/boundaries/back.yaml",
            "language: rust\npaths: [app/**]\nlint: false\nformat: false\ntypecheck: false\n",
        ),
        (
            ".fastgate/boundaries/front.yaml",
            "language: typescript\npaths: [app/**]\nlint: false\nformat: false\n",
        ),
        ("app/Cargo.toml", &package("app")),
        ("app/Cargo.lock", &lock("app")),
        ("app/src/lib.rs", LIB),
        ("app/package.json", "{ \"type\": \"module\" }\n"),
        ("app/tsc", TSC),
        (
            "app/tsconfig.json",
            "{ \"files\": [\"main.ts\", \"both.json\"] }\n",
        ),
        ("app/main.ts", "export const one: number = 1;\n"),
        ("app/both.json", "{}\n"),
    ])
}

/// A file that both read asks for the checks of both.
#[test]
fn two_languages_in_one_folder_each_answer_for_what_they_read() {
    let mut project = two_languages();
    // Room for a Rust test beside a type check.
    project.env.push((LIGHT_JOBS.0, "3072"));
    let ran = |what: &str| -> BTreeSet<String> {
        let (report, exit) = project.ask(&["gate", "--all"]);
        assert_eq!(exit, 0, "{what}: {report:#}");
        project.noted().into_iter().collect()
    };
    let set = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    let both: BTreeSet<String> = set(&["rust", "types"]);
    assert_eq!(ran("first"), both);
    assert_eq!(ran("nothing changed"), set(&[]));
    // A check may count more than it reads: the tests of a package count its whole folder.
    for (file, text, least) in [
        ("app/src/lib.rs", format!("{LIB}// more\n"), set(&["rust"])),
        (
            "app/main.ts",
            "export const one: number = 2;\n".into(),
            set(&["types"]),
        ),
        ("app/both.json", "{ }\n".into(), both),
    ] {
        project.write(file, &text);
        project.commit(file);
        let ran = ran(file);
        assert!(ran.is_superset(&least), "{file}: {ran:?}");
    }
}

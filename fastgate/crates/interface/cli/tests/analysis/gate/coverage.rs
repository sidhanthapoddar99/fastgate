use super::{CONFIG, fixture, gate, git, guard_off, statuses};
use std::fs;

#[test]
fn changed_source_outside_all_boundaries_triggers_no_rung() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("outside.ts"), "export const outside = 1;\n").unwrap();
    fs::create_dir_all(root.join("app/docs")).unwrap();
    fs::write(
        root.join("app/docs/example.txt"),
        "export const example = 1;\n",
    )
    .unwrap();
    git(root, &["add", "outside.ts", "app/docs/example.txt"]);
    let report = gate(&sample, &["--changed"], 0);
    assert_eq!(
        statuses(&report),
        ["no-work", "no-work", "no-work", "passed"]
    );
    assert!(
        report["diagnostics"].to_string().contains("FG2046"),
        "{report}"
    );
}

#[test]
fn changed_source_requires_native_coverage() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    // A folder named `docs` makes no document of code.
    let files = ["app/docs/page.ts", "app/uncovered.ts"];
    fs::create_dir_all(root.join("app/docs")).unwrap();
    for file in files {
        fs::write(root.join(file), "export const outside = 1;\n").unwrap();
    }
    let uncovered = gate(&sample, &["--changed"], 3);
    assert_eq!(
        statuses(&uncovered)[..2],
        ["could-not-run", "could-not-run"]
    );
    for rung in &uncovered["rungs"].as_array().unwrap()[..2] {
        let diagnostics = rung["details"]["diagnostics"].as_array().unwrap();
        let named = |file: &str| {
            let mut faults = diagnostics.iter().filter(|d| d["code"] == "FG9016");
            faults.any(|d| {
                d["notes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|note| note == file)
            })
        };
        assert!(files.into_iter().all(named), "{rung}");
    }
}

#[test]
fn ignored_documentation_stays_no_work() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!("{CONFIG}\n[[rule]]\npaths = [\"**/*.md\"]\nignore = true\n"),
    )
    .unwrap();
    git(root, &["commit", "-qam", "scope documentation"]);
    fs::write(root.join("README.md"), "documentation only\n").unwrap();
    let doc = gate(&sample, &["--changed"], 0);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);
}

#[test]
fn rejected_typescript_config_stops_the_ladder_with_exit_one() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let tsc = root.join("app/tsc");
    let original = fs::read_to_string(&tsc).unwrap();
    fs::write(
        tsc,
        format!(
            r#"if [ "$1" != --version ] && grep -q bogus tsconfig.json; then
    printf "tsconfig.json(1,1): error TS6046: unsupported target\n"
    exit 1
fi
{original}"#
        ),
    )
    .unwrap();
    git(
        root,
        &["commit", "-qam", "allow a rejected TypeScript project"],
    );
    fs::write(
        root.join("app/tsconfig.json"),
        r#"{"compilerOptions":{"target":"bogus"}}"#,
    )
    .unwrap();
    fs::write(root.join("app/a.ts"), "export const changed = 1;\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[1..], ["failed", "not-run", "not-run"]);
    let typecheck = doc["rungs"][1].to_string();
    assert!(typecheck.contains("TS6046"));
    assert!(!typecheck.contains("FG9016"));
}

fn javascript_config(root: &str, project: &str) -> String {
    let config = CONFIG
        .replace(
            "root = \"app\"\nversion = \"7.0.2\"",
            &format!("root = \"{root}\"\nversion = \"7.0.2\""),
        )
        .replace(
            "project-file = \"tsconfig.json\"",
            &format!("project-file = \"{project}\""),
        );
    format!(
        "{config}{}",
        r#"
[[rule]]
paths = ["**/*.js"]
ignore = true

"#
    )
}

#[test]
fn javascript_coverage_normalizes_the_checker_root() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(
        root.join("app/tsconfig.scripts.json"),
        r#"{"compilerOptions":{"checkJs":true}}"#,
    )
    .unwrap();
    crate::common::write_project(
        root.join("fastgate.toml"),
        javascript_config("./app", "./tsconfig.scripts.json"),
    )
    .unwrap();
    git(
        root,
        &[
            "add",
            "fastgate.toml",
            ".fastgate",
            "app/tsconfig.scripts.json",
        ],
    );
    git(root, &["commit", "-qm", "scope a JavaScript project"]);
    fs::write(
        root.join("app/unchecked.js"),
        "// no automatic unit selected for this path\n",
    )
    .unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(statuses(&doc)[1], "could-not-run");
    let rung = &doc["rungs"][1]["details"];
    assert_eq!(rung["outcome"], "could-not-run");
    assert!(rung["diagnostics"].to_string().contains("app/unchecked.js"));
}

#[test]
fn an_opt_in_project_does_not_require_javascript_typechecking() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let checks = r#"{"compilerOptions":{"checkJs":true}}"#;
    crate::common::write(root, "scripts/tsconfig.json", checks);
    crate::common::write(root, "app/web/tsconfig.opt-in.json", checks);
    let opt_in = r#"
[target.opt-in-types]
runner = "tsc"
rung = "typecheck"
root = "app/web"
selection = "opt-in"
version = "7.0.2"
project-file = "tsconfig.opt-in.json"
"#;
    let config = javascript_config("", "scripts/tsconfig.json");
    let config = config.replace("\"./tsc\"", "\"app/tsc\"");
    crate::common::write_project(root.join("fastgate.toml"), format!("{config}{opt_in}")).unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "configure unrelated JavaScript projects"],
    );
    fs::write(root.join("app/web/vite.config.js"), "export default {};\n").unwrap();
    // No linter covers the file, so the gate is red, but not for its types.
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(
        statuses(&doc)[..2],
        ["could-not-run", "passed"],
        "{}",
        doc["rungs"]
    );
}

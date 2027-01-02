use super::{APP, PASSES, app_with, commit, fixture, gate, git, guard_off, statuses};
use crate::common::kinds::kind;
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
    let report = gate(&sample, &["--delta", "HEAD"], 0);
    assert_eq!(
        statuses(&report),
        ["no_work", "no_work", "no_work", "passed"]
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
    let uncovered = gate(&sample, &["--delta", "HEAD"], 3);
    assert_eq!(statuses(&uncovered)[1], "could_not_run");
    let rung = &kind(&uncovered, "types");
    let diagnostics = rung["diagnostics"].as_array().unwrap();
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

#[test]
fn ignored_documentation_stays_no_work() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    sample.write(".fastignore", "*.md\n");
    commit(root, "scope documentation");
    fs::write(root.join("app/README.md"), "documentation only\n").unwrap();
    let doc = gate(&sample, &["--delta", "HEAD"], 0);
    assert_eq!(statuses(&doc), ["no_work", "no_work", "no_work", "passed"]);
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
    let doc = gate(&sample, &["--delta", "HEAD"], 1);
    assert_eq!(statuses(&doc)[1..], ["failed", "not_run", "not_run"]);
    let typecheck = kind(&doc, "types").to_string();
    assert!(typecheck.contains("TS6046"));
    assert!(!typecheck.contains("FG9016"));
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
    let app = app_with(PASSES).replace("root: app\n", "root: ./app\n");
    let types = "typecheck: { project: ./app/tsconfig.scripts.json }\n";
    sample.write(APP, &(app + types));
    git(root, &["add", ".fastgate", "app/tsconfig.scripts.json"]);
    git(root, &["commit", "-qm", "scope a JavaScript project"]);
    fs::write(
        root.join("app/unchecked.js"),
        "// the project has it, and tsc names it nowhere\n",
    )
    .unwrap();
    let doc = gate(&sample, &["--delta", "HEAD"], 3);
    assert_eq!(statuses(&doc)[1], "could_not_run");
    let types = kind(&doc, "types");
    assert!(
        types["diagnostics"]
            .to_string()
            .contains("app/unchecked.js")
    );
}

#[test]
fn a_project_that_no_check_uses_does_not_require_javascript_typechecking() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let checks = r#"{"compilerOptions":{"checkJs":true}}"#;
    crate::common::write(root, "scripts/tsconfig.json", checks);
    crate::common::write(root, "app/web/tsconfig.unused.json", checks);
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "configure unrelated JavaScript projects"],
    );
    fs::write(root.join("app/web/vite.config.js"), "export default {};\n").unwrap();
    let doc = gate(&sample, &["--delta", "HEAD"], 0);
    assert!(!doc.to_string().contains("FG9016"), "{}", doc["kinds"]);
}

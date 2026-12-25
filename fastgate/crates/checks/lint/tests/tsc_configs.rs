//! A TypeScript diagnostic on the project config is evidence of a failed check.

mod composite;
mod inheritance;

use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::{Tool, Unit};

const SCRIPT: &str = r#"
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
state=$(cat state)
case "$*" in *--listFilesOnly*) preflight=yes ;; *) preflight=no ;; esac
case "$state" in
  ignored-config) file=tsconfig.json ;;
  inherited) file="$(dirname "$PWD")/shared.json" ;;
  parent-record) file=../shared.json ;;
  *) file=tsconfig.checked.json ;;
esac
case "$state" in
  empty) exit 0 ;;
  missing-diagnostic) exit 1 ;;
  malformed) echo 'incomplete diagnostic'; exit 1 ;;
  blocked|ignored-config|parent-record) echo "$file(1,2): error TS5023: Unknown compiler option."; exit 1 ;;
esac
if [ "$preflight" = no ] || [ "$state" = both ] || [ "$state" = disagree ]; then
  if [ "$state" != disagree ] || [ "$preflight" = yes ]; then
    echo "$file(1,2): error TS5023: Unknown compiler option."
    echo "$PWD/a.ts"
    exit 1
  fi
fi
echo "$PWD/a.ts"
"#;

fn project() -> (Project, Unit) {
    let p = Project::new(
        Tool::Tsc,
        &[
            ("app/a.ts", "export const value = 1;\n"),
            ("app/tsconfig.checked.json", "{}"),
            ("app/tsconfig.json", "{}"),
            ("shared.json", "{}"),
        ],
    );
    p.set("fake.sh", SCRIPT);
    let mut unit = p.unit(Tool::Tsc, &[], &[]);
    unit.project_file = Some("tsconfig.checked.json".into());
    (p, unit)
}

/// `--checkers` limits only the checkers, not the threads that read and parse.
#[test]
fn each_call_of_the_compiler_with_work_is_told_its_threads() {
    let (p, unit) = project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
echo "$GOMAXPROCS" >> threads.log
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
echo "$PWD/a.ts"
"#,
    );
    let result = p.run_with(&unit, 1);
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    let threads = std::fs::read_to_string(p.root().join("app/threads.log")).expect("log");
    assert_eq!(threads, "1\n1\n1\n");
}

#[test]
fn a_verified_config_finding_does_not_count_as_a_checked_source() {
    let (p, unit) = project();
    for (state, expected_sources) in [("normal", 1), ("both", 1), ("blocked", 0)] {
        p.set("state", state);
        p.clear_calls();
        let result = p.run(&unit);
        assert_eq!(
            result.status(),
            Status::Failed,
            "{state}: {:?}",
            result.problems()
        );
        assert_eq!(result.checked(), expected_sources, "{state}");
        assert_eq!(
            result.findings()[0].file.as_deref(),
            Some("app/tsconfig.checked.json")
        );
        assert_eq!(
            p.calls().lines().count(),
            if expected_sources == 0 { 2 } else { 4 }
        );
    }
}

#[test]
fn config_evidence_refuses_an_unselected_config_or_a_contradiction() {
    let (p, unit) = project();
    for state in [
        "ignored-config",
        "disagree",
        "malformed",
        "missing-diagnostic",
    ] {
        p.set("state", state);
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::NotRun, "{state}");
        assert_eq!(codes(&result), ["FG9004"], "{state}");
    }
    p.set("state", "empty");
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::NotRun, "{result:?}");
    assert_eq!(codes(&result), ["FG9007"]);
}

#[test]
fn a_shared_parent_config_can_supply_a_finding() {
    let (p, unit) = project();
    p.set("tsconfig.checked.json", r#"{"extends":"../shared.json"}"#);
    p.set("state", "inherited");
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert_eq!(result.checked(), 1);
    assert_eq!(result.findings()[0].file.as_deref(), Some("shared.json"));
}

#[test]
fn a_parent_step_cannot_hide_an_unverified_hop_in_the_config_chain() {
    let (p, unit) = project();
    p.set("base.json", "{}");
    let hop = p.root().join("app/hop");
    std::os::unix::fs::symlink(p.root(), hop).unwrap();
    p.set(
        "tsconfig.checked.json",
        r#"{"extends":"./hop/../base.json"}"#,
    );
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::NotRun, "{result:?}");
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(p.calls().is_empty());
}

#[test]
fn a_preferred_extends_file_that_appears_during_check_invalidates_the_receipt() {
    let (p, unit) = project();
    p.set("tsconfig.checked.json", r#"{"extends":"./base"}"#);
    p.set("base.json", "{}");
    p.set("state", "clean");
    p.set(
        "fake.sh",
        &SCRIPT.replace("state=$(cat state)", "state=$(cat state)\ncase \"$*\" in *--listFilesOnly*) ;; *) printf '{}' > base ;; esac"),
    );
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::NotRun, "{result:?}");
    assert_eq!(codes(&result), ["FG9013"]);
}

#[test]
fn javascript_program_membership_only_counts_when_check_js_is_enabled() {
    let (p, unit) = project();
    p.set(
        "a.ts",
        "import { value } from './bad.js';\nexport { value };\n",
    );
    p.set(
        "bad.js",
        "/** @type {string} */\nexport const value = 42;\n",
    );
    p.set(
        "fake.sh",
        r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
check=$(cat state)
case "$*" in
  *--showConfig*) printf '{"compilerOptions":{"allowJs":true,"checkJs":%s}}\n' "$check"; exit 0 ;;
  *--listFilesOnly*) printf '%s\n' "$PWD/a.ts" "$PWD/bad.js"; exit 0 ;;
esac
if [ "$check" = true ]; then
  echo 'bad.js(2,14): error TS2322: Type number is not assignable to type string.'
fi
printf '%s\n' "$PWD/a.ts" "$PWD/bad.js"
[ "$check" = false ]
"#,
    );
    for (check, expected, count) in [("false", Status::Passed, 1), ("true", Status::Failed, 2)] {
        p.set("state", check);
        let result = p.run(&unit);
        assert_eq!(result.status(), expected, "{result:?}");
        assert_eq!(result.checked(), count, "{result:?}");
    }
    p.set("bad.js", "// @ts-nocheck\nexport const value = 42;\n");
    let script = std::fs::read_to_string(p.root().join("app/fake.sh")).unwrap();
    p.set(
        "fake.sh",
        &script
            .replace(
                "if [ \"$check\" = true ]; then",
                "if [ \"$check\" = true ] && ! grep -q @ts-nocheck bad.js; then",
            )
            .replace("[ \"$check\" = false ]", "exit 0"),
    );
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Passed, "{result:?}");
    assert_eq!(result.checked(), 1, "{result:?}");
}

#[test]
fn installed_and_external_declarations_are_protected_through_the_check() {
    let (p, unit) = project();
    let outside = tempfile::tempdir().unwrap();
    let installed = p.root().join("app/node_modules/lib/index.d.ts");
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    for declaration in [installed, outside.path().join("index.d.ts")] {
        std::fs::write(&declaration, "declare const dependency: string;\n").unwrap();
        p.set("dependency", declaration.to_str().unwrap());
        p.set(
            "fake.sh",
            r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
file=$(cat dependency)
case "$*" in
  *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;;
  *--listFilesOnly*) printf '%s\n' "$PWD/a.ts" "$file"; exit 0 ;;
esac
cat "$file" >/dev/null
printf 'declare const dependency: number;\n' > "$file.new"
mv "$file.new" "$file"
printf '%s\n' "$PWD/a.ts" "$file"
"#,
        );
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::NotRun, "{result:?}");
        assert_eq!(codes(&result), ["FG9013"]);
    }
}

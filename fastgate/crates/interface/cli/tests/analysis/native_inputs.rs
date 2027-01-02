//! Verify that the fresh TypeScript checker receives the selected source paths.

use crate::common::{Sample, code, git, write};
use serde_json::Value;
use std::{fs, path::Path};

pub(super) const TSC: &str = r#"
case "$PWD" in */app|*/peer) prefix=; top=${PWD%/*} ;; *) prefix=app/; top=$PWD ;; esac
if [ "$1" = "--version" ]; then
    printf '%s\n' version >> "$top/.git/tsc.versions"
    echo 'Version 7.0.2'
    exit 0
fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
files() {
    printf '%s\n' "$PWD/${prefix}a.ts"
    if [ -f "${prefix}b.ts" ]; then printf '%s\n' "$PWD/${prefix}b.ts"; fi
    if [ -f "$top/shared/value.ts" ]; then printf '%s/shared/value.ts\n' "$top"; fi
}
case "$*" in *--listFilesOnly*) files; exit 0 ;; esac
echo check >> "$top/.git/tsc.checks"
if grep -qs broken "${prefix}a.ts" "${prefix}b.ts" "$top/shared/value.ts"; then
    printf '%sa.ts(1,1): error TS2322: imported value has the wrong type\n' "$prefix"
    files
    exit 1
fi
files
"#;

const TOOL: &str = "tools: { typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] } }\n";
const APP: &str = ".fastgate/boundaries/app.yaml";

/// A boundary with the options `extra`, whose type check is `<name>.typecheck`.
fn checked(name: &str, extra: &str) -> String {
    format!(
        "language: typescript\npaths: [{name}/**, whole-tree]\nroot: {name}\nlint: false\n\
         format: false\ncustom:\n  tests: {{ type: test, run: ['true'], reads: [] }}\n{extra}"
    )
}

/// The boundaries `app`, with the options `extra`, and `peer`.
fn fixture(extra: &str) -> Sample {
    let sample = Sample::with_config(&[
        ("fastgate.yaml", "id: native-inputs\n"),
        ("languages/typescript.yaml", TOOL),
        ("boundaries/app.yaml", &checked("app", extra)),
        ("boundaries/peer.yaml", &checked("peer", "")),
    ]);
    sample.machine("cpu=4 memory=512MiB");
    let root = sample.dir.path();
    for name in ["app", "peer"] {
        for (file, text) in [
            ("tsc", TSC),
            ("a.ts", "export const value = 1;\n"),
            ("tsconfig.json", "{}"),
            (".gitignore", "b.ts\n"),
        ] {
            write(root, &format!("{name}/{file}"), text);
        }
    }
    commit(root);
    sample
}

fn commit(root: &Path) {
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "native units"]);
    fs::write(root.join("whole-tree"), "a shared input").unwrap();
    git(root, &["add", "whole-tree"]);
    git(root, &["commit", "-qm", "select the full native units"]);
}

fn run(sample: &Sample, expected: i32, args: &[&str]) -> Value {
    let (report, output) = sample.json(
        &["run", "--only", "types", "--delta", "HEAD^"]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>(),
    );
    assert_eq!(code(&output), expected, "{report}");
    assert!(report.get("cache").is_none(), "{report}");
    report
}

#[test]
fn owned_shared_files_in_reads_and_uses_reach_a_named_unit() {
    let shared = "paths: [shared/**]\ncustom:\n  \
                  tests: { type: test, run: ['true'], reads: [] }\n";
    for extra in ["reads: [shared/**]\n", "uses: [shared]\n"] {
        let sample = fixture(extra);
        let root = sample.dir.path();
        sample.write(".fastgate/boundaries/shared.yaml", shared);
        write(root, "shared/value.ts", "export const value = 1;");
        git(root, &["add", "shared"]);
        let named = &["app.typecheck"];
        run(&sample, 0, named);
        fs::write(root.join("shared/value.ts"), "export const broken = '';").unwrap();
        let edited = run(&sample, 1, named);
        assert_eq!(edited["targets"][0]["status"], "failed", "{edited}");
        assert_eq!(
            edited["targets"][0]["findings"][0]["rule"], "TS2322",
            "{edited}"
        );
    }
}

/// `tsc` names a generated file in Cargo's build folder, and `step` runs there during the check.
fn while_tsc_reads_a_generated_file(step: &str) -> (Value, i32) {
    let sample = fixture("");
    let root = sample.dir.path();
    let named = TSC
        .replace(
            "files() {",
            "files() {\n    printf '%s/target/gen/types.ts\\n' \"$top\"",
        )
        .replace(
            "echo check >>",
            &format!("(cd \"$top/target\" && {step})\necho check >>"),
        );
    fs::write(root.join("app/tsc"), named).unwrap();
    write(root, ".gitignore", "target/\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "read a generated file"]);
    for (name, text) in [
        (".rustc_info.json", "{}"),
        ("debug/app.d", ""),
        ("debug/old.json", "{}"),
        ("gen/types.ts", "export type Made = 1;\n"),
    ] {
        write(&root.join("target"), name, text);
    }
    let args = ["run", "app.typecheck", "--delta", "HEAD~2"];
    let (report, output) = sample.json(&args);
    (report, code(&output))
}

#[test]
fn a_file_that_tsc_names_in_cargos_build_folder_still_stops_the_check_when_it_changes() {
    let (report, exit) = while_tsc_reads_a_generated_file("echo > debug/app.d");
    assert_eq!(exit, 0, "a build beside the check: {report}");
    let edit = "echo 'export type Made = 2;' > gen/types.ts";
    let (report, exit) = while_tsc_reads_a_generated_file(edit);
    assert_eq!(exit, 3, "the generated file: {report}");
    let text = report.to_string();
    assert!(
        text.contains("FG9013") && text.contains("target/gen/types.ts"),
        "{report}"
    );
}

#[test]
fn an_ignored_json_in_cargos_build_folder_during_tsc_does_not_stop_the_check() {
    for step in [
        "echo '{}' > debug/run.json",
        "echo '{\"n\":2}' > debug/old.json",
        "rm -f debug/old.json",
    ] {
        let (report, exit) = while_tsc_reads_a_generated_file(step);
        assert_eq!(exit, 0, "{step}: {report}");
    }
}

#[test]
fn a_pass_never_holds_when_a_tsc_listed_ignored_file_changed_before_or_during_tsc() {
    let count_checks = |root: &Path| {
        fs::read_to_string(root.join(".git/tsc.checks"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let setup = |on_version: &str, on_check: &str| {
        let sample = fixture("");
        let root = sample.dir.path();
        let named = TSC
            .replace(
                "files() {",
                "files() {\n    printf '%s/target/gen/types.ts\\n' \"$top\"",
            )
            .replace(
                "echo 'Version 7.0.2'",
                &format!("{on_version}\n    echo 'Version 7.0.2'"),
            )
            .replace("echo check >>", &format!("{on_check}\necho check >>"));
        fs::write(root.join("app/tsc"), named).unwrap();
        write(root, ".gitignore", "target/\n");
        git(root, &["add", "."]);
        git(
            root,
            &["commit", "-qm", "tsc lists ignored generated types"],
        );
        write(&root.join("target"), ".rustc_info.json", "{}");
        write(
            &root.join("target"),
            "gen/types.ts",
            "export type Made = 1;\n",
        );
        sample
    };
    let args = ["run", "app.typecheck", "--delta", "HEAD~2"];

    // (b) Changed between the look and the start of tsc (when --version runs):
    // must either stop with FG9013 or keep no pass, so the next run calls tsc again.
    let sample = setup(
        "if [ -f \"$top/.git/arm\" ]; then rm -f \"$top/.git/arm\"; echo 'export type Made = 2;' > \"$top/target/gen/types.ts\"; fi",
        "",
    );
    let root = sample.dir.path();
    fs::write(root.join(".git/arm"), "1").unwrap();
    let (report, out) = sample.json(&args);
    let exit = code(&out);
    assert!(
        exit == 0 || (exit == 3 && report.to_string().contains("FG9013")),
        "before tsc: {report}"
    );
    let before = count_checks(root);
    let (next, out) = sample.json(&args);
    assert_eq!(code(&out), 0, "rerun after before-tsc edit: {next}");
    assert_eq!(
        count_checks(root),
        before + 1,
        "must not reuse a pass from a pre-tsc edit: {next}"
    );

    // (c) Changed while tsc runs: FG9013, and the next run calls tsc again.
    let sample = setup(
        "",
        "if [ -f \"$top/.git/arm\" ]; then rm -f \"$top/.git/arm\"; echo 'export type Made = 2;' > \"$top/target/gen/types.ts\"; fi",
    );
    let root = sample.dir.path();
    fs::write(root.join(".git/arm"), "1").unwrap();
    let (report, out) = sample.json(&args);
    assert_eq!(code(&out), 3, "during tsc: {report}");
    assert!(report.to_string().contains("FG9013"), "{report}");
    let before = count_checks(root);
    let (next, out) = sample.json(&args);
    assert_eq!(code(&out), 0, "rerun after during-tsc edit: {next}");
    assert_eq!(
        count_checks(root),
        before + 1,
        "must run tsc again after FG9013: {next}"
    );
}

/// The boundary's folder in other words, and the main folder with the project file below it.
#[test]
fn normalized_typecheck_roots_cover_git_ignored_program_sources() {
    let project = "typecheck: { project: app/tsconfig.json }\n";
    for (folder, tool, extra) in [
        ("./app", "./tsc", ""),
        ("app/", "./tsc", ""),
        (".", "./app/tsc", project),
    ] {
        let sample = fixture("");
        let app = checked("app", extra).replace("root: app\n", &format!("root: {folder}\n"));
        sample.write(APP, &app);
        let tool = TOOL.replace("./tsc", tool);
        sample.write(".fastgate/languages/typescript.yaml", &tool);
        let ignored = sample.dir.path().join("app/b.ts");
        fs::write(&ignored, "export const value = 1;").unwrap();
        run(&sample, 0, &["app.typecheck"]);
        fs::write(ignored, "export const broken = '';").unwrap();
        let edited = run(&sample, 1, &["app.typecheck"]);
        let unit = &edited["targets"][0];
        assert_eq!(unit["name"], "app.typecheck", "{folder}: {edited}");
        assert_eq!(unit["status"], "failed", "{folder}: {unit}");
        assert_eq!(unit["findings"][0]["rule"], "TS2322", "{folder}: {unit}");
    }
}

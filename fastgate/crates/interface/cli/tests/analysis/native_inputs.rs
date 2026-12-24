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

const TARGETS: &str = r#"
[project]
id = "native-inputs"
[machine]
memory = "512MiB"
[boundary.lane-app-tests]
paths = ["app/**", "whole-tree"]
[target.app-tests]
runner = "command"
command = ["true"]
boundary = 'lane-app-tests'
[boundary.lane-peer-tests]
paths = ["peer/**", "whole-tree"]
[target.peer-tests]
runner = "command"
command = ["true"]
boundary = 'lane-peer-tests'
"#;

fn fixture(extra: &str) -> Sample {
    configure(Sample::new(), extra)
}

fn configure(sample: Sample, extra: &str) -> Sample {
    let dir = sample.dir.path();
    let mut config = TARGETS.to_owned();
    for name in ["app", "peer"] {
        write_unit(
            dir,
            name,
            &mut config,
            if name == "app" { extra } else { "" },
        );
    }
    crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
    commit(dir);
    sample
}

fn commit(root: &Path) {
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "native units"]);
    fs::write(root.join("whole-tree"), "a shared input").unwrap();
    git(root, &["add", "whole-tree"]);
    git(root, &["commit", "-qm", "select the full native units"]);
}

fn write_unit(root: &Path, name: &str, config: &mut String, extra: &str) {
    use std::fmt::Write;
    let dir = root.join(name);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("tsc"), TSC).unwrap();
    for (file, data) in [
        ("a.ts", "export const value = 1;\n"),
        ("tsconfig.json", "{}"),
        (".gitignore", "b.ts\n"),
    ] {
        fs::write(dir.join(file), data).unwrap();
    }
    writeln!(
        config,
        r#"
[target.{name}-types]
boundary = "lane-{name}-tests"
rung = "typecheck"
runner = "tsc"
root = "{name}"
version = "7.0.2"
executable = "./tsc"
launcher = ["sh"]
follows = ["{name}-tests"]
cache-inputs = "declared"
project-file = "tsconfig.json"
{extra}
"#
    )
    .unwrap();
}

fn run(sample: &Sample, expected: i32, args: &[&str]) -> Value {
    let (report, output) = sample.json(
        &["typecheck", "--changed", "HEAD^"]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>(),
    );
    assert_eq!(code(&output), expected, "{report}");
    assert!(report.get("cache").is_none(), "{report}");
    report
}

#[test]
fn owned_shared_files_in_reads_and_follows_reach_a_named_opt_in_unit() {
    for (reads, reaches) in [
        ("reads = [\"shared/**\"]", ""),
        ("", "reaches = [\"app-tests\"]"),
    ] {
        let sample = fixture(&format!("selection = \"opt-in\"\n{reads}"));
        let root = sample.dir.path();
        let config = root.join("fastgate.toml");
        let mut text = crate::common::project_text(&config).unwrap();
        text.push_str(&format!(
            r#"
[boundary.lane-shared-tests]
paths = ["shared/**"]
[target.shared-tests]
runner = "command"
command = ["true"]
boundary = 'lane-shared-tests'
{reaches}
"#
        ));
        crate::common::write_project(&config, text).unwrap();
        write(root, "shared/value.ts", "export const value = 1;");
        git(root, &["add", "shared"]);
        let named = &["app-types"];
        run(&sample, 0, named);
        fs::write(root.join("shared/value.ts"), "export const broken = '';").unwrap();
        let edited = run(&sample, 1, named);
        assert_eq!(edited["units"][0]["status"], "failed", "{edited}");
        assert_eq!(
            edited["units"][0]["findings"][0]["rule"], "TS2322",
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
        ("gen/types.ts", "export type Made = 1;\n"),
    ] {
        write(&root.join("target"), name, text);
    }
    let args = ["typecheck", "--changed", "HEAD~2", "app-types"];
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

const ROOT_VARIANTS: [(&str, &str); 3] = [
    ("leading-dot-types", "./app"),
    ("trailing-slash-types", "app/"),
    ("workspace-types", "."),
];

fn configure_root_variants(root: &Path) {
    use std::fmt::Write;

    let path = root.join("fastgate.toml");
    let original = crate::common::project_text(&path).unwrap();
    let (base, units) = original.split_once("[target.app-types]").unwrap();
    let (app, _) = units.split_once("[target.peer-types]").unwrap();
    let mut config = base.to_owned();
    for (target, name) in ROOT_VARIANTS {
        let mut unit = app.replace(r#"root = "app""#, &format!("root = {name:?}"));
        if name == "." {
            unit = unit
                .replace(r#"executable = "./tsc""#, r#"executable = "./app/tsc""#)
                .replace(
                    r#"project-file = "tsconfig.json""#,
                    r#"project-file = "app/tsconfig.json""#,
                );
        }
        writeln!(config, "[target.{target}]{unit}").unwrap();
    }
    crate::common::write_project(path, config).unwrap();
}

#[test]
fn normalized_typecheck_roots_cover_git_ignored_program_sources() {
    let sample = fixture("");
    let root = sample.dir.path();
    configure_root_variants(root);
    let ignored = root.join("app/b.ts");
    fs::write(&ignored, "export const value = 1;").unwrap();
    run(&sample, 0, &[]);
    fs::write(ignored, "export const broken = '';").unwrap();
    let edited = run(&sample, 1, &[]);
    for (target, _) in ROOT_VARIANTS {
        let unit = edited["units"]
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["name"] == target)
            .expect("the named typechecker reported a fresh verdict");
        assert_eq!(unit["status"], "failed", "{unit}");
        assert_eq!(unit["findings"][0]["rule"], "TS2322", "{unit}");
    }
}

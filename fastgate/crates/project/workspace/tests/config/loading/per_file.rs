use crate::config::common::{Setup, TARGET};
use fastgate_workspace::config::RunKind;

const HEAD: &str =
    "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'command'\n";
const FORM: &str =
    "per-file = { files = ['tests/**/*.test.ts'], command = ['bun', 'test', '{file}'] }\n";

#[test]
fn a_per_file_command_loads_without_a_whole_command() {
    let text = format!("{HEAD}{FORM}threads = 3\n");
    let config = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect("file-grained command config");
    assert_eq!(config.config.runs["t"].kind.command_width(), Some(3));
    assert!(config.config.runs["t"].budget.is_some());
    let RunKind::PerFile(def) = &config.config.runs["t"].kind else {
        panic!("expected a per-file command");
    };
    assert_eq!(def.argv, ["bun", "test", "{file}"]);
    let matcher = def.matcher().expect("checked globs");
    assert!(matcher.is_match("tests/unit/editor.test.ts"));
    assert!(!matcher.is_match("other/unit/editor.test.ts"));
}

#[test]
fn a_per_file_command_needs_a_file_argument_and_project_globs() {
    for (files, command, expected_key) in [
        (
            "['tests/**']",
            "['bun', 'test']",
            "target.t.per-file.command",
        ),
        ("['tests/**']", "['{file}']", "target.t.per-file.command"),
        ("[]", "['bun', 'test', '{file}']", "target.t.per-file.files"),
        (
            "['../**']",
            "['bun', 'test', '{file}']",
            "target.t.per-file.files",
        ),
    ] {
        let text = format!("{HEAD}per-file = {{ files = {files}, command = {command} }}\n");
        let faults = Setup::new(&[("fastgate.toml", &text)], &[])
            .load(&[], &[])
            .expect_err("bad file-grained command");
        assert!(
            faults.iter().any(|fault| {
                fault.location.as_ref().and_then(|at| at.key.as_deref()) == Some(expected_key)
            }),
            "expected {expected_key} in {faults:?}"
        );
    }
}

#[test]
fn per_file_and_whole_command_are_exclusive() {
    let text = format!("{HEAD}{FORM}command = ['true']\n");
    let faults = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect_err("two command forms");
    assert!(
        faults.iter().any(|fault| {
            fault.cause.contains("`per-file`") && fault.cause.contains("`command`")
        }),
        "{faults:?}"
    );
}

#[test]
fn per_file_is_only_for_the_command_runner() {
    let text = format!(
        "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'go'\n{FORM}"
    );
    let faults = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect_err("key belongs to the command runner");
    assert!(
        faults.iter().any(|fault| {
            fault.location.as_ref().and_then(|at| at.key.as_deref()) == Some("target.t.per-file")
        }),
        "{faults:?}"
    );
}

#[test]
fn an_override_cannot_hide_a_bad_per_file_setting() {
    let text = format!(
        "{HEAD}{}",
        FORM.replace("'{file}'", "'missing'")
            .replace("['tests/**/*.test.ts']", "[]")
    );
    let replacement =
        r#"{"target":{"t":{"per-file":{"files":["spec/**"],"command":["bun","test","{file}"]}}}}"#;
    let faults = Setup::new(
        &[
            ("fastgate.toml", &text),
            ("fastgate.extra.json", replacement),
        ],
        &[],
    )
    .load(&[], &[])
    .expect_err("the earlier layer must be valid too");
    for key in ["target.t.per-file.command", "target.t.per-file.files"] {
        assert!(
            faults.iter().any(|fault| {
                fault.location.as_ref().is_some_and(|at| {
                    at.key.as_deref() == Some(key)
                        && at.file == std::path::Path::new("fastgate.toml")
                })
            }),
            "expected {key} in {faults:?}"
        );
    }
}

#[test]
fn a_value_names_the_checkout_while_the_config_keeps_its_text() {
    let env = "env = { A = \"{root}/x:{root}\", B = \"{file}\" }\n";
    let step = format!("[step.s]\ncommand = [\"true\"]\n{env}");
    let s = Setup::new(&[("fastgate.toml", &format!("{TARGET}{env}{step}"))], &[]);
    let loaded = s.load(&[], &[]).expect("a config");
    let root = fastgate_base::path::canonical(s.project.path()).expect("a root");
    let root = root.to_str().expect("UTF-8");
    for env in [&loaded.config.runs["t"].env, &loaded.config.steps["s"].env] {
        assert_eq!(env["A"], format!("{root}/x:{root}"));
        assert_eq!(env["B"], "{file}", "no other word is replaced");
    }
    let written = &loaded.project.target["t"].value.env["A"].value;
    assert_eq!(written, "{root}/x:{root}");
}

//! The real scope, cold worker, and public report path, using reproducible tool fixtures.

use crate::common::{LIGHT_JOBS, Sample, assert_json_exit, code, stderr, stdout};
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

const PYTHON: &str = r#"#!/bin/sh
case "$3:$4" in
  -m:pytest) exit 0 ;;
  -m:mypy.dmypy) printf 'ran\n' >> .git/warm.calls; exit 0 ;;
  -u:-c)
    exec /usr/bin/python3 -I -S -u -c '
import pathlib
import struct
import sys

while sys.stdin.buffer.read(1) == b"\x01":
    sys.stdout.buffer.write(struct.pack("<i", int(pathlib.Path("switch").exists())))
' ;;
esac
exec /bin/sh "$@"
"#;

const MYPY: &str = r#"
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
printf 'ran\n' >> .git/cold.calls
echo "LOG:  Found source: BuildSource(path='pkg/a.py', module='a', has_text=False, base_dir='pkg', followed=False)" >&2
echo 'LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors' >&2
"#;

#[test]
#[ignore = "requires the user systemd manager"]
fn three_agreements_then_a_sampled_mismatch_disables_credit_and_keeps_the_cold_verdict() {
    let sample = fixture(ONE_COMMAND);
    let args = ["run", "single", "--use-warm-tools"];
    qualify(&sample, &args);
    used_headless(&sample, &args);
    fs::write(
        sample.dir.path().join("switch"),
        "change only the warm verdict",
    )
    .unwrap();
    let mismatch = forced(&sample, &args);
    assert_eq!(mismatch["warm_tool"]["comparison"]["state"], "disagreed");
    assert_eq!(mismatch["targets"][0]["status"], "passed");
    let disabled = forced(&sample, &args);
    assert_eq!(disabled["warm_tool"]["comparison"]["state"], "disabled");
}

fn used_headless(sample: &Sample, args: &[&str]) {
    let args = [args, &["--headless", "--log", "logs/credit.log"]].concat();
    for _ in 0..6 {
        let out = sample.run_env(&args, &guarded());
        assert_eq!(code(&out), 0, "{}", stderr(&out));
        assert!(out.stdout.is_empty(), "{}", stdout(&out));
        assert!(out.stderr.is_empty(), "{}", stderr(&out));
        let log = sample.dir.path().join("logs/credit.log");
        let report: Value =
            serde_json::from_slice(&fs::read(log.with_extension("report.json")).unwrap()).unwrap();
        if report["warm_tool"]["comparison"]["state"] == "used" {
            assert!(
                fs::read_to_string(log)
                    .unwrap()
                    .contains("warm pytest: verdict")
            );
            return;
        }
        assert_eq!(report["warm_tool"]["comparison"]["sampled"], true);
    }
    panic!("every attempt was cold-sampled");
}

#[test]
#[ignore = "requires the user systemd manager"]
fn a_typecheck_inside_an_enclosing_lease_always_uses_the_native_check() {
    let sample = fixture(ONE_TYPECHECK);
    let root = sample.dir.path();
    fs::create_dir(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/a.py"), "value = 1\n").unwrap();
    executable(
        &root.join("mypy"),
        &format!("#!{}\n{MYPY}", root.join("python").display()),
    );
    qualify(&sample, &["typecheck", "types", "--use-warm-tools"]);
    let previous = fs::read(root.join(".git/warm.calls")).unwrap();
    let out = sample.run_env(
        &[
            "queue",
            "exec",
            "--edit",
            "--run",
            "enclosing",
            "--memory",
            "512MiB",
            "--",
            env!("CARGO_BIN_EXE_fast-gate"),
            "typecheck",
            "--json",
            "types",
            "--use-warm-tools",
        ],
        &guarded(),
    );
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let doc: Value = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(doc["units"][0]["status"], "passed");
    assert!(doc["warm_tool"].is_null());
    assert_eq!(fs::read(root.join(".git/warm.calls")).unwrap(), previous);
    assert_eq!(
        fs::read_to_string(root.join(".git/cold.calls"))
            .unwrap()
            .lines()
            .count(),
        4
    );
}

fn guarded() -> [(&'static str, &'static str); 2] {
    [("FASTGATE_GUARD", "required"), LIGHT_JOBS]
}

fn qualify(sample: &Sample, args: &[&str]) {
    for count in 1..=3 {
        let doc = forced(sample, args);
        let checked = &doc["warm_tool"]["comparison"];
        assert_eq!(checked["state"], "compared", "{doc}");
        assert_eq!(checked["agreements"], count, "{doc}");
    }
}

fn forced(sample: &Sample, args: &[&str]) -> Value {
    let mut env = guarded().to_vec();
    env.push(("FASTGATE_CACHE_SAMPLE_BPS", "10000"));
    let out = sample.run_env(&[args, &["--json"]].concat(), &env);
    assert_json_exit(&out, 0)
}

fn fixture(config: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut rules = fs::read_to_string(root.join(".gitignore")).unwrap();
    rules.push_str("/switch\n");
    fs::write(root.join(".gitignore"), rules).unwrap();
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    fs::write(root.join("test_input.py"), "# whole test fixture\n").unwrap();
    executable(&root.join("python"), PYTHON);
    sample
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

const ONE_COMMAND: &str = r#"
[target.single]
runner = "command"
cache-inputs = "declared"
command = ["./python", "-I", "-B", "-m", "pytest", "test_input.py"]
threads = 1
"#;

const ONE_TYPECHECK: &str = r#"
[target.types]
rung = "typecheck"
runner = "mypy"
cache-inputs = "declared"
executable = "./mypy"
version = "2.4.1"
paths = ["pkg"]
reads = ["pkg/*.py"]
"#;

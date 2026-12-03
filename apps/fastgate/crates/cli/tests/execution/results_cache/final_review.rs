use super::{run_with_sample_rate, rust};
use crate::common::{LIGHT_JOBS, Sample, code};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

const CACHE_ENV: [(&str, &str); 3] = [
    ("FASTGATE_GUARD", "required"),
    ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
    LIGHT_JOBS,
];

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn an_explicit_owner_stamps_the_ignored_rust_fixture() {
    let fixture = Sample::new();
    rust::prepare(&fixture, "fastgate");
    let input = prepare_ignored_owner(&fixture, "t");
    fs::write(
        fixture.dir.path().join("src/lib.rs"),
        r#"#[test]
fn check() {
    assert_eq!(std::fs::read_to_string("generated/expected.txt").unwrap(), "green");
}"#,
    )
    .unwrap();

    rust::assert_hit_after_prime(&fixture, &[]);
    fs::write(input, "amber").unwrap();
    rust::assert_failure(&fixture, &[]);
}

#[test]
#[ignore = "requires the user systemd manager"]
fn an_explicit_owner_stamps_the_ignored_fixture_in_a_parts_group() {
    let fixture = Sample::new();
    fs::write(
        fixture.dir.path().join("fastgate.toml"),
        r#"
[target.t]
runner = "parts"
parts = ["one", "two"]

[target.one]
selection = "opt-in"
runner = "command"
cache-inputs = "declared"
command = ["/bin/true"]

[target.two]
selection = "opt-in"
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", 'test "$(/usr/bin/cat generated/expected.txt)" = green']
"#,
    )
    .unwrap();
    let input = prepare_ignored_owner(&fixture, "two");
    for expected in ["miss", "hit"] {
        let (doc, out) = run_with_sample_rate(&fixture, "0");
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], expected, "{doc}");
    }
    fs::write(input, "amber").unwrap();
    let (doc, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["status"], "failed", "{doc}");
}

fn prepare_ignored_owner(fixture: &Sample, owner: &str) -> std::path::PathBuf {
    let root = fixture.dir.path();
    rust::append(root.join(".gitignore"), "/generated/\n");
    rust::append(
        root.join("fastgate.toml"),
        &format!(
            "\n[cache]\ninclude-ignored = ['generated']\n\n[[rule]]\nowner = '{owner}'\npaths = ['generated/*.txt']\n"
        ),
    );
    fs::create_dir(root.join("generated")).unwrap();
    let file = root.join("generated/expected.txt");
    fs::write(&file, "green").unwrap();
    file
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn adding_an_ignored_workspace_nextest_profile_invalidates_the_pass() {
    let fixture = Sample::new();
    rust::prepare(&fixture, "fastgate");
    let root = fixture.dir.path();
    rust::append(root.join(".gitignore"), "/.config/nextest.toml\n");
    rust::assert_hit_after_prime(&fixture, &[]);

    fs::create_dir(root.join(".config")).unwrap();
    fs::write(root.join(".config/nextest.toml"), "[profile.fastgate]\n").unwrap();
    let (native, out) = rust::run(&fixture, "--no-cache", &[]);
    assert_ne!(code(&out), 0, "{native}");
    let (cached, out) = rust::run(&fixture, "--cache", &[]);
    assert_ne!(code(&out), 0, "{cached}");
    assert_ne!(cached["cache"][0]["decision"], "hit", "{cached}");
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn retargeting_an_opaque_rustc_launcher_cannot_credit_the_old_compiler() {
    let fixture = Sample::new();
    rust::prepare(&fixture, "cargo-test");
    fs::write(
        fixture.dir.path().join("src/lib.rs"),
        r#"#[test]
fn check() {
    let output = std::process::Command::new("rustc").arg("--version").output().unwrap();
    assert_eq!(output.stdout, b"rustc green\n");
}"#,
    )
    .unwrap();
    let tools = tempfile::tempdir().unwrap();
    let current = switching_compiler(tools.path());
    let path = std::env::join_paths(
        [tools.path().to_owned()]
            .into_iter()
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let env = [("PATH", path.to_str().unwrap())];
    let (prime, out) = rust::run(&fixture, "--cache", &env);
    assert_eq!(code(&out), 0, "{prime}");

    fs::remove_file(&current).unwrap();
    symlink(tools.path().join("amber"), &current).unwrap();
    let (native, out) = rust::run(&fixture, "--no-cache", &env);
    assert_eq!(code(&out), 1, "{native}");
    rust::assert_failure(&fixture, &env);
}

fn switching_compiler(tools: &std::path::Path) -> std::path::PathBuf {
    for version in ["green", "amber"] {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'rustc {version}\\n'; exit; fi\nexec rustup run 1.100.1 rustc \"$@\"\n"
        );
        executable(tools.join(version), &script);
    }
    let current = tools.join("current");
    symlink(tools.join("green"), &current).unwrap();
    executable(
        tools.join("rustc"),
        &format!("#!/bin/sh\nexec '{}' \"$@\"\n", current.display()),
    );
    current
}

fn executable(path: std::path::PathBuf, script: &str) {
    fs::write(&path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
#[ignore = "requires the user systemd manager and at least two available CPU threads"]
fn a_junit_pass_from_a_wider_grant_cannot_pass_in_parallel() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"
[target.t]
runner = "command"
junit = true
cache-inputs = "declared"
command = ["/bin/sh", "./suite.sh"]
owns = ["suite.sh"]

[target.independent]
runner = "command"
command = ["/bin/true"]
"#,
    )
    .unwrap();
    fs::write(
        root.join("suite.sh"),
        r#"if [ "$FASTGATE_LEASE_THREADS" -gt 1 ]; then
  printf '<testsuite><testcase name="wide" time="0.01"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>' > "$FASTGATE_JUNIT"
else
  printf '<testsuite><testcase name="wide" time="0.01"><failure/></testcase></testsuite>' > "$FASTGATE_JUNIT"
  exit 1
fi
"#,
    )
    .unwrap();

    let (prime, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{prime}");
    let (same, out) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&out), 0, "{same}");
    assert_eq!(same["cache"][0]["decision"], "hit", "{same}");

    for mode in ["--no-cache", "--cache"] {
        let (doc, out) = fixture.json_env(
            &["run", mode, "--no-fail-fast", "t", "independent"],
            &CACHE_ENV,
        );
        assert_eq!(code(&out), 1, "{mode}: {doc}");
        assert!(
            doc["targets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|target| { target["name"] == "t" && target["status"] == "failed" }),
            "{doc}"
        );
    }
}

#[test]
#[ignore = "requires the user systemd manager"]
fn consumer_override_cannot_hide_a_prepare_environment_change() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    fs::write(root.join("stable.txt"), "stable").unwrap();
    fs::write(
        root.join("fastgate.toml"),
        r#"
[step.prepare]
command = ["/bin/sh", "-c", 'test "$(cat stable.txt)" = stable && test "$PREP_MODE" = green']
inputs = ["stable.txt"]

[target.t]
runner = "command"
cache-inputs = "declared"
env = { PREP_MODE = "consumer" }
command = ["/bin/sh", "-c", 'test "$PREP_MODE" = consumer']
needs = ["prepare"]
"#,
    )
    .unwrap();
    let run = |flag, mode| {
        let env = [CACHE_ENV.as_slice(), &[("PREP_MODE", mode)]].concat();
        fixture.json_env(&["run", flag, "t"], &env)
    };
    for expected in ["miss", "hit"] {
        let (doc, out) = run("--cache", "green");
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], expected, "{doc}");
    }

    let (native, out) = run("--no-cache", "amber");
    assert_ne!(code(&out), 0, "{native}");
    let (cached, out) = run("--cache", "amber");
    assert_ne!(code(&out), 0, "{cached}");
    assert_ne!(cached["cache"][0]["decision"], "hit", "{cached}");
}

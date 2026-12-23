//! A Rust target that declares its inputs reuses its verified pass by default: an unchanged rerun
//! runs nothing, even after the first run in a checkout, while `--no-cache`, a changed variable, an
//! edited source, an opted-out target and a compiler that changed during the
//! run each run fresh.

use crate::common::{Sample, assert_moved, assert_reused, commit, document, fixture, write_script};
use serde_json::Value;
use std::fs;

/// Each run of the case adds a line to a file Git never lists, so the count is the number of
/// times the case really ran.
const SOURCE: &str = r#"#[test]
fn counted() {
    use std::io::Write;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    file.write_all(b"ran\n").unwrap();
}
"#;

const TARGET: &str = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
cache-inputs = 'declared'\n";

fn project(config: &str) -> Sample {
    project_with(config, SOURCE)
}

pub(super) fn project_with(config: &str, source: &str) -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = 'reuse-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join(".gitignore"), "/target\n").unwrap();
    fixture::lock(dir, "reuse-fixture");
    crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
    commit(dir, "reuse fixture");
    sample
}

fn run(project: &Sample, extra: &[&str]) -> Value {
    run_env(project, extra, &[])
}

fn run_env(project: &Sample, extra: &[&str], env: &[(&str, &str)]) -> Value {
    let (exit, report) = run_exit(project, extra, env);
    assert_eq!(exit, 0, "{report}");
    report
}

/// The run's exit code and its JSON report, whatever the exit.
pub(super) fn run_exit(project: &Sample, extra: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
    run_targets(project, extra, &["rust"], env)
}

/// The exit code and JSON report of a run of `targets`, whatever the exit.
pub(super) fn run_targets(
    project: &Sample,
    extra: &[&str],
    targets: &[&str],
    env: &[(&str, &str)],
) -> (i32, Value) {
    let mut args = vec!["run", "--json"];
    args.extend_from_slice(extra);
    args.extend_from_slice(targets);
    let out = project
        .kept_command()
        .envs(env.iter().copied())
        .args(&args)
        .output()
        .expect("the binary runs");
    let (report, exit) = document(&out);
    (exit, report)
}

pub(super) fn count(project: &Sample) -> usize {
    fs::read_to_string(project.dir.path().join(".git/executions"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// Runs the unchanged target, and checks that it reuses its pass and runs no case.
fn reused(fixture: &Sample) -> Value {
    let before = count(fixture);
    let report = run(fixture, &[]);
    assert_eq!(count(fixture), before, "{report}");
    assert_reused(&report, &["rust"]);
    report
}

#[cfg(unix)]
#[test]
fn cargo_version_is_shared_only_until_the_target_runs() {
    let source = r#"#[test]
fn edit_toolchain() {
    std::fs::OpenOptions::new().append(true).open("rust-toolchain.toml")
        .and_then(|mut file| std::io::Write::write_all(&mut file, b"\n# edited\n")).unwrap();
}"#;
    let sample = project_with(TARGET, source);
    sample.write(
        "rust-toolchain.toml",
        include_str!("../../../../../../rust-toolchain.toml"),
    );
    let tools = tempfile::tempdir().unwrap();
    let log = tools.path().join("versions");
    let body = format!(
        "if [ \"$1\" = -vV ]; then\n  if grep -q '^# edited' rust-toolchain.toml; then mark=after; else mark=before; fi\n  echo \"$mark\" >> '{}'\n  echo \"channel: $mark\"\nfi",
        log.display()
    );
    let path = fixture::cargo_shim(tools.path(), &body);
    let report = run_env(&sample, &[], &[("PATH", &path)]);
    let versions = fs::read_to_string(log).unwrap();
    assert_eq!(versions, "before\nafter\n", "{report}");
    let why = report["targets"][0]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("changed during"), "{why}");
}

#[cfg(target_os = "linux")]
#[test]
fn cargo_version_is_asked_with_the_jobs_the_gate_funds() {
    if crate::common::guard_off() {
        return;
    }
    let sample = project(&format!("{TARGET}env.CARGO_BUILD_JOBS = '64'\n"));
    let tools = tempfile::tempdir().unwrap();
    let log = tools.path().join("jobs");
    let path = fixture::cargo_shim(
        tools.path(),
        &format!(
            r#"if [ "$1" = -vV ]; then echo "$CARGO_BUILD_JOBS" >> '{}'; fi"#,
            log.display()
        ),
    );
    let out = sample
        .kept_command()
        .args([
            "gate",
            "--test-target",
            "rust",
            "--max-threads",
            "4",
            "--max-memory",
            "3500MiB",
            "--json",
        ])
        .env("PATH", path)
        .env(crate::common::LIGHT_JOBS.0, crate::common::LIGHT_JOBS.1)
        .output()
        .unwrap();
    crate::common::assert_json_exit(&out, 0);
    assert_eq!(fs::read_to_string(log).unwrap(), "1\n1\n");
}

#[test]
fn an_unchanged_rust_target_reuses_its_pass_unless_told_not_to() {
    let fixture = project(TARGET);
    let first = run(&fixture, &[]);
    assert_eq!(count(&fixture), 1, "{first}");
    assert!(first["targets"][0]["reused"].is_null(), "{first}");
    let report = reused(&fixture);
    assert_eq!(report["targets"][0]["reused"]["passed"], 1, "{report}");

    let before = count(&fixture);
    let fresh = run(&fixture, &["--no-cache"]);
    assert_eq!(count(&fixture), before + 1, "{fresh}");
    assert!(fresh["targets"][0]["reused"].is_null(), "{fresh}");
    assert!(fresh["targets"][0]["cache"].is_null(), "{fresh}");

    // The target sees fastgate's whole environment, so a variable it was not given still counts.
    let before = count(&fixture);
    let changed = run_env(&fixture, &[], &[("FIXTURE_UNDECLARED", "1")]);
    assert_eq!(count(&fixture), before + 1, "{changed}");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");

    fixture.write("src/lib.rs", &format!("{SOURCE}\n// edited\n"));
    let before = count(&fixture);
    let edited = run(&fixture, &[]);
    assert_eq!(count(&fixture), before + 1, "{edited}");
    assert!(edited["targets"][0]["reused"].is_null(), "{edited}");
}

/// `true` and `"whole"` keep the pass of a target, whatever it declares. `false` for the whole
/// project, or `never` for the one target, runs it every time.
#[test]
fn a_target_that_says_never_and_a_project_without_reuse_run_every_time() {
    let with = |reuse: &str| format!("[cache]\nreuse = {reuse}\n{TARGET}");
    for (config, runs) in [
        (with("true"), 1),
        (with("'whole'"), 1),
        (with("false"), 2),
        (TARGET.replace("'declared'", "'auto'"), 1),
        (TARGET.replace("'declared'", "'never'"), 2),
    ] {
        let fixture = project(&config);
        run(&fixture, &[]);
        let report = run(&fixture, &[]);
        assert_eq!(count(&fixture), runs, "{config}: {report}");
        let reused = &report["targets"][0]["reused"];
        assert_eq!(reused.is_null(), runs == 2, "{config}: {report}");
    }
}

/// Cargo makes its output folder in the checkout during the first build, beside the absent
/// optional configs, which are checked by their own paths, so that first run stores its pass.
#[test]
fn the_first_run_in_a_checkout_stores_its_pass() {
    let fixture = project(TARGET);
    let root = fixture.dir.path();
    assert!(!root.join("target").exists() && !root.join("fastgate.local.toml").exists());
    let first = run(&fixture, &[]);
    assert!(root.join("target").is_dir(), "{first}");
    let why = first["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.ends_with("a verified pass was stored"), "{first}");
    let next = reused(&fixture);
    let cache = &next["targets"][0]["cache"];
    assert_eq!(cache["origin"], first["run_id"], "{next}");
}

/// Cargo names its target and build folders before it builds, so they are outputs even where Git
/// does not ignore them: their files, hard-linked programs and markers are untracked, and none of
/// them counts, appears or is named.
#[test]
fn cargo_s_own_folders_are_outputs_where_git_does_not_ignore_them() {
    for (config, folders) in [
        (None, ["target"]),
        (
            Some("[build]\nbuild-dir = 'objects-here'\n"),
            ["objects-here"],
        ),
    ] {
        let fixture = project(TARGET);
        let root = fixture.dir.path();
        fs::remove_file(root.join(".gitignore")).unwrap();
        if let Some(config) = config {
            fixture.write(".cargo/config.toml", config);
        }
        commit(root, "no ignored folders");
        let first = run(&fixture, &[]);
        let why = first["targets"][0]["cache"]["why"]
            .as_str()
            .unwrap_or_default();
        assert!(why.ends_with("a verified pass was stored"), "{first}");
        let next = reused(&fixture);
        assert_eq!(count(&fixture), 1, "{next}");
        for folder in folders {
            for report in [&first, &next] {
                let text = report.to_string();
                assert!(!text.contains(&format!("{folder}/")), "{folder}: {report}");
            }
        }
    }
}

#[test]
fn a_rust_target_bound_to_its_checkout_reuses_its_pass_there() {
    let fixture = project(&format!("{TARGET}path-independent = false\n"));
    run(&fixture, &[]);
    reused(&fixture);
    assert_eq!(count(&fixture), 1);
}

#[test]
fn a_rust_target_that_declares_nothing_reuses_its_pass_until_an_edit() {
    let undeclared = TARGET.replace("cache-inputs = 'declared'\n", "");
    let fixture = project(&undeclared);
    run(&fixture, &[]);
    reused(&fixture);
    assert_eq!(count(&fixture), 1);
    fs::write(fixture.dir.path().join("beside.txt"), "new").unwrap();
    let report = run(&fixture, &[]);
    assert_eq!(count(&fixture), 2, "{report}");
}

/// A compiler whose version report the test can change, as a toolchain update would.
pub(super) struct Compiler {
    _folder: tempfile::TempDir,
    rustc: String,
    pub(super) mark: String,
}

impl Compiler {
    pub(super) fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let path = |name| {
            let path = folder.path().join(name);
            path.to_str().expect("a UTF-8 path").to_owned()
        };
        let (rustc, mark) = (path("rustc"), path("mark"));
        fs::write(&mark, "mark: one\n").unwrap();
        write_script(
            rustc.as_ref(),
            "#!/bin/sh\nif [ \"$1\" = -vV ]; then rustc -vV; cat \"$FIXTURE_TOOLCHAIN_MARK\"; \
             exit 0; fi\nexec rustc \"$@\"\n",
        );
        Self {
            _folder: folder,
            rustc,
            mark,
        }
    }

    /// The variables that make a run build with this compiler.
    pub(super) fn env(&self) -> [(&str, &str); 2] {
        [
            ("RUSTC", &self.rustc),
            ("FIXTURE_TOOLCHAIN_MARK", &self.mark),
        ]
    }
}

/// Counts its run, then changes what the compiler says of itself, as an update during the run
/// would.
const MOVES_TOOLCHAIN: &str = r#"#[test]
fn counted() {
    use std::io::Write;
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    file.write_all(b"ran\n").unwrap();
    std::fs::write(std::env::var("FIXTURE_TOOLCHAIN_MARK").unwrap(), "mark: moved\n").unwrap();
}
"#;

#[test]
fn a_compiler_that_changes_during_the_run_stores_no_pass() {
    let fixture = project_with(TARGET, MOVES_TOOLCHAIN);
    let compiler = Compiler::new();
    let env = compiler.env();
    let first = run_env(&fixture, &[], &env);
    assert_eq!(count(&fixture), 1, "{first}");
    let why = first["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(why.contains("toolchain changed"), "{first}");

    // The compiler says what it said when that run looked up, so a stored pass would match.
    fs::write(&compiler.mark, "mark: one\n").unwrap();
    let second = run_env(&fixture, &[], &env);
    assert_eq!(count(&fixture), 2, "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");
}

#[test]
fn changing_the_global_rust_test_profile_invalidates_a_stored_pass() {
    let project = project(TARGET);
    let global = project.home.path().join("fastgate/fastgate.toml");
    fixture::configure_home(global.parent().unwrap());
    let set = |level| {
        fs::write(
            &global,
            format!(
                "{}\n[rust.test-profile]\nopt-level = {level}\n",
                fixture::DISK_RESERVE
            ),
        )
        .unwrap();
    };
    set(1);
    run(&project, &[]);
    reused(&project);
    let before = count(&project);
    set(0);
    let changed = run(&project, &[]);
    assert_eq!(count(&project), before + 1, "{changed}");
    assert_moved(&changed, "rust", "settings");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
    assert!(
        changed["targets"][0]["cache"]["origin"].is_null(),
        "{changed}"
    );
    reused(&project);
}

#[test]
fn editing_cargo_profile_tables_invalidates_a_stored_rust_test_profile_pass() {
    let project = project(&format!("{TARGET}\n[rust.test-profile]\nopt-level = 0\n"));
    let root = project.dir.path();
    let cargo_config = root.join(".cargo/config.toml");
    fs::create_dir(cargo_config.parent().unwrap()).unwrap();
    fs::write(&cargo_config, "[profile.test]\ndebug = 1\n").unwrap();
    run(&project, &[]);
    for (file, body) in [
        (cargo_config, "[profile.test]\ndebug = 2\n"),
        (
            root.join("Cargo.toml"),
            "[package]\nname = 'reuse-fixture'\nversion = '0.1.0'\nedition = '2024'\n[profile.dev.package.reuse-fixture]\ndebug = 0\n",
        ),
    ] {
        reused(&project);
        let before = count(&project);
        fs::write(&file, body).unwrap();
        let changed = run(&project, &[]);
        assert_eq!(count(&project), before + 1, "{}: {changed}", file.display());
        assert_moved(&changed, "rust", "tools");
        assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
        assert!(
            changed["targets"][0]["cache"]["origin"].is_null(),
            "{changed}"
        );
    }
    reused(&project);
}

#[test]
fn cargo_runtime_environment_reaches_lists_cases_and_the_pass_key() {
    let target = "[target.rust]\nrunner = 'rust'\ntests = true\nbudget = '30s'\n\
                  env.KEEP_ME = 'target'\nenv.REPLACE_ME = 'target'\n";
    let project = project_with(target, "");
    let root = project.dir.path();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    project.write(
        "Cargo.toml",
        &format!("{manifest}\n[[test]]\nname = 'runtime'\nharness = false\n"),
    );
    project.write("tests/runtime.rs", r#"
fn main() {
    use std::env::var;
    for (key, built) in [
        ("KEEP_ME", env!("KEEP_ME")), ("REPLACE_ME", env!("REPLACE_ME")),
        ("DATA", env!("DATA")), ("PLAIN", env!("PLAIN")),
    ] {
        assert_eq!(var(key).as_deref(), Ok(built), "{key}");
    }
    assert_eq!(var("KEEP_ME").unwrap(), "target");
    assert_eq!(var("REPLACE_ME").unwrap(), "forced");
    assert_eq!(std::path::PathBuf::from(var("DATA").unwrap()), std::env::current_dir().unwrap().join("fixtures"));
    let args: Vec<_> = std::env::args().collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") { println!("runtime: test"); }
        return;
    }
    let i = args.iter().position(|arg| arg == "--logfile").unwrap();
    std::fs::write(&args[i+1], "\nrunning 1 test\ntest runtime ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n").unwrap();
    std::fs::write(".git/runtime", var("PLAIN").unwrap()).unwrap();
}
"#);
    let configure = |plain: &str| {
        let config = format!(
            "[env]\nKEEP_ME = 'default'\nREPLACE_ME = {{ value = 'forced', force = true }}\n\
             DATA = {{ value = 'fixtures', relative = true }}\nPLAIN = '{plain}'\n"
        );
        project.write(".cargo/config.toml", &config);
    };
    configure("first");
    commit(root, "Cargo test environment");
    run(&project, &[]);
    let saved = || fs::read_to_string(root.join(".git/runtime")).unwrap();
    assert_eq!(saved(), "first");
    assert_reused(&run(&project, &[]), &["rust"]);
    configure("second");
    assert_moved(&run(&project, &[]), "rust", "tools");
    assert_eq!(saved(), "second");
}

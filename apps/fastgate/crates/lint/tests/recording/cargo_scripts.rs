use super::recording;
use fastgate_home::ProjectId;
use fastgate_lint::{Control, Ctx, Mode, Status, Tool, Unit, UnitRecord, run_all};
use fastgate_observe::CargoScriptRole;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const FIXTURE: &str = "FG_TEST_CARGO_SCRIPT_WORKSPACE";
const TEST: &str = "recording::cargo_scripts::cargo_reports_a_skipped_script_without_executing_it";
const MANIFEST: &str =
    "[package]\nname = \"script_fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const LOCK: &str = "version = 4\n\n[[package]]\nname = \"script_fixture\"\nversion = \"0.1.0\"\n";
const PIN: &str = include_str!("../../../../../../rust-toolchain.toml");
const BUILD: &str = r#"
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("sample"), "generated").unwrap();
}
"#;

#[test]
fn cargo_reports_a_skipped_script_without_executing_it() {
    if let Some(workspace) = std::env::var_os(FIXTURE) {
        return cold_then_skipped(Path::new(&workspace));
    }
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let workspace = root.join("workspace");
    fs::create_dir_all(workspace.join("src")).unwrap();
    fs::create_dir(root.join("cargo")).unwrap();
    for (name, bytes) in [
        ("Cargo.toml", MANIFEST),
        ("Cargo.lock", LOCK),
        ("rust-toolchain.toml", PIN),
        ("src/lib.rs", "pub fn value() -> u8 { 2 }\n"),
        ("build.rs", BUILD),
    ] {
        fs::write(workspace.join(name), bytes).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.env_clear();
    for name in ["HOME", "RUSTUP_HOME", "FG_TEST_RUNTIME", "XDG_RUNTIME_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            child.env(name, value);
        }
    }
    let result = child
        .args(["--exact", TEST, "--nocapture"])
        .env("PATH", "/usr/bin:/bin")
        .env(FIXTURE, workspace)
        .env("FASTGATE_HOME", root.join("home"))
        .env("CARGO_HOME", root.join("cargo"))
        .env("FASTGATE_LEASE", "example-lease")
        .output()
        .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn cold_then_skipped(workspace: &Path) {
    let cold = check(workspace);
    let warm = check(workspace);
    for run in [&cold, &warm] {
        let inventory = run
            .cargo
            .as_ref()
            .unwrap_or_else(|| panic!("{}", run.check.log.note()));
        assert_eq!(inventory.build_scripts.len(), 1);
    }
    let logs = [&cold, &warm].map(|run| {
        run.check
            .log
            .recorded()
            .unwrap_or_else(|| panic!("{}", run.check.log.note()))
    });
    assert_eq!(logs[0].private_scratch(), logs[1].private_scratch());
    assert!(logs[0].stable_private_scratch());
    let [cold, warm] = logs.map(|log| log.cargo_scripts().unwrap());
    let compile = cold
        .execs
        .iter()
        .find(|exec| exec.role == CargoScriptRole::Compile)
        .expect("the script compiler was traced");
    assert!(
        logs[0].questions().iter().any(|question| {
            question.call == "rename"
                && question.outcome.is_ok()
                && question
                    .path
                    .file_name()
                    .is_some_and(|name| name == "build_script_build")
                && cold.calls.iter().any(|call| {
                    call.order == question.order
                        && call.pid == question.pid
                        && call.epoch == compile.epoch
                        && call.linker.is_some()
                })
        }),
        "the linker's rename published the executable"
    );
    let actual = cold
        .execs
        .iter()
        .find(|exec| exec.role == CargoScriptRole::Execute)
        .unwrap();
    assert!(actual.environment.is_some());
    assert!(
        !warm
            .execs
            .iter()
            .any(|exec| exec.role == CargoScriptRole::Execute)
    );
    let environment = |scripts: &fastgate_observe::CargoScripts| {
        scripts.launch_environment().unwrap_or_else(|| {
            let complete = scripts
                .cargo_environments
                .iter()
                .filter(|(_, env)| env.is_some())
                .count();
            panic!(
                "{complete} complete Cargo environments out of {}",
                scripts.cargo_environments.len()
            );
        })
    };
    assert_eq!(environment(cold), environment(warm));
}

fn check(workspace: &Path) -> UnitRecord {
    let project = ProjectId::explicit("script-fixture").unwrap();
    let recording = recording().with_cargo_scripts();
    let files = [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "src/lib.rs",
        "build.rs",
    ]
    .map(str::to_owned);
    let result = run_all(
        &[Unit {
            name: "clippy".into(),
            tool: Tool::Clippy,
            root: ".".into(),
            paths: vec![],
            launcher: vec![],
            executable: None,
            version: "0.1.100".into(),
            project_file: None,
            args: vec![],
        }],
        Ctx {
            root: workspace,
            project_files: &files,
            tracked_files: &files,
            mode: Mode::Check,
            threads: 1,
            limit: Duration::from_secs(25),
            control: Control {
                project: Some(&project),
                recording: Some(&recording),
                ..Control::default()
            },
        },
        1,
    )
    .remove(0);
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    recording.take("clippy").unwrap()
}

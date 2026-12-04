use super::{RECORD, TARGET, project, receipt, toolchain, tools};
use crate::common::Sample;
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn recording_preserves_the_environment_seen_by_build_scripts() {
    if crate::common::guard_off() {
        return;
    }
    let sample = incremental_project();
    let (path, home, rustup) = toolchain(&sample);
    assert_eq!(
        run_incremental(&sample, tools(&path, &home, &rustup), None, false)["cases"]["passed"],
        1
    );
    let observed = run_incremental(&sample, tools(&path, &home, &rustup), None, true);
    assert_eq!(observed["cases"]["passed"], 1);
    assert!(
        !receipt(&observed)["executables"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn an_inherited_incremental_override_keeps_the_plain_build_environment() {
    if crate::common::guard_off() {
        return;
    }
    let sample = incremental_project();
    let (path, home, rustup) = toolchain(&sample);
    let doc = run_incremental(&sample, tools(&path, &home, &rustup), Some("1"), true);
    assert_eq!(doc["cases"]["passed"], 1);
    let log = Path::new(doc["targets"][0]["log"].as_str().unwrap());
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .contains("the inherited CARGO_INCREMENTAL")
    );
    assert!(!log.with_extension("cases.json").exists());
}

fn incremental_project() -> Sample {
    let sample = project(
        r#"
        #[test]
        fn sees_the_plain_build_environment() {
            let expected = std::env::var("CARGO_INCREMENTAL").unwrap_or_else(|_| "unset".into());
            assert_eq!(env!("OBSERVED_INCREMENTAL"), expected);
        }
        "#,
    );
    fs::write(
        sample.dir.path().join("build.rs"),
        r#"
        fn main() {
            let value = std::env::var("CARGO_INCREMENTAL").unwrap_or_else(|_| "unset".into());
            println!("cargo:rerun-if-env-changed=CARGO_INCREMENTAL");
            println!("cargo:rustc-env=OBSERVED_INCREMENTAL={value}");
        }
        "#,
    )
    .unwrap();
    sample
}

fn run_incremental(
    sample: &Sample,
    environment: [(&str, &str); 8],
    incremental: Option<&str>,
    recorded: bool,
) -> Value {
    let (mut command, _runtime) =
        crate::common::fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    command.args(["run", "rust", "--json"]).envs(environment);
    match incremental {
        Some(value) => command.env("CARGO_INCREMENTAL", value),
        None => command.env_remove("CARGO_INCREMENTAL"),
    };
    if recorded {
        command.envs(RECORD.iter().copied());
    }
    let output = command.output().unwrap();
    assert_eq!(
        crate::common::code(&output),
        0,
        "{}\n{}",
        crate::common::stdout(&output),
        crate::common::stderr(&output),
    );
    serde_json::from_slice::<Value>(&output.stdout).unwrap()
}

#[test]
fn a_timed_out_optional_producer_leaves_the_full_ordinary_verdict_window() {
    let sample = project(
        r#"
        #[test]
        fn uses_most_of_its_window() {
            // This workload crosses the former remaining deadline after speculative work.
            std::thread::sleep(std::time::Duration::from_millis(2200));
        }
        "#,
    );
    let dir = sample.dir.path();
    fs::write(
        dir.join("build.rs"),
        r#"
        fn main() {
            let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            if output.ancestors().any(|dir| dir.file_name().is_some_and(|name| name == "fastgate-producer")) {
                loop { std::thread::park(); }
            }
        }
        "#,
    )
    .unwrap();
    fs::write(
        dir.join("fastgate.toml"),
        format!("{}timeout = '4s'\n", TARGET.replace("30s", "3s")),
    )
    .unwrap();
    let (path, home, rustup) = toolchain(&sample);
    let plain = tools(&path, &home, &rustup);
    assert_eq!(
        run_incremental(&sample, plain, None, false)["cases"]["passed"],
        1
    );
    let doc = run_incremental(&sample, plain, None, true);
    assert_eq!(doc["cases"]["passed"], 1);
    let log = Path::new(doc["targets"][0]["log"].as_str().unwrap());
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .contains("Rust producer evidence unavailable")
    );
    assert!(!log.with_extension("cases.json").exists());
}

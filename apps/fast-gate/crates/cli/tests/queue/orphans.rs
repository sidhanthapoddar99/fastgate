//! A queue payload can recover a dead producer's scratch while its launcher is still alive.

use super::sample;
use crate::common::{code, stderr};
use fast_gate_diag::{Diagnostic, codes::queue};
use fast_gate_process::{process::owned, scratch::Scratch};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

const HELPER: &str = "queue::orphans::scratch_payload";
const HOME: &str = "FGQ_ORPHAN_SCRATCH_HOME";
const PRODUCER: &str = "FGQ_ORPHAN_SCRATCH_PRODUCER";

#[test]
fn queue_exec_reaps_an_orphan_before_the_payload_sweeps_its_scratch() {
    let sample = sample();
    let executable = std::env::current_exe().expect("the test binary");
    let home = sample.home.path().join("fastgate");
    let out = sample.run_env(
        &[
            "queue",
            "exec",
            "--json",
            "--memory",
            "256MiB",
            "--",
            executable.to_str().expect("test binary path"),
            "--exact",
            HELPER,
            "--nocapture",
        ],
        &[(HOME, home.to_str().expect("fixture home path"))],
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("the exec receipt");
    let log = doc["exec"]["output"]
        .as_str()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    assert_eq!(code(&out), 1, "{doc}\n{}\n{log}", stderr(&out));
    assert_eq!(doc["exec"]["ended"], "exited", "{doc}\n{log}");
    assert_eq!(doc["exec"]["exit_code"], 37, "{doc}\n{log}");
    assert_eq!(doc["exec"]["left"], 0, "{doc}\n{log}");
}

#[test]
fn scratch_payload() {
    let Some(home) = std::env::var_os(HOME) else {
        return;
    };
    let home = Path::new(&home);
    if std::env::var_os(PRODUCER).is_some() {
        leave_a_producer(home);
    }
    let owner = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", HELPER, "--nocapture"])
        .env(PRODUCER, "1")
        .status()
        .expect("start the scratch owner");
    assert!(
        owner.success(),
        "the owner must exit after starting its producer"
    );

    let run = crate::common::scratch_runtime(home.parent().expect("fixture home"))
        .join("fastgate/scratch/orphan-producer");
    assert!(run.is_dir(), "the dead owner left its scratch to recover");
    let mut warnings = Vec::new();
    Scratch::sweep_only(home, &mut warnings);
    assert!(!run.exists(), "the orphan kept scratch live: {warnings:?}");
    std::process::exit(37);
}

fn leave_a_producer(home: &Path) -> ! {
    let _scratch =
        Scratch::start(home, "orphan-producer", &mut Vec::new()).expect("private scratch");
    let mut producer = Command::new("sh");
    producer
        .args([
            "-ec",
            "read -r start; test \"$start\" = start; exec sleep 60",
        ])
        .process_group(0)
        .stdin(Stdio::piped());
    let _child = owned::launch(
        || producer.spawn(),
        None,
        |_| Ok(()),
        |authorize| authorize(),
        |error| {
            Box::new(Diagnostic::error(
                &queue::COMMAND_NOT_RUN,
                error.to_string(),
            ))
        },
    )
    .expect("start the producer and record its group in scratch");
    // Exit before either the child or the scratch guard can be retired by their owner.
    std::process::exit(0);
}

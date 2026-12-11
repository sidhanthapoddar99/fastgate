//! Connections claimed inside `queue exec`, and processes a command leaves behind.

use super::*;
use crate::common::{code, stderr, stdout};
use serde_json::Value;
use std::time::Duration;

/// Not a test: the command a run in `connections_claimed_inside_queue_exec_…` runs. Inside the run's
/// lease it claims two connections per thread, filling a pool sized to the lease width.
/// It exits 0 when it acquires them, 3 when it would wait, or holds until cancelled in stay mode.
#[test]
fn claim_helper() {
    use fastgate_base::RunId;
    use fastgate_schedule::{Ask, Cap, Class, Priority, Request, Wait};
    let Some(mode) = std::env::var_os("FGQ_CLAIM") else {
        return;
    };
    let home = std::path::PathBuf::from(std::env::var_os("FASTGATE_HOME").expect("a home"));
    let queue = helper_queue(&home);
    let width: u32 = std::env::var("FASTGATE_LEASE_THREADS")
        .expect("the enclosing width")
        .parse()
        .expect("numeric width");
    let ask = Ask {
        threads_min: 1,
        threads_max: 1,
        memory: 1,
        temp: None,
        slots: Default::default(),
        locks: Default::default(),
        alone: false,
    };
    let repo =
        fastgate_workspace::git::Repo::open(&std::env::current_dir().expect("working directory"))
            .expect("the enclosing checkout");
    let project = fastgate_store::ProjectId::from_git_common_dir(
        &repo.common_dir().expect("the repository's common folder"),
    );
    let request = Request {
        run: RunId::generate(),
        project: project.as_str().to_owned(),
        worktree: repo.top,
        target: "db".into(),
        class: Class::Edit,
        priority: Priority::Normal,
        ask: ask.connections("pg-test", 2, 2 * width).expect("a pool"),
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: Default::default(),
    };
    let code = match queue.admit(request, Wait::No, &mut |_| {}) {
        Ok(lease) => {
            assert!(lease.is_inherited(), "the claim is part of the run");
            if mode == "stay" {
                held::hold_stdin();
            }
            0
        }
        Err(d) => i32::from(d.exit_code()),
    };
    std::process::exit(code);
}

/// The queue the helper claims in. The run's command must see the caller's runtime folder, so it
/// claims in the same queue as the run.
fn helper_queue(home: &std::path::Path) -> fastgate_queue::Queue {
    use fastgate_base::amount::Amount;
    use fastgate_queue::{Queue, Store};
    use fastgate_schedule::Limits;
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        memory_floor: Amount::Count(1),
        disk_floor: Amount::Count(0),
        starve_after: Duration::from_secs(600),
    };
    let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("a runtime"));
    let live = runtime.join("fastgate/queue");
    Queue::new(
        Store::split(&live, &home.join("queue")).expect("the queue"),
        limits,
    )
}

#[test]
fn connections_claimed_inside_queue_exec_wait_for_the_pool_and_end_with_the_run() {
    let s = sample();
    let available = fastgate_queue::machine::own_threads().expect("fixture CPU allowance");
    let width = (available / 2).clamp(1, 2).to_string();
    let me = std::env::current_exe().expect("this test binary");
    let me = me.to_str().expect("a UTF-8 path");
    // These fixtures exercise the connection pool, so leave the Rust helper and launcher room.
    let exec = |run: &str| -> Vec<String> {
        [
            "queue",
            "exec",
            "--edit",
            "--threads",
            &width,
            "--memory",
            "64MiB",
            "--run",
            run,
            "--",
            me,
            "--exact",
            "queue::claims::claim_helper",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(str::to_owned)
        .to_vec()
    };
    let args = exec("a");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut holding = Bg::held(&s, &args, &[("FGQ_CLAIM", "stay")]);
    let live = settles(&s, 2, 0);
    assert!(
        live["running"]
            .as_array()
            .expect("running rows")
            .iter()
            .any(|row| row["target"] == "db"),
        "the connection claim is live: {live:#}"
    );
    let runtime = s.runtime();
    let claimant = [
        ("FGQ_CLAIM", "once"),
        (
            "XDG_RUNTIME_DIR",
            runtime.to_str().expect("fixture runtime"),
        ),
    ];
    // An independent contender needs a second CPU to reach its connection claim.
    // The queue process harness also exercises cross-run contention with a synthetic budget.
    if available >= 2 {
        let args = exec("b");
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = s.run_env(&args, &claimant);
        assert_eq!(code(&out), 3, "the pool is claimed: {}", stderr(&out));
    }
    let (doc, out) = s.json(&["queue", "cancel", "a"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_ne!(doc["cancel"][0]["reached"]["kind"], "not-found", "{doc:#}");
    assert_eq!(holding.ends(Duration::from_secs(10)), Some(3));
    settles(&s, 0, 0);
    let args = exec("c");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = s.run_env(&args, &claimant);
    assert_eq!(
        code(&out),
        0,
        "run a's claim ended with it: {}",
        stderr(&out)
    );
}

#[test]
fn processes_a_command_leaves_behind_are_stopped_and_named() {
    let s = sample();
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-c",
        "sleep 600 >/dev/null 2>&1 & exit 0",
    ]);
    assert_eq!(code(&out), 0, "{}{}", stderr(&out), stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("one document");
    assert_eq!(doc["exec"]["left"], 1, "{doc:#}");
    let codes: Vec<&str> = doc["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"FG8020"), "{doc:#}");
}

#[test]
fn an_inherited_run_refuses_conflicting_prepare_recipes_before_any_step() {
    let s = sample();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.a]
command = ["sh", "-ec", ': > prepare-a.started; printf a > "$FASTGATE_RUN_DIR/value"']

[step.b]
command = ["sh", "-ec", ': > prepare-b.started; printf b > "$FASTGATE_RUN_DIR/value"']

[target.both]
runner = "command"
needs = ["a", "b"]
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = b']

[target.first]
runner = "command"
needs = ["a"]
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = a']
"#,
    )
    .expect("prepare fixture");
    let out = s.run(&[
        "queue",
        "exec",
        "--memory",
        "128MiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
        "run",
        "--json",
        "both",
        "first",
    ]);
    assert_eq!(code(&out), 3, "{}{}", stdout(&out), stderr(&out));
    // The outer queue command appends its text receipt after the child's JSON.
    let doc = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter::<Value>()
        .next()
        .expect("nested run report")
        .expect("nested run JSON");
    let cause = doc["diagnostics"][0]["cause"]
        .as_str()
        .expect("refusal cause");
    assert_eq!(doc["diagnostics"][0]["code"], "FG8011", "{doc}");
    assert!(
        cause.contains("`both` needs [a, b] and `first` needs [a]"),
        "{doc}"
    );

    let runs = s.home.path().join("fastgate/logs");
    let step_logged = std::fs::read_dir(runs)
        .unwrap()
        .flatten()
        .flat_map(|project| {
            std::fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .map(|entry| entry.path())
        .any(|run| run.join("step.a.log").exists() || run.join("step.b.log").exists());
    assert!(!step_logged, "{doc}");
    for marker in ["prepare-a.started", "prepare-b.started"] {
        assert!(!s.dir.path().join(marker).exists(), "{marker}: {doc}");
    }
}

#[test]
fn an_inherited_run_checks_a_cargo_destination_missing_from_its_parent() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let s = sample();
    let root = s.dir.path();
    fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        GLOBAL.replace("0KiB", "1MiB"),
    )
    .expect("disk floor");
    fs::create_dir(root.join(".cargo")).expect("Cargo configuration");
    // The proc mount supplies a deterministic zero-capacity destination. The fake Cargo would
    // create output only in this test directory if an unguarded producer starts.
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir = '/proc'\n",
    )
    .expect("volume");
    fs::write(root.join("Cargo.toml"), "[package]\nname = 'fixture'\n").expect("manifest");
    let tool = root.join("cargo");
    fs::write(
        &tool,
        "#!/bin/sh\n/usr/bin/touch cargo-producer-started\nexit 1\n",
    )
    .expect("tool");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("executable");
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"
[target.rust-fixture]
runner = "rust"
manifest = "Cargo.toml"
env = {{ PATH = {:?} }}
"#,
            root
        ),
    )
    .expect("runner");
    let out = s.run(&[
        "queue",
        "exec",
        "--memory",
        "32MiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
        "run",
        "rust-fixture",
    ]);
    assert_ne!(code(&out), 0, "nested run was blocked");
    let diagnostic = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
    assert!(
        diagnostic.contains("/proc") && diagnostic.contains("disk floor"),
        "{diagnostic}"
    );
    assert!(!root.join("cargo-producer-started").exists());
}

#[test]
fn a_native_build_checks_cargos_forced_tmpdir_before_starting_cargo() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let s = sample();
    let root = s.dir.path();
    fs::write(
        s.home.path().join("fastgate/fastgate.toml"),
        GLOBAL.replace("0KiB", "1MiB"),
    )
    .expect("disk floor");
    fs::create_dir(root.join(".cargo")).expect("Cargo config");
    fs::create_dir(root.join("src")).expect("native source");
    fs::write(root.join("src/lib.rs"), "#[test] fn example() {}\n").expect("native test");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'tmpdir-fixture'\nedition = '2024'\n",
    )
    .expect("manifest");
    fs::write(
        root.join(".cargo/config.toml"),
        "[env.TMPDIR]\nvalue = '/proc'\nforce = true\n",
    )
    .expect("destination with no usable bytes");
    let path = std::env::join_paths(std::iter::once(root.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").expect("PATH")),
    ))
    .expect("tool path");
    let tool = root.join("cargo");
    fs::write(
        &tool,
        format!(
            "#!/bin/sh\n/usr/bin/touch cargo-producer-started\nexec \"{}\" \"$@\"\n",
            env!("CARGO")
        ),
    )
    .expect("Cargo start marker");
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).expect("executable");
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"
[target.rust-fixture]
runner = "rust"
manifest = "Cargo.toml"
env = {{ PATH = {:?}, TMPDIR = "/tmp" }}
"#,
            path.to_str().expect("UTF-8 path")
        ),
    )
    .expect("native runner");
    let (doc, out) = s.json(&["run", "rust-fixture"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    let diagnosis = doc["diagnostics"].to_string();
    assert!(
        diagnosis.contains("/proc") && diagnosis.contains("disk floor"),
        "{doc:#}"
    );
    assert!(!root.join("cargo-producer-started").exists());
}

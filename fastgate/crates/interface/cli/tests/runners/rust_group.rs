//! Real Cargo builds a run's Rust targets of one workspace with one call, and each target keeps
//! its own verdict.

use crate::common::cargo::{generate_lockfile, write_crate, write_workspace};
use crate::common::{Sample, assert_reused, commit, document, fixture, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

const TARGETS: &str = "
[target.alpha]
runner = 'rust'
packages = ['alpha']
[target.beta]
runner = 'rust'
packages = ['beta']
[target.gamma]
runner = 'rust'
packages = ['gamma']
";

/// A workspace of three tested crates. `beta` turns on `dep`'s `extra` feature, so `alpha` sees
/// it only when it builds with its group. `alpha` expects it when `expect-extra` exists.
fn workspace(rust: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(format!("{rust}{TARGETS}")),
    );
    let crates = [
        (
            "dep",
            "[features]\nextra = []\n",
            "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n",
        ),
        (
            "alpha",
            "[dependencies]\ndep = { path = '../dep' }\n",
            r#"#[test]
fn features() {
    let expected = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("expect-extra").exists();
    assert_eq!(dep::extra(), expected);
}
"#,
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            "#[test]\nfn beta() { assert!(dep::extra()); }\n",
        ),
        ("gamma", "", "#[test]\nfn gamma() {}\n"),
    ];
    write_workspace(root, &crates);
    generate_lockfile(root);
    sample
}

/// A `cargo` that records each test build it is asked for, in `calls`, the compiler jobs each one
/// ran with, in `jobs`, and each metadata question, in `metadata`.
pub(super) fn recording(tools: &Path) -> String {
    let log = |name: &str| {
        let path = tools.join(name);
        fs::write(&path, "").expect("call log");
        path.display().to_string()
    };
    let (calls, jobs, metadata) = (log("calls"), log("jobs"), log("metadata"));
    fixture::cargo_shim(
        tools,
        &format!(
            r#"
if [ "$1" = metadata ]; then
    echo "$*" >> '{metadata}'
fi
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then
            echo "$*" >> '{calls}'
            echo "${{CARGO_BUILD_JOBS:-unset}}" >> '{jobs}'
        fi
    done
fi
"#
        ),
    )
}

pub(super) fn calls(tools: &Path) -> Vec<String> {
    logged(tools, "calls")
}

pub(super) fn logged(tools: &Path, name: &str) -> Vec<String> {
    fs::read_to_string(tools.join(name))
        .expect("call log")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The packages one recorded call names with `-p`.
pub(super) fn packages(call: &str) -> Vec<&str> {
    let words: Vec<&str> = call.split_whitespace().collect();
    words
        .windows(2)
        .filter(|pair| pair[0] == "-p")
        .map(|pair| pair[1])
        .collect()
}

/// Runs `fastgate run` with `words`, its targets and any flags, as JSON without fail-fast.
pub(super) fn run(sample: &Sample, words: &[&str], path: &str) -> (Value, i32) {
    run_with(sample, words, &[("PATH", path), crate::common::FIXED_QUEUE])
}

/// [`run`] with memory for a compiler job on each thread, for a test that counts them.
pub(super) fn wide(sample: &Sample, words: &[&str], path: &str) -> (Value, i32) {
    let env = [
        ("PATH", path),
        crate::common::FIXED_QUEUE,
        crate::common::RUN_MEMORY,
    ];
    run_with(sample, words, &env)
}

/// [`run`] with `env` in place of its own settings.
pub(super) fn run_with(sample: &Sample, words: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(words.iter().copied())
        .chain(["--json", "--no-fail-fast"])
        .collect();
    let home = sample.home.path().join("fastgate");
    fixture::run_json(sample.dir.path(), &home, &args, env)
}

/// Cargo's exit and its report of the build vouch for each other, alone and in a group's build.
#[test]
fn a_build_whose_exit_and_report_disagree_is_never_a_verdict() {
    for (reported, exit) in [("false", 0), ("true", 101)] {
        let sample = workspace("");
        let tools = tempfile::tempdir().expect("tools");
        let lie = format!(
            r#"
if [ "$1" = test ]; then
    "$real" "$@" | sed '/build-finished/s/true/{reported}/'
    exit {exit}
fi
"#
        );
        let path = fixture::cargo_shim(tools.path(), &lie);
        for names in [&["gamma"][..], &["beta", "gamma"]] {
            let (doc, code) = run(&sample, names, &path);
            assert_eq!(code, 3, "{doc}");
            let why = doc["diagnostics"][0].to_string();
            let cause = "report and exit status did not agree";
            assert!(why.contains(cause), "{doc}");
            for name in names {
                assert_eq!(target(&doc, name)["status"], "not_run", "{doc}");
            }
        }
    }
}

fn expect_extra(sample: &Sample) {
    fs::write(sample.dir.path().join("alpha/expect-extra"), "").expect("marker");
}

#[test]
fn an_uncached_group_run_asks_metadata_once_and_builds_once_on_every_members_threads() {
    let sample = workspace("[share]\ncpu = \"4\"\n");
    expect_extra(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = wide(&sample, &["alpha", "beta", "gamma", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let asked = logged(tools.path(), "metadata");
    assert_eq!(asked.len(), 1, "one metadata question: {asked:?}");
    let calls = calls(tools.path());
    assert_eq!(calls.len(), 1, "one build: {calls:?}");
    let jobs = logged(tools.path(), "jobs");
    assert_eq!(
        jobs,
        ["4"],
        "the whole lease's 4 threads, not one member's share"
    );
    for name in ["alpha", "beta", "gamma"] {
        assert_eq!(target(&doc, name)["status"], "passed", "{name}: {doc}");
    }
}

/// A `cargo` that records, in `builds`, when each test build started and ended and the compiler
/// jobs it ran with.
fn timed(tools: &Path) -> String {
    let builds = tools.join("builds");
    fs::write(&builds, "").expect("build log");
    fixture::cargo_shim(
        tools,
        &format!(
            r#"
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then
            start=$(date +%s.%N)
            "$real" "$@"
            status=$?
            echo "$start $(date +%s.%N) ${{CARGO_BUILD_JOBS:-0}}" >> '{}'
            exit $status
        fi
    done
fi
"#,
            builds.display()
        ),
    )
}

/// The most compiler jobs the builds in `log` ran at once.
fn peak_jobs(log: &str) -> u32 {
    let builds: Vec<(f64, f64, u32)> = log
        .lines()
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            let number = |at: usize| words[at].parse::<f64>().expect("a time");
            (number(0), number(1), words[2].parse().expect("a job count"))
        })
        .collect();
    builds
        .iter()
        .map(|(start, _, _)| {
            builds
                .iter()
                .filter(|(from, to, _)| from <= start && start < to)
                .map(|(_, _, jobs)| jobs)
                .sum()
        })
        .max()
        .unwrap_or(0)
}

fn workspace_with_zeta() -> Sample {
    let sample = workspace("");
    let root = sample.dir.path();
    let mut config = String::from("[share]\ncpu = '3'\n");
    for name in ["alpha", "beta", "gamma", "zeta"] {
        let extra = if name == "zeta" {
            "features = ['x']\ntarget-dir = 'target-zeta'"
        } else {
            "cache-inputs = 'declared'"
        };
        config.push_str(&format!(
            "[boundary.lane-{name}]\npaths = ['{name}/**', 'dep/**', 'Cargo.toml', 'Cargo.lock']\n\
             [target.{name}]\nboundary = 'lane-{name}'\nrunner = 'rust'\npackages = ['{name}']\n{extra}\n"
        ));
    }
    write(root, "fastgate.toml", &config);
    write(root, "alpha/src/lib.rs", "#[test]\nfn alpha() {}\n");
    write_crate(
        root,
        "zeta",
        "[features]\nx = []\n",
        "#[test]\nfn zeta() {}\n",
    );
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['dep', 'alpha', 'beta', 'gamma', 'zeta']\n",
    )
    .expect("workspace");
    generate_lockfile(root);
    write(root, ".gitignore", "/target\n/target-zeta\n");
    commit(root, "zeta");
    sample
}

/// `beta` and `gamma` have no stored pass when the coordinator decides reuse, so the coordinator
/// launches workers for `alpha`, `beta` and `gamma` together (holding all three threads). Between
/// the coordinator's decision and the workers' own reuse lookups, another run stores verified
/// passes for `beta` and `gamma`, so they reuse them and retire in their workers while `alpha`
/// builds the group on all three threads. Their threads must stay with that build, so `zeta`,
/// which builds on its own, waits for them rather than compiling beside it on top of the lease.
#[test]
fn members_that_end_before_the_group_build_keep_funding_it() {
    let sample = workspace_with_zeta();
    let root = sample.dir.path();
    let alpha_build_rs = r#"fn main() {
    println!("cargo::rerun-if-changed=src/lib.rs");
    let slow = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/.slow-alpha");
    if slow.exists() {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
}
"#;
    fs::write(root.join("alpha/build.rs"), alpha_build_rs).expect("alpha build script");
    fs::write(root.join("zeta/build.rs"), SLOW_BUILD).expect("zeta build script");
    commit(root, "slow build scripts");

    let tools = tempfile::tempdir().expect("tools");
    let builds = tools.path().join("builds");
    let outer_lease = tools.path().join("outer-lease");
    let stored = tools.path().join("stored");
    let gate_lock = tools.path().join("gate.lock");
    let fastgate_bin = env!("CARGO_BIN_EXE_fastgate");
    // A `cargo` shim that records every `--no-run` build with its start/end/jobs, and once the
    // coordinator's reuse check (`cargo -vV` #1) has missed, stores verified passes for `beta` and
    // `gamma` via a real concurrent `fastgate run beta gamma` before any worker checks reuse. The
    // concurrent run leaves out what fastgate adds to its own questions, as another agent's would.
    let path = fixture::cargo_shim(
        tools.path(),
        &format!(
            r#"
if [ "$1" = -vV ]; then
    if [ ! -f '{stored}' ]; then
        if [ ! -f '{outer_lease}' ]; then
            exec 9>'{gate_lock}'
            flock 9
            if [ ! -f '{outer_lease}' ]; then
                printf '%s' "${{FASTGATE_LEASE:-}}" > '{outer_lease}'
            fi
            flock -u 9
        elif [ "${{FASTGATE_LEASE:-}}" = "$(cat '{outer_lease}')" ]; then
            exec 9>'{gate_lock}'
            flock 9
            if [ ! -f '{stored}' ]; then
                env -u FASTGATE_LEASE -u FASTGATE_LEASE_THREADS -u FASTGATE_CASE_LEASE -u FASTGATE_RUN_DIR -u FG_TEMP_CONTROL -u TMPDIR \
                    -u MISE_AUTO_INSTALL -u MISE_NOT_FOUND_AUTO_INSTALL -u RUSTUP_AUTO_INSTALL \
                    '{fastgate_bin}' run beta gamma --json --no-fail-fast > '{tools}/store.json'
                mkdir -p '{root}/target'
                touch '{root}/target/.slow-alpha'
                printf '#[test]\nfn alpha() {{}}\n// after concurrent store\n' > '{root}/alpha/src/lib.rs'
                touch '{stored}'
            fi
            flock -u 9
        fi
    fi
fi
if [ "$1" = test ]; then
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then
            start=$(date +%s.%N)
            "$real" "$@"
            status=$?
            if [ -f '{root}/target/.slow-alpha' ]; then
                echo "$start $(date +%s.%N) ${{CARGO_BUILD_JOBS:-0}}" >> '{builds}'
            fi
            exit $status
        fi
    done
fi
"#,
            stored = stored.display(),
            gate_lock = gate_lock.display(),
            outer_lease = outer_lease.display(),
            fastgate_bin = fastgate_bin,
            tools = tools.path().display(),
            root = root.display(),
            builds = builds.display(),
        ),
    );

    let out = sample
        .kept_command()
        .envs([crate::common::RUN_MEMORY])
        .envs([crate::common::FIXED_QUEUE])
        .env("PATH", &path)
        .args(["run", "alpha", "beta", "gamma", "zeta"])
        .args(["--json", "--no-fail-fast"])
        .output()
        .expect("run");
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    // They reuse the passes stored after the coordinator looked.
    assert_reused(&doc, &["beta", "gamma"]);
    let log = fs::read_to_string(&builds).expect("build log");
    assert!(
        log.lines().any(|line| line.ends_with(" 3")),
        "the group build ran on all three threads:\n{log}"
    );
    let peak = peak_jobs(&log);
    assert!(
        peak <= 3,
        "{peak} compiler jobs at once on a 3-thread lease:\n{log}"
    );
}

/// Passes settled before any worker starts hold no threads, and the remaining builds take turns, so
/// each gets the whole lease and together they never exceed it.
#[test]
fn reused_members_settled_before_workers_leave_their_threads_for_other_builds() {
    let sample = workspace_with_zeta();
    let root = sample.dir.path();
    let tools = tempfile::tempdir().expect("tools");
    let path = timed(tools.path());
    let run = |targets: &[&str]| {
        let out = sample
            .kept_command()
            .envs([crate::common::RUN_MEMORY])
            .envs([crate::common::FIXED_QUEUE])
            .env("PATH", &path)
            .arg("run")
            .args(targets)
            .args(["--json", "--no-fail-fast"])
            .output()
            .expect("run");
        let (doc, exit) = document(&out);
        assert_eq!(exit, 0, "{doc}");
        doc
    };
    run(&["alpha", "beta", "gamma"]);
    // A source written too recently has a time that cannot be trusted yet.
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_reused(&run(&["alpha", "beta", "gamma"]), &["beta", "gamma"]);

    write(root, "alpha/build.rs", SLOW_BUILD);
    write(
        root,
        "alpha/src/lib.rs",
        "#[test]\nfn alpha() {}\n// edited\n",
    );
    write(root, "zeta/build.rs", SLOW_BUILD);
    write(tools.path(), "builds", "");
    let doc = run(&["alpha", "beta", "gamma", "zeta"]);
    assert_reused(&doc, &["beta", "gamma"]);
    let log = fs::read_to_string(tools.path().join("builds")).expect("build log");
    let jobs: Vec<u32> = log
        .lines()
        .map(|line| {
            line.split(' ')
                .nth(2)
                .expect("job count")
                .parse()
                .expect("u32")
        })
        .collect();
    assert_eq!(jobs.len(), 2, "alpha and zeta both built:\n{log}");
    assert!(
        jobs.iter().all(|&j| j == 3),
        "each build had the whole lease:\n{log}"
    );
    assert_eq!(peak_jobs(&log), 3, "alpha and zeta built in turn:\n{log}");
}

#[test]
fn three_targets_of_one_workspace_make_one_cargo_build() {
    let sample = workspace("");
    expect_extra(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    for name in ["alpha", "beta", "gamma"] {
        let row = target(&doc, name);
        assert_eq!(row["status"], "passed", "{doc}");
        assert_eq!(row["cases"]["passed"], 1, "{doc}");
        assert_eq!(row["rust_build"], "group", "{doc}");
    }
}

/// Leaves `gamma` broken and `alpha` indifferent to features, because a group build that stops at
/// `gamma` may or may not have reached `alpha` before the target builds alone.
fn break_gamma(sample: &Sample) {
    let root = sample.dir.path();
    fs::write(root.join("gamma/src/lib.rs"), "invalid Rust code").expect("break");
    fs::write(root.join("alpha/src/lib.rs"), "#[test]\nfn alpha() {}\n").expect("neutral");
}

#[test]
fn a_broken_crate_of_an_unselected_member_leaves_the_selected_targets_green() {
    let sample = workspace("");
    break_gamma(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(
        packages(&calls[0]),
        ["alpha", "beta", "gamma"],
        "the declared group builds first: {calls:?}"
    );
    for call in &calls[1..] {
        assert_eq!(packages(call).len(), 1, "then a target alone: {calls:?}");
    }
    for name in ["alpha", "beta"] {
        let row = target(&doc, name);
        assert_eq!(row["status"], "passed", "{doc}");
        assert_eq!(row["cases"]["passed"], 1, "{doc}");
    }
}

#[test]
fn a_target_whose_tests_did_not_build_fails_alone() {
    let sample = workspace("");
    break_gamma(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_ne!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[1..].iter().all(|call| packages(call) != ["gamma"]),
        "gamma's own error needs no second build: {calls:?}"
    );
    // A build failure stops the run's other targets even without fail-fast, so a sibling that had
    // not finished is stopped; none fails for gamma's error.
    for name in ["alpha", "beta"] {
        let status = &target(&doc, name)["status"];
        assert!(status == "passed" || status == "not_run", "{doc}");
    }
    assert_eq!(target(&doc, "gamma")["status"], "failed", "{doc}");
    assert!(
        doc.to_string()
            .contains("target `gamma`: Cargo failed to build the tests (`gamma` did not compile)"),
        "{doc}"
    );
}

#[test]
fn build_once_off_gives_each_target_its_own_cargo_call() {
    let sample = workspace("[rust]\nbuild-once = false\n");
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma"], &path);
    assert_eq!(exit, 0, "{doc}");
    let mut calls = calls(tools.path());
    calls.sort();
    assert_eq!(calls.len(), 3, "{calls:?}");
    for (call, name) in calls.iter().zip(["alpha", "beta", "gamma"]) {
        assert_eq!(packages(call), [name], "{calls:?}");
        assert_eq!(target(&doc, name)["rust_build"], "alone", "{doc}");
    }
}

#[test]
fn one_target_builds_alone_or_with_its_group_as_the_mode_says() {
    for (rust, mode) in [("", "alone"), ("[rust]\none-target = 'group'\n", "group")] {
        let sample = workspace(rust);
        let tools = tempfile::tempdir().expect("tools");
        let path = recording(tools.path());
        let (doc, exit) = run(&sample, &["alpha"], &path);
        let calls = calls(tools.path());
        assert_eq!(calls.len(), 1, "{mode}: {calls:?}");
        assert_eq!(target(&doc, "alpha")["rust_build"], mode, "{doc}");
        if mode == "alone" {
            assert_eq!(exit, 0, "its own features leave `extra` off: {doc}");
            assert_eq!(packages(&calls[0]), ["alpha"], "{calls:?}");
        } else {
            assert_eq!(exit, 1, "the group's features turn `extra` on: {doc}");
            assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
            expect_extra(&sample);
            let (doc, exit) = run(&sample, &["alpha"], &path);
            assert_eq!(exit, 0, "{doc}");
        }
    }
}

/// Two runs inside one queue lease, with an edit between them.
const NESTED: &str = r#"
"$1" run alpha beta --json --no-fail-fast > first.json || true
printf '#[test]\nfn alpha() { panic!("edited after the first run"); }\n' > alpha/src/lib.rs
"$1" run alpha beta --json --no-fail-fast > second.json || true
"#;

#[test]
fn a_second_run_in_the_same_lease_builds_again_and_sees_the_edit() {
    let sample = workspace("");
    expect_extra(&sample);
    let root = sample.dir.path();
    let (mut cmd, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let out = cmd
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .args([
            "queue", "exec", "--memory", "2GiB", "--", "sh", "-ec", NESTED,
        ])
        .args(["nested", env!("CARGO_BIN_EXE_fastgate")])
        .output()
        .expect("queue exec");
    let report = |name: &str| -> Value {
        let text = fs::read_to_string(root.join(name)).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_else(|err| panic!("{name}: {err}: {text}\n{out:?}"))
    };
    let first = report("first.json");
    assert_eq!(target(&first, "alpha")["status"], "passed", "{first}");
    assert_eq!(target(&first, "alpha")["rust_build"], "group", "{first}");
    let second = report("second.json");
    assert_eq!(target(&second, "alpha")["status"], "failed", "{second}");
    assert_eq!(target(&second, "alpha")["rust_build"], "group", "{second}");
    assert_eq!(target(&second, "beta")["status"], "passed", "{second}");
}

/// Holds `alpha`'s build back until `gamma`'s error has stopped the group's build.
pub(super) const SLOW_BUILD: &str =
    "fn main() { std::thread::sleep(std::time::Duration::from_secs(5)); }\n";

#[test]
fn a_target_its_groups_failed_build_never_reached_reports_its_own_features() {
    let sample = workspace("");
    let root = sample.dir.path();
    fs::write(root.join("gamma/src/lib.rs"), "invalid Rust code").expect("break");
    fs::write(root.join("alpha/build.rs"), SLOW_BUILD).expect("build script");
    fs::write(
        root.join("alpha/src/lib.rs"),
        "#[test]\nfn alpha() { assert!(!dep::extra(), \"built with the group's features\"); }\n",
    )
    .expect("alpha");
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[1..].iter().any(|call| packages(call) == ["alpha"]),
        "alpha built alone: {calls:?}"
    );
    let alpha = target(&doc, "alpha");
    assert_eq!(alpha["status"], "passed", "{doc}");
    assert_eq!(alpha["rust_build"], "alone", "{doc}");
    let beta = target(&doc, "beta");
    assert_eq!(beta["status"], "passed", "{doc}");
    let built_alone = calls[1..].iter().any(|call| packages(call) == ["beta"]);
    let expected = if built_alone { "alone" } else { "group" };
    assert_eq!(beta["rust_build"], expected, "{calls:?}\n{doc}");
}

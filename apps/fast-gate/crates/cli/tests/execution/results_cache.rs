use crate::common::{Sample, code, stdout};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn delta_runs_targets_without_observed_evidence_and_keeps_the_explanation() {
    let s = Sample::new();
    let (changed, first) = s.json(&["run", "--changed", "HEAD~1"]);
    let (delta, next) = s.json(&["run", "--delta", "HEAD~1"]);
    assert_eq!(code(&first), 0, "{}", stdout(&first));
    assert_eq!(code(&next), 0, "{}", stdout(&next));
    assert_eq!(changed["base"], delta["base"]);
    assert_eq!(delta["targets"][0]["status"], "passed");
    assert_eq!(
        delta["cache"],
        json!([{
            "target": "t",
            "decision": "unkeyable",
            "why": "the target has no verified protected execution view"
        }])
    );
    let dir = Path::new(delta["run_dir"].as_str().expect("run dir"));
    let bytes = std::fs::read(dir.join("cache.json")).expect("retained explanation");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).expect("json"),
        delta["cache"]
    );
}

#[test]
fn rerun_and_filtered_runs_bypass_reuse() {
    let s = Sample::new();
    for extra in [vec!["--rerun"], vec!["--no-cache"], vec!["--case", "t"]] {
        let (doc, out) = s.json(&[vec!["run", "t"], extra].concat());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "bypassed");
        assert_eq!(doc["targets"][0]["status"], "passed");
    }
}

#[test]
fn landing_explicitly_bypasses_result_reuse() {
    let s = Sample::new();
    let out = s.run_env(&["run", "t", "--json"], &[("CTL_MERGE", "1")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("run document");
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(
        doc["cache"][0],
        json!({
            "target": "t",
            "decision": "bypassed",
            "why": "landing checks use the full selection"
        })
    );
}

#[test]
fn why_shows_the_reason_even_with_only_summary_output() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--quiet", "--why"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("cache t — the target has no verified protected execution view"));
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_the_pass_and_runs_again_after_a_one_byte_edit() {
    verify_live_reuse("");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_a_pass_that_observed_cpu_affinity() {
    verify_live_reuse(", \"affinity\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_the_same_relative_command_name_seen_by_the_ordinary_runner() {
    verify_live_reuse(", \"name\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_a_command_with_independent_stdout_and_stderr() {
    verify_live_reuse(", \"pipes\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_the_ordinary_working_directory_spelling() {
    verify_live_reuse(", \"cwd={checkout}\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_the_same_scrubbed_environment_locale_and_timezone() {
    verify_live_reuse(", \"locale\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_the_same_kernel_startup_stack() {
    verify_live_reuse(", \"kernel-stack\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_an_eof_only_stdin() {
    verify_live_reuse(", \"stdin\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_a_declared_variable_with_the_old_carrier_name() {
    verify_live_reuse(", \"wire-name\"");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_when_it_lists_the_generated_run_directory() {
    let fixture = LiveCommand::new(", \"run-dir\"", "15s");
    let policy = fixture.root.join("fast-gate.toml");
    let text = std::fs::read_to_string(&policy).unwrap();
    std::fs::write(
        &policy,
        text.replace("environment = []", "environment = [\"FASTGATE_RUN_DIR\"]"),
    )
    .unwrap();
    fixture.wait_for_source();
    for _ in 0..2 {
        let (status, doc) = fixture.run();
        assert_eq!(status, 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
    }
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_after_observing_supplementary_groups() {
    let fixture = LiveCommand::new(", \"groups\"", "15s");
    fixture.wait_for_source();
    let (ordinary, _) = fixture.run_env(&[("CTL_MERGE", "1")]);
    for _ in 0..2 {
        let (status, doc) = fixture.run();
        assert_eq!(status, ordinary, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
    }
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_after_the_checkout_becomes_noexec() {
    use fast_gate_queue::lanes::{NoexecCheckout, Snapshot, Source};
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;

    // Keep Git's metadata on the original filesystem, outside the mounted project.
    let fixture = LiveCommand::make("", "15s", true);
    let root = &fixture.root;
    fixture.wait_for_source();
    let (status, initial) = fixture.run();
    assert_eq!(status, 0, "{initial}");
    assert_eq!(initial["cache"][0]["decision"], "miss", "{initial}");
    let (status, hit) = fixture.run();
    assert_eq!(status, 0, "{hit}");
    assert_eq!(hit["cache"][0]["decision"], "hit", "{hit}");

    let program = root.join("command");
    let files = ["command", "input", "fast-gate.toml"].map(|name| {
        let path = root.join(name);
        let mode = path.metadata().unwrap().permissions().mode() & 0o777;
        (name, std::fs::read(path).unwrap(), mode)
    });
    let snapshot = Snapshot::new(
        files
            .iter()
            .map(|(name, bytes, mode)| ((*name).into(), Source::FileMode { bytes, mode: *mode })),
    )
    .unwrap();
    let mount: NoexecCheckout = refuse_late_noexec_overlay(root, &program, &snapshot);
    let dir = std::fs::File::open(root).unwrap();
    assert!(
        !fast_gate_process::sandbox::launch::MountPolicy::read(dir)
            .unwrap()
            .can_execute()
    );
    let error = std::process::Command::new(&program)
        .arg("input")
        .current_dir(root)
        .output()
        .expect_err("Linux must refuse to execute the static fixture");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);

    let (ordinary, baseline) = fixture.run_env(&[("CTL_MERGE", "1")]);
    let (enabled, doc) = fixture.run();
    assert_eq!(ordinary, 3, "{baseline}");
    assert_eq!(enabled, ordinary, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
    mount.unmount().unwrap();
}

fn refuse_late_noexec_overlay(
    root: &Path,
    program: &Path,
    snapshot: &fast_gate_queue::lanes::Snapshot<'_>,
) -> fast_gate_queue::lanes::NoexecCheckout {
    use fast_gate_process::{
        deadline::MonotonicDeadline,
        sandbox::launch::{Command, OrdinaryExecutable, Pending},
    };
    use fast_gate_queue::lanes::NoexecCheckout;
    use sha2::{Digest, Sha256};
    use std::{num::NonZeroU64, time::Duration};

    let pinned = OrdinaryExecutable::pin(program).unwrap();
    let helper = std::path::PathBuf::from(
        std::env::var_os("FAST_GATE_TEST_CACHE_HELPER").expect("real helper fixture"),
    );
    let command = Command {
        helper: &helper,
        helper_digest: Sha256::digest(std::fs::read(&helper).unwrap()).into(),
        provider: root,
        logical_root: root,
        private_shm_bytes: NonZeroU64::new(1 << 20).unwrap(),
        program,
        args: &["input".into()],
        environment: &Default::default(),
        machine: None,
        trace_output: None,
    };
    let cutoff = MonotonicDeadline::after(Duration::from_secs(10)).unwrap();
    let (mut pending, capture) =
        Pending::with_output(&command, &[], cutoff, 4096, &pinned).unwrap();
    let (launcher, args) = pending.argv().split_first().unwrap();
    let mut launch = std::process::Command::new(launcher);
    launch.args(args);
    launch.stdin(pending.take_stdin().unwrap());
    launch
        .stdout(pending.take_stdout())
        .stderr(pending.take_stderr());
    let mut child = fast_gate_process::process::reaper::spawn(&mut launch).unwrap();
    drop(launch);
    let mut overlay = None;
    let authorized = pending.authorize(|_| {
        pinned.recheck(program)?;
        overlay = Some(NoexecCheckout::mount(root, snapshot)?);
        assert!(pinned.policy().can_execute());
        assert!(pinned.recheck(program).is_err());
        Ok(())
    });
    let status = child.wait().unwrap();
    authorized.expect("the supervisor released the helper after mounting the overlay");
    let output = String::from_utf8(capture.finish(cutoff).unwrap()).unwrap();
    assert_eq!(status.code(), Some(3), "{output}");
    assert!(
        output.contains("mount serving the ordinary executable changed"),
        "{output}"
    );
    overlay.expect("mounted while the sealed helper waited for permission")
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_hits_or_publications_in_the_multi_target_graph() {
    use std::io::Write;

    let fixture = LiveCommand::new("", "15s");
    let path = fixture.root.join("fast-gate.toml");
    writeln!(
        std::fs::OpenOptions::new().append(true).open(path).unwrap(),
        "[target.u]\nrunner = \"command\"\ncommand = [\"./command\", \"input\"]\n\
         [target.u.env]\nLC_ALL = \"C\"\nTZ = \"UTC0\"\n\
         [target.u.audit]\nstrict = true\nenvironment = []",
    )
    .unwrap();
    fixture.wait_for_source();

    let (status, cold) = fixture.run();
    assert_eq!(
        (status, &cold["cache"][0]["decision"]),
        (0, &json!("miss")),
        "{cold}"
    );
    let (status, hit) = fixture.run();
    assert_eq!(
        (status, &hit["cache"][0]["decision"]),
        (0, &json!("hit")),
        "{hit}"
    );
    let graph = fixture.invoke(&["run", "t", "u", "--json"], &[]);
    let doc: Value = serde_json::from_slice(&graph.stdout).unwrap();
    assert_eq!(code(&graph), 0, "{doc}");
    for (index, target) in ["t", "u"].into_iter().enumerate() {
        assert_eq!(doc["targets"][index]["name"], target, "{doc}");
        assert_eq!(doc["targets"][index]["status"], "passed", "{doc}");
        assert_eq!(doc["cache"][index]["target"], target, "{doc}");
        assert_eq!(doc["cache"][index]["decision"], "unkeyable", "{doc}");
    }
    let single = fixture.invoke(&["run", "u", "--json"], &[]);
    let doc: Value = serde_json::from_slice(&single.stdout).unwrap();
    assert_eq!(
        (code(&single), &doc["cache"][0]["decision"]),
        (0, &json!("miss")),
        "{doc}"
    );
}

fn verify_live_reuse(extra_arg: &str) {
    let fixture = LiveCommand::new(extra_arg, "15s");
    fixture.wait_for_source();
    let (status, ordinary) = fixture.run_env(&[("CTL_MERGE", "1")]);
    assert_eq!(status, 0, "{ordinary}");
    let mut measured = std::time::Instant::now();
    let (status, first) = fixture.run();
    let cold = measured.elapsed();
    assert_eq!(
        (status, &first["cache"][0]["decision"]),
        (0, &json!("miss")),
        "{first}"
    );
    measured = std::time::Instant::now();
    let (status, second) = fixture.run();
    let warm = measured.elapsed();
    assert_eq!(
        (status, &second["cache"][0]["decision"]),
        (0, &json!("hit")),
        "{second}"
    );
    assert_eq!(second["width"], 0);
    std::fs::write(fixture.work.path().join("input"), b"!").unwrap();
    measured = std::time::Instant::now();
    let (status, third) = fixture.run();
    let edited = measured.elapsed();
    assert_eq!(
        (status, &third["targets"][0]["status"]),
        (1, &json!("failed")),
        "{third}"
    );
    assert_ne!(third["cache"][0]["decision"], "hit", "{third}");
    assert!(
        third["width"].as_u64().is_some_and(|width| width > 0),
        "{third}"
    );
    println!("whole command cold={cold:?}, hit={warm:?}, edited={edited:?}");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_result_after_the_sealed_runtime_cap() {
    let fixture = LiveCommand::new(", \"hang\"", "5s");
    let (status, doc) = fixture.run();
    assert_eq!(status, 3, "{doc}");
    assert!(
        doc.to_string().contains("reached its caller's deadline"),
        "{doc}"
    );
    assert_ne!(doc["cache"][0]["decision"], "hit");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_for_a_command_exiting_two() {
    let fixture = LiveCommand::new(", \"exit-two\"", "15s");
    let (status, doc) = fixture.run();
    assert_eq!(status, 1, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "failed");
    assert_eq!(doc["cache"][0]["decision"], "unkeyable");
    assert!(
        doc.to_string()
            .contains("protected command for t exited with status 2"),
        "{doc}"
    );
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_and_shows_both_sealed_failure_streams() {
    let verify = |text: &str| {
        assert!(text.contains("protected stdout sample"), "{text}");
        assert!(text.contains("protected stderr sample"), "{text}");
        assert!(!text.contains("synthetic-output-credential"));
    };
    let vars = [("FIXTURE_TEST_TOKEN", "synthetic-output-credential")];
    let fixture = LiveCommand::new(", \"output\"", "15s");
    let (status, doc) = fixture.run_env(&vars);
    assert_eq!(status, 1, "{doc}");
    assert!(
        doc.to_string()
            .contains("protected command for t exited with status 1"),
        "{doc}"
    );
    verify(&doc.to_string());
    let log = Path::new(doc["run_dir"].as_str().unwrap()).join("t.log");
    verify(&std::fs::read_to_string(log).unwrap());

    let fixture = LiveCommand::new(", \"output\"", "15s");
    let text = fixture.invoke(&["run", "t"], &vars);
    assert_eq!(code(&text), 1);
    verify(&stdout(&text));
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_when_an_untracked_name_changes_the_verdict() {
    for ignored in [false, true] {
        let fixture = LiveCommand::new(", \"visible\"", "15s");
        let root = fixture.work.path();
        if ignored {
            std::fs::write(root.join(".gitignore"), b"/visible\n").unwrap();
        }
        std::fs::write(root.join("visible"), b"a harmless fixture").unwrap();
        for attempt in 0..2 {
            let (status, doc) = fixture.run();
            assert_eq!(status, 1, "{doc}");
            assert_eq!(doc["targets"][0]["status"], "failed", "{doc}");
            assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
            assert_eq!(
                doc.to_string()
                    .contains("protected command for t exited with status 1"),
                !ignored && attempt == 0,
                "{doc}",
            );
        }
    }
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_when_a_recorded_absence_now_exists() {
    let fixture = LiveCommand::new(", \"visible\"", "15s");
    let root = &fixture.root;
    std::fs::write(root.join(".git/info/exclude"), b"/visible\n").unwrap();
    fixture.wait_for_source();
    let (status, doc) = fixture.run();
    assert_eq!(status, 0, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "miss", "{doc}");
    let (status, doc) = fixture.run();
    assert_eq!(status, 0, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "hit", "{doc}");

    std::fs::write(root.join("visible"), b"an ignored fixture").unwrap();
    let (status, doc) = fixture.run();
    assert_eq!(status, 1, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_source_with_an_outside_hardlink() {
    let fixture = LiveCommand::new("", "15s");
    let outside = tempfile::tempdir().unwrap();
    let private = outside.path().join("outside-synthetic-input");
    std::fs::write(&private, b"synthetic bytes outside the checkout").unwrap();
    std::fs::hard_link(private, fixture.work.path().join("visible-alias")).unwrap();
    let (status, doc) = fixture.run();
    assert_eq!(status, 0, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "unkeyable");
    let run_dir = Path::new(doc["run_dir"].as_str().unwrap());
    let project = run_dir.parent().unwrap().file_name().unwrap();
    assert!(
        !fixture
            .home
            .path()
            .join("cache")
            .join(project)
            .join("results/command-source")
            .exists()
    );
}

#[test]
#[ignore = "requires the real FUSE provider, native tracer and user systemd manager"]
fn a_real_run_reuses_no_pass_after_an_input_changes_in_the_second_credit_sample() {
    for (initial_local, edit, expected) in [
        (true, "printf '!' > input", 1),
        (true, "printf '!' > input; printf A > input", 0),
        (true, "chmod 644 command", 3),
        (
            true,
            "printf '[target.t.audit]\nstrict = false\n' > fast-gate.local.toml",
            0,
        ),
        (true, "rm fast-gate.local.toml", 0),
        (false, "touch fast-gate.local.toml", 0),
    ] {
        let fixture = LiveCommand::new(", \"affinity\"", "15s");
        let root = fixture.work.path();
        std::fs::write(root.join(".git/info/exclude"), b"/fast-gate.local.toml\n").unwrap();
        if initial_local {
            std::fs::write(root.join("fast-gate.local.toml"), b"").unwrap();
        }
        fixture.wait_for_source();
        let (status, doc) = fixture.run();
        assert_eq!(
            (status, &doc["cache"][0]["decision"]),
            (0, &json!("miss")),
            "{doc}"
        );
        let shim = git_credit_edit(edit);
        let path = std::env::join_paths(
            std::iter::once(shim.path().to_owned())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let (status, doc) = fixture.run_env(&[("PATH", path.to_str().unwrap())]);
        assert!(
            shim.path().join("edited").is_file(),
            "the edit reached the live check"
        );
        assert_ne!(doc["cache"][0]["decision"], "hit", "{doc}");
        assert_eq!(status, expected, "{doc}");
        if expected == 0 {
            assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
        }
    }
}

fn git_credit_edit(edit: &str) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let shim = tempfile::tempdir().unwrap();
    let git = shim.path().join("git");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = '-C' ] && [ "$3" = 'ls-files' ] && [ "$6" = '--others' ]; then
    n=$(cat "$0.count" 2>/dev/null || true)
    n=$((n+1))
    printf '%s' "$n" > "$0.count"
    # Source capture collects and rechecks the names. Then each credit sample reads them.
    if [ "$n" = 4 ]; then
        (cd "$2" && {edit}) || exit 2
        touch "{base}/edited"
    fi
fi
exec /usr/bin/git "$@"
"#,
        base = shim.path().display()
    );
    std::fs::write(&git, script).unwrap();
    std::fs::set_permissions(git, std::fs::Permissions::from_mode(0o755)).unwrap();
    shim
}

struct LiveCommand {
    work: tempfile::TempDir,
    root: std::path::PathBuf,
    home: tempfile::TempDir,
}

impl LiveCommand {
    fn new(extra_arg: &str, timeout: &str) -> Self {
        Self::make(extra_arg, timeout, false)
    }

    fn make(extra_arg: &str, timeout: &str, nested: bool) -> Self {
        use std::os::unix::fs::PermissionsExt;

        let work = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = if nested {
            let root = work.path().join("project");
            std::fs::create_dir(&root).unwrap();
            root
        } else {
            work.path().to_owned()
        };
        let program = root.join("command");
        let source =
            std::env::var_os("FAST_GATE_TEST_CACHE_COMMAND").expect("static command fixture");
        std::fs::copy(source, &program).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("input"), b"A").unwrap();
        let extra_arg = extra_arg.replace("{checkout}", root.to_str().unwrap());
        let test_env = if extra_arg.contains(r#""locale""#) {
            "FAST_GATE_TEST_VALUE = \"bound\""
        } else if extra_arg.contains(r#""wire-name""#) {
            "FASTGATE_PAYLOAD_VALUE_1 = \"preserved\""
        } else {
            ""
        };
        std::fs::write(
            root.join("fast-gate.toml"),
            format!(
                r#"
[project]
deterministic-apart-from-traced-inputs = true
result-cache-clock-ttl = "5m"

[target.t]
runner = "command"
command = ["./command", "input"{extra_arg}]
timeout = "{timeout}"

[target.t.env]
LC_ALL = "C"
TZ = "UTC0"
{test_env}

[target.t.audit]
strict = true
environment = []
"#
            ),
        )
        .unwrap();
        crate::common::git(work.path(), &["init", "-q", "-b", "main"]);
        crate::common::git(work.path(), &["add", "-A"]);
        crate::common::git(work.path(), &["commit", "-q", "-m", "tracked inputs"]);
        Self { work, root, home }
    }

    fn wait_for_source(&self) {
        use std::os::unix::fs::MetadataExt;
        let changed = ["command", "input", "fast-gate.toml"]
            .map(|path| {
                let stat = std::fs::metadata(self.root.join(path)).unwrap();
                std::time::UNIX_EPOCH
                    + std::time::Duration::new(stat.ctime() as u64, stat.ctime_nsec() as u32)
            })
            .into_iter()
            .max()
            .unwrap();
        wait_until_cacheable(changed);
    }

    fn run(&self) -> (i32, Value) {
        self.run_env(&[])
    }

    fn run_env(&self, env: &[(&str, &str)]) -> (i32, Value) {
        let out = self.invoke(&["run", "t", "--json"], env);
        let doc = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|why| panic!("{why}: {}", stdout(&out)));
        (code(&out), doc)
    }

    fn invoke(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let mut vars = vec![("FASTGATE_GUARD", "required")];
        if self.root != self.work.path() {
            vars.push(("GIT_DISCOVERY_ACROSS_FILESYSTEM", "1"));
        }
        vars.extend_from_slice(env);
        crate::common::fixture::run(&self.root, self.home.path(), args, &vars)
    }
}

fn wait_until_cacheable(changed: std::time::SystemTime) {
    use std::time::{Duration, SystemTime};
    let cacheable = changed + Duration::from_secs(2);
    let left = || {
        cacheable
            .duration_since(SystemTime::now())
            .unwrap_or_default()
    };
    while !left().is_zero() {
        std::thread::park_timeout(left());
    }
}

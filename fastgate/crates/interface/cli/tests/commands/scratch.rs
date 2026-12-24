//! Private outputs and owned producers are recovered after the CLI dies.

use crate::common;
use crate::common::interrupt::STOPS;
use crate::common::{Sample, alive, code, tidy};
use fastgate_base::test_wait::HUNG;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn the_next_run_sweeps_an_unguarded_producer_after_the_cli_is_killed() {
    recover("off");
}

#[test]
fn the_next_run_sweeps_a_guarded_producer_after_the_cli_is_killed() {
    if !common::guard_off() {
        recover("required");
    }
}

fn recover(guard: &str) {
    let s = Sample::new();
    let runtime = tempfile::tempdir_in("/dev/shm").expect("private tmpfs runtime");
    let address = if guard == "required" {
        let actual =
            std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("runtime"));
        let bus = actual.join("bus");
        std::os::unix::fs::symlink(&bus, runtime.path().join("bus"))
            .expect("connect fixture to user bus");
        std::os::unix::fs::symlink(actual.join("systemd"), runtime.path().join("systemd"))
            .expect("connect fixture to user manager");
        format!("unix:path={}", bus.display())
    } else {
        String::new()
    };
    let marker = s.dir.path().join("producer");
    let project = s.dir.path().join("producer.toml");
    crate::common::write_project(
        &project,
        format!(
            "[target.e]\nrunner = \"command\"\njunit = true\ncommand = [\"sh\", \"-c\", \
             \"echo raw-producer-output > \\\"$FASTGATE_JUNIT\\\"; printf '%s\\\\n%s\\\\n' \
             \\\"$$\\\" \\\"$FASTGATE_JUNIT\\\" > '{}'; exec sleep 600\"]\n",
            marker.display(),
        ),
    )
    .expect("write config");
    let stderr = s.dir.path().join("recovery-run.stderr");
    let mut child = s
        .command()
        .args(["run", "--config", project.to_str().expect("path")])
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .env("FASTGATE_GUARD", guard)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&stderr).expect("capture stderr"))
        .spawn()
        .expect("run");
    let started = s.await_admission(&mut child);
    let marker = loop {
        if let Ok(mark) = std::fs::read_to_string(&marker)
            && mark.lines().count() == 2
            && mark.ends_with('\n')
        {
            break mark;
        }
        let gone = child.try_wait().expect("status");
        if gone.is_some() || started.elapsed() >= HUNG {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "producer didn't start: {}",
                std::fs::read_to_string(&stderr).expect("stderr")
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (pid, path) = marker
        .trim_end()
        .split_once('\n')
        .expect("producer and path");
    let pid = pid.parse().expect("producer pid");
    let raw = Path::new(path);
    let run = raw.ancestors().nth(3).expect("scratch run");
    let stable = s.scratch();
    let active = raw.exists() && run.parent() == Some(stable.as_path());
    let lease = run
        .file_name()
        .and_then(|name| name.to_str())
        .expect("run ID");
    let (worker, birth) = s
        .queue_entries("launch")
        .find_map(|entry| {
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{lease}+"))
            {
                return None;
            }
            let text = std::fs::read_to_string(entry.path()).ok()?;
            text.lines().find_map(|line| {
                // The start line may also name the launcher scope's activation.
                let mut fields = line.strip_prefix("started ")?.split(' ');
                Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
            })
        })
        .expect("the runner's acknowledged identity");
    kill_worker(worker, birth).expect("signal the pinned, acknowledged runner");
    assert!(!child.wait().expect("reap starter").success());
    assert!(
        raw.is_file(),
        "the process died before it could clean its output"
    );
    // The producer's config shares the folder, so it replaced the sample's boundaries.
    let own = s.dir.path().join("fastgate.toml");
    let text = common::project_text(&own).expect("the sample's config");
    common::write_test_project(&own, text).expect("the sample's config again");
    let next_runtime = tempfile::tempdir_in("/dev/shm").expect("new runtime");
    let out = s.run_env(
        &["run", "--json"],
        &[
            (
                "XDG_RUNTIME_DIR",
                next_runtime.path().to_str().expect("path"),
            ),
            ("FASTGATE_GUARD", "off"),
            ("DBUS_SESSION_BUS_ADDRESS", ""),
        ],
    );
    let gone = Instant::now();
    while alive(pid) && gone.elapsed() < STOPS {
        std::thread::sleep(Duration::from_millis(10));
    }
    let still_alive = alive(pid);
    if still_alive {
        tidy(pid);
    }
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    assert!(active, "{raw:?} did not use stable scratch");
    assert!(!still_alive, "the first producer survived the sweep");
    assert!(!run.exists(), "the next run left {run:?} behind");
}

fn kill_worker(pid: u32, birth: u64) -> Result<(), String> {
    use fastgate_queue::machine::procs;
    let pinned = procs::pin(pid)?;
    if !procs::same_process(pid, birth) {
        return Err(format!("process {pid} has a different start time"));
    }
    rustix::process::pidfd_send_signal(&pinned, rustix::process::Signal::KILL)
        .map_err(|e| format!("could not signal the pinned worker: {e}"))
}

#[test]
fn the_recovery_fixture_refuses_to_kill_a_pid_with_a_different_start_time() {
    use fastgate_queue::machine::procs;
    let mut child = Command::new("sleep")
        .arg("15")
        .spawn()
        .expect("owned fixture");
    let pid = child.id();
    let birth = procs::start_of(pid).expect("start time");
    let result = kill_worker(pid, birth + 1);
    let survived = child.try_wait().expect("observe child").is_none();
    let _ = child.kill();
    child.wait().expect("reap fixture");
    assert!(
        result
            .expect_err("wrong birth")
            .contains("different start time")
    );
    assert!(survived);
}

#[test]
fn a_previous_boot_record_cannot_signal_an_identical_live_process_identity() {
    use std::os::unix::process::CommandExt;

    let sample = Sample::new();
    let root = scratch_root(&sample);
    let stale = orphan(&root, "prior-boot-fixture");
    let mut child = Command::new("sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .expect("live group");
    let pid = child.id();
    let stat = std::fs::read_to_string(fastgate_base::proc::stat_path(pid)).expect("stat");
    let started = fastgate_base::proc::Stat::parse(&stat)
        .expect("name")
        .field(22)
        .expect("start");
    let this_boot = fastgate_base::process::boot_id().expect("boot ID");
    let prior_boot = if this_boot.starts_with('1') {
        "22222222-2222-2222-2222-222222222222"
    } else {
        "11111111-1111-1111-1111-111111111111"
    };
    std::fs::write(
        stale.join(format!("group-{pid}")),
        format!("boot {prior_boot}\n{pid} {pid} {started}\n"),
    )
    .expect("previous boot group");
    std::fs::write(
        stale.join("scope"),
        format!("boot {prior_boot}\nfastgate_prior_boot_fixture.slice"),
    )
    .expect("previous boot slice");
    let legacy = orphan(&root, "legacy-fixture");
    std::fs::write(
        legacy.join(format!("group-{pid}")),
        format!("{pid} {pid} {started}\n"),
    )
    .expect("unversioned group record");
    let out = sample.run_env(&["run", "--json"], &[("FASTGATE_GUARD", "off")]);
    let survived = child.try_wait().expect("observe child").is_none();
    let _ = child.kill();
    child.wait().expect("reap fixture");
    assert!(survived, "stale recovery signalled an unrelated group");
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    assert!(
        legacy.exists(),
        "an unversioned record cannot prove retirement"
    );
    assert!(!stale.exists(), "stale identity did not retire");
}

fn scratch_root(sample: &Sample) -> PathBuf {
    let root = sample.scratch();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)
        .expect("private scratch root");
    root
}

/// A run folder a dead run of this fastgate left: its claim marker beside it, bound to the folder.
fn orphan(root: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::MetadataExt;

    let path = root.join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .expect("private orphan folder");
    std::fs::write(path.join(".fastgate-claim"), "").expect("producer claim");
    let meta = path.symlink_metadata().expect("orphan folder");
    let claim = serde_json::json!({
        "name": name,
        "phase": {"state": "bound", "device": meta.dev(), "inode": meta.ino()},
    });
    std::fs::write(root.join(format!(".claim-{name}")), claim.to_string()).expect("claim marker");
    path
}

#[test]
fn an_unretirable_scope_record_warns_and_both_guard_modes_start() {
    let sample = Sample::new();
    let path = orphan(&scratch_root(&sample), "unretirable-scope");
    let boot = fastgate_base::process::boot_id().expect("boot ID");
    let scope = path.join("scope");
    // A record that cannot identify its unit must fail retirement, even on a working manager.
    std::fs::write(&scope, format!("boot {boot}\nwrong-unit.slice")).expect("write scope record");
    let guards = if common::guard_off() {
        &["off"][..]
    } else {
        &["off", "required"][..]
    };
    for guard in guards {
        let out = sample.run_env(&["run", "--json"], &[("FASTGATE_GUARD", guard)]);
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
        assert_eq!(code(&out), 0, "{guard}: {doc}");
        assert_eq!(doc["targets"][0]["status"], "passed", "{guard}: {doc}");
        assert!(scope.is_file(), "{guard}: the record was lost");
        assert!(
            !doc.to_string().contains("rm -r"),
            "{guard}: a warning suggested deletion"
        );
        assert!(
            doc["diagnostics"]
                .as_array()
                .expect("diagnostics")
                .iter()
                .any(|d| {
                    d["severity"] == "warning"
                        && d["cause"]
                            .as_str()
                            .is_some_and(|s| s.contains("run `unretirable-scope`"))
                }),
            "{guard}: {doc}"
        );
    }
}

#[test]
fn a_home_inside_a_scratch_root_keeps_its_history() {
    let outer = Sample::new();
    let inner = Sample::new();
    let secret = "fixture-scratch-token-value";
    let home = scratch_root(&outer).join(format!("another-home-{secret}"));
    common::fixture::configure_home(&home);
    let inner_env = [
        ("FASTGATE_HOME", home.to_str().expect("home")),
        ("FASTGATE_GUARD", "off"),
    ];
    let run = inner.run_env(&["run", "--json"], &inner_env);
    assert_eq!(code(&run), 0, "{}", common::stdout(&run));
    let before = inner.run_env(&["times", "t", "--json"], &inner_env);
    assert_eq!(code(&before), 0, "{}", common::stdout(&before));

    let before_doc: serde_json::Value = serde_json::from_slice(&before.stdout).expect("JSON");
    assert_eq!(before_doc["cases"].as_array().expect("history").len(), 1);
    let sweep = outer.run_env(
        &["run", "--json"],
        &[("FASTGATE_GUARD", "off"), ("FIXTURE_TOKEN", secret)],
    );
    assert_eq!(code(&sweep), 0, "{}", common::stdout(&sweep));
    assert!(home.is_dir(), "the sweep deleted another configured home");
    assert!(!home.join(".lock").exists(), "the sweep touched the home");
    let after = inner.run_env(&["times", "t", "--json"], &inner_env);
    assert_eq!(code(&after), 0, "{}", common::stdout(&after));
    assert_eq!(before.stdout, after.stdout, "the home history changed");
    let doc: serde_json::Value = serde_json::from_slice(&sweep.stdout).expect("JSON");
    assert!(
        !doc.to_string().contains(secret),
        "the warning exposed a token"
    );
    assert!(
        doc["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|d| {
                d["severity"] == "warning"
                    && d["cause"].as_str().is_some_and(|s| {
                        s.contains("another-home-[redacted]") && s.contains("claim")
                    })
            }),
        "{doc}"
    );
}

#[test]
fn a_failed_raw_cleanup_leaves_the_claim_for_the_next_sweep() {
    let sample = Sample::new();
    let path = orphan(&scratch_root(&sample), "interrupted-retirement");
    // A file in place of a producer directory makes recursive raw cleanup fail.
    let raw = path.join("producer-unexpected");
    std::fs::write(&raw, "raw producer secret").expect("raw file");
    let out = sample.run_env(
        &["run", "--no-cache", "--json"],
        &[("FASTGATE_GUARD", "off")],
    );
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    assert!(path.join(".fastgate-claim").is_file());
    std::fs::remove_file(raw).expect("clear the cleanup fault");
    let out = sample.run_env(
        &["run", "--no-cache", "--json"],
        &[("FASTGATE_GUARD", "off")],
    );
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    assert!(!path.exists(), "the sweep did not retry");
}

/// An orphan whose raw output folder was left at `mode`, with a kept group record beside it and a
/// link to a read-only folder outside the claim. A `lock` holds its run lock, as a live run does.
struct RawOutput {
    mode: u32,
    group: PathBuf,
    work: PathBuf,
    outside: PathBuf,
    lock: Option<std::fs::File>,
}

impl RawOutput {
    fn new(sample: &Sample, root: &Path, mode: u32, locked: bool) -> Self {
        use std::fs::{self, File};
        use std::os::unix::fs::symlink;

        let path = orphan(root, &format!("raw-output-{mode:04o}"));
        let group = path.join("group-1");
        fs::write(&group, "1 1 1").expect("unstamped group record");
        let work = path.join("producer-fixture/work");
        fs::create_dir_all(&work).expect("producer work");
        for name in ["junit.xml", "stream.jsonl"] {
            fs::write(work.join(name), "raw producer secret").expect("raw file");
        }
        let outside = sample.dir.path().join(format!("outside-{mode:04o}"));
        fs::create_dir(&outside).expect("directory outside the claim");
        fs::write(outside.join("keep"), "outside data").expect("outside file");
        set_mode(&outside, 0o555);
        symlink(&outside, work.join("outside-link")).expect("producer symlink");
        set_mode(&work, mode);
        let lock = locked.then(|| {
            let lock = File::create(path.join(".lock")).expect("run lock");
            lock.lock().expect("hold the run lock");
            lock
        });
        Self {
            mode,
            group,
            work,
            outside,
            lock,
        }
    }
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("set the mode");
}

/// The permission bits of `path`, or `None` when nothing is there.
fn mode_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    let meta = path.symlink_metadata().ok()?;
    Some(meta.permissions().mode() & 0o777)
}

/// A sweep clears the raw output of a dead run beside its kept record, whatever mode its folder
/// was left at, and changes nothing while the run's lock is held.
#[test]
fn a_sweep_clears_raw_output_at_every_mode_without_following_links() {
    let sample = Sample::new();
    let root = scratch_root(&sample);
    // The first run has no `.lock` file; each other one is locked and cannot be listed, searched
    // or written.
    let mut runs = [(0o700, false), (0o555, true), (0o444, true), (0o000, true)]
        .map(|(mode, locked)| RawOutput::new(&sample, &root, mode, locked));
    let sweep = || {
        sample.run_env(
            &["run", "--no-cache", "--json"],
            &[("FASTGATE_GUARD", "off")],
        )
    };

    let first = sweep();
    let after_first = runs.each_ref().map(|run| mode_of(&run.work));
    for run in &mut runs {
        drop(run.lock.take());
    }
    let second = sweep();
    let after_second = runs
        .each_ref()
        .map(|run| (mode_of(&run.work), mode_of(&run.outside)));
    // Restored before any assertion, so a failed test leaves nothing its fixture cannot remove.
    for run in &runs {
        set_mode(&run.outside, 0o700);
        if run.work.exists() {
            set_mode(&run.work, 0o700);
        }
    }

    assert_eq!(code(&first), 0, "{}", common::stdout(&first));
    assert_eq!(code(&second), 0, "{}", common::stdout(&second));
    for (run, (first, (work, outside))) in
        runs.iter().zip(after_first.into_iter().zip(after_second))
    {
        let mode = run.mode;
        assert_eq!(
            first,
            (mode != 0o700).then_some(mode),
            "{mode:04o}: the first sweep clears the unlocked run and leaves a locked one"
        );
        assert_eq!(work, None, "{mode:04o}: the sweeps left raw evidence");
        assert!(run.group.is_file(), "{mode:04o}: the record was lost");
        assert!(
            run.outside.join("keep").is_file(),
            "{mode:04o}: outside data"
        );
        assert_eq!(outside, Some(0o555), "{mode:04o}: the link was followed");
    }
}

/// A container and an account that never logged in have no runtime folder. A runtime folder that is
/// open to others stands for it here, because a test build makes a missing one.
#[test]
fn an_account_without_a_runtime_folder_keeps_its_scratch_on_the_memory_disk() {
    use std::os::unix::fs::PermissionsExt;

    let sample = Sample::new();
    let folder = |mode| {
        let folder = tempfile::tempdir_in("/dev/shm").expect("a folder in RAM");
        std::fs::set_permissions(folder.path(), PermissionsExt::from_mode(mode)).expect("mode");
        folder
    };
    let (runtime, memory) = (folder(0o755), folder(0o700));
    crate::common::write_project(
        sample.dir.path().join("fastgate.toml"),
        r#"[target.t]
runner = "command"
junit = true
command = ["sh", "-c", """
echo "$FASTGATE_JUNIT" > junit-path
echo '<testsuite><testcase classname="c" name="n" time="0.01"/></testsuite>' > "$FASTGATE_JUNIT"
"""]
"#,
    )
    .expect("config");
    let out = sample.run_env(
        &["run", "--json"],
        &[
            ("FASTGATE_GUARD", "off"),
            ("FG_TEST_RUNTIME", runtime.path().to_str().expect("path")),
            ("FASTGATE_TMPFS_DIR", memory.path().to_str().expect("path")),
        ],
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("report");
    assert_eq!(code(&out), 0, "{doc}");
    let account = format!(".fastgate-{}", rustix::process::geteuid().as_raw());
    let scratch = memory.path().join(account).join("fastgate/scratch");
    let used = std::fs::read_to_string(sample.dir.path().join("junit-path")).expect("the path");
    assert!(
        Path::new(used.trim()).starts_with(&scratch),
        "{used} is outside {}",
        scratch.display()
    );
    let mode = scratch.metadata().expect("scratch").permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let left: Vec<_> = std::fs::read_dir(&scratch)
        .expect("scratch")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir())
        .collect();
    assert!(left.is_empty(), "the run left {left:?}");
    assert!(!runtime.path().join("fastgate").exists());
}

#[test]
fn a_disk_backed_private_runtime_refuses_the_run_before_producers() {
    let sample = Sample::new();
    use std::os::unix::fs::PermissionsExt;

    let unavailable = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/var/tmp")
        .expect("private runtime on disk");
    assert_ne!(
        rustix::fs::statfs(unavailable.path())
            .expect("fixture filesystem")
            .f_type,
        0x0102_1994,
        "the fixture needs a non-tmpfs filesystem"
    );
    let expected = sample.dir.path().join("producer-was-started");
    crate::common::write_project(
        sample.dir.path().join("fastgate.toml"),
        r#"[target.t]
runner = "command"
command = ["touch", "producer-was-started"]
"#,
    )
    .expect("config");
    let out = sample.run_env(
        &["run", "--json"],
        &[
            ("FASTGATE_GUARD", "off"),
            (
                "FG_TEST_RUNTIME",
                unavailable.path().to_str().expect("path"),
            ),
        ],
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("report");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("is not RAM-backed tmpfs"), "{doc}");
    assert!(!unavailable.path().join("fastgate").exists());
    assert!(!expected.exists());
    assert!(!sample.home.path().join("fastgate/scratch").exists());
}

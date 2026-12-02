use super::{fixture_queue, fixture_request, full_width};
use crate::jobs::{invocation::Close, lifecycle::Verdict};
use crate::machine::procs;
use crate::store::{JobLedger, Liveness, Store};
use crate::{Ended, Launch, RunId};
use std::ffi::OsString;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const HELPER: &[&str] = &[
    "--exact",
    "launch::tests::blocked_checkout::subprocess",
    "--quiet",
    "--test-threads=1",
];
const LAUNCH: &str = "checkout-stat-launch";
const CLEANUP: &str = "FG_TEST_BLOCKED_CHECKOUT_CLEANUP";

#[test]
fn subprocess() {
    if let Some(root) = std::env::var_os(CLEANUP) {
        Store::for_launcher(Path::new(&root))
            .expect("v2 store")
            .cleanup();
        return;
    }
    let args: Vec<OsString> = std::env::args_os().collect();
    let Some(index) = args.iter().position(|arg| arg == LAUNCH) else {
        return;
    };
    let root = std::env::current_dir().expect("fixture root");
    let checkout = root.join("checkout");
    crate::store::checkout_test::set(move |path| {
        let stall = path == checkout && root.join("first-reply-sent").is_file();
        if stall {
            mark(&root, "stat-entered");
            wait_for(
                &root,
                "release-stat",
                Instant::now() + Duration::from_secs(20),
            );
        }
        let meta = path.symlink_metadata()?;
        if stall {
            mark(&root, "stat-returned");
        }
        Ok((meta.dev(), meta.ino()))
    });
    let status = crate::launch::launcher(&args[index + 1..]);
    // Keep the test process alive after the launcher has returned. This models a late kernel
    // completion and lets the parent verify that the returned stat cannot restart the probe.
    let root = std::env::current_dir().expect("fixture root");
    if root.join("stat-entered").is_file() {
        wait_for(
            &root,
            "stat-returned",
            Instant::now() + Duration::from_secs(20),
        );
    }
    std::process::exit(status);
}

struct Fixture {
    dir: tempfile::TempDir,
    ledger: JobLedger,
    job: RunId,
    real_path: OsString,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("private fixture");
        let root = dir.path();
        let ledger = Store::at(&root.join("queue"))
            .expect("queue")
            .activate_jobs()
            .expect("v2");
        std::fs::create_dir(root.join("checkout")).expect("separate checkout");
        std::fs::write(root.join("meminfo"), "MemAvailable: 33554432 kB\n").expect("memory");
        let systemctl = root.join("systemctl");
        std::fs::write(
            &systemctl,
            r#"#!/bin/sh
case " $* " in
  *' -p ControlGroup -p ControlGroupId -p InvocationID -- '*.scope' ')
    printf 'probe\n' >> scope-probes
    reply=$(PATH="$FG_TEST_REAL_PATH" systemctl "$@") || exit "$?"
    touch probe-ready
    while [ ! -e send-first-reply ]; do /bin/sleep 0.01; done
    touch first-reply-sent
    printf '%s\n' "$reply" | sed 's/^InvocationID=.*/InvocationID=/'
    exit $? ;;
esac
PATH="$FG_TEST_REAL_PATH" exec systemctl "$@"
"#,
        )
        .expect("manager fixture");
        let busctl = root.join("busctl");
        std::fs::write(
            &busctl,
            r#"#!/bin/sh
case " $* " in
  *' org.freedesktop.systemd1.Unit Stop '*)
    touch stop-refused
    echo 'Call failed: Operation refused, unit fixture.slice may be requested by dependency only (it is configured to refuse manual start/stop).' >&2
    exit 1 ;;
esac
PATH="$FG_TEST_REAL_PATH" exec busctl "$@"
"#,
        )
        .expect("retirement fixture");
        for shim in [systemctl, busctl] {
            std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700))
                .expect("fixture executable");
        }
        Self {
            dir,
            ledger,
            job: RunId::new("blocked-checkout").expect("run"),
            real_path: std::env::var_os("PATH").expect("PATH"),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn configure(&self, command: &mut Command) {
        let mut path = self.root().as_os_str().to_owned();
        path.push(":");
        path.push(&self.real_path);
        command
            .current_dir(self.root())
            .env("PATH", path)
            .env("FG_TEST_REAL_PATH", &self.real_path)
            .env(crate::store::PRIVATE_QUEUE_ENV, self.root());
    }

    fn receipt(&self, store: &Store) -> PathBuf {
        let record = store
            .launch_record(&self.job)
            .expect("lookup")
            .expect("launch");
        store
            .root()
            .join("launch")
            .join(record.ack.expect("receipt"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::write(self.root().join("send-first-reply"), "");
        let _ = std::fs::write(self.root().join("release-stat"), "");
        if let Ok(store) = self.ledger.store()
            && let Ok(Some(record)) = store.launch_record(&self.job)
        {
            record.stop_verified_slice();
        }
    }
}

#[test]
fn a_stalled_checkout_stat_stops_a_v2_scope_probe_at_the_original_deadline() {
    let fixture = Fixture::new();
    let root = fixture.root();
    let checkout = root.join("checkout");
    let store = fixture.ledger.store().expect("store");
    let mut queue = fixture_queue(&store);
    queue.scopes = true;
    queue.meminfo = root.join("meminfo");
    let exe = std::env::current_exe().expect("test executable");
    let mut launcher = vec![exe.clone().into_os_string()];
    launcher.extend(
        HELPER
            .iter()
            .copied()
            .chain(["--", LAUNCH])
            .map(OsString::from),
    );
    queue.launcher = Some(launcher);

    let invocation = fixture
        .ledger
        .register_invocation(RunId::new("invocation").expect("run"), &checkout)
        .expect("register invocation");
    let deadline = Instant::now() + Duration::from_secs(5);
    fixture
        .ledger
        .register_job(
            fixture.job.clone(),
            invocation.clone(),
            "view".into(),
            deadline,
        )
        .expect("register job");
    let ready = fixture
        .ledger
        .ready_job(&fixture.job, &invocation)
        .expect("ready job");
    let request = fixture_request(&checkout, fixture.job.clone(), 1);
    let mut job = queue
        .admit_job(request, &ready, &mut |_| {})
        .expect("admit job");
    let Launch::Started(started) = job
        .launch("view", &["touch".into(), "payload-ran".into()], |cmd| {
            fixture.configure(cmd)
        })
        .expect("launch job")
    else {
        panic!("cancelled before probing the scope");
    };
    let launcher = procs::pin(started.pid()).expect("pin the owned launcher");

    let give_reply = deadline - Duration::from_secs(1);
    wait_for(root, "probe-ready", give_reply);
    std::thread::sleep(give_reply.saturating_duration_since(Instant::now()));
    mark(root, "send-first-reply");
    let receipt = fixture.receipt(&store);
    let receipt_limit = deadline + Duration::from_millis(750);
    wait_for(root, "stat-entered", receipt_limit);
    until(
        receipt_limit,
        "the launcher did not stop at its inherited deadline",
        || {
            std::fs::read_to_string(&receipt)
                .is_ok_and(|text| text.lines().any(|line| line == "cancelled"))
        },
    );
    assert!(!root.join("stat-returned").exists());
    assert!(!root.join("payload-ran").exists());

    mark(root, "release-stat");
    wait_for(
        root,
        "stat-returned",
        Instant::now() + Duration::from_secs(5),
    );
    assert_eq!(
        procs::exited_within(&launcher, Duration::from_secs(3)),
        Ok(true)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("scope-probes")).unwrap(),
        "probe\n"
    );
    assert!(!root.join("payload-ran").exists());

    let retirement = job
        .retire(*started)
        .expect("the terminal receipt proves non-start");
    assert!(matches!(
        retirement.finished().ended,
        Ended::Cancelled(None)
    ));
    assert!(
        retirement.finish(Verdict::Pass).is_err(),
        "the receipt alone cannot release the charge"
    );

    fixture
        .ledger
        .close_invocation(&invocation, Close::Stop("fixture completed".into()))
        .unwrap();
    let lease = store.lease_path(&fixture.job);
    let mut refuse = Command::new(exe);
    refuse.args(HELPER).env(CLEANUP, store.root());
    fixture.configure(&mut refuse);
    assert!(refuse.status().expect("cleanup fixture").success());
    assert!(root.join("stop-refused").exists());
    assert_eq!(store.lease_liveness(&lease), Liveness::Retiring);
    assert!(
        fixture
            .ledger
            .job(&fixture.job, &invocation)
            .unwrap()
            .result()
            .is_none()
    );

    until(
        Instant::now() + Duration::from_secs(8),
        "verified retirement did not release the old lease",
        || {
            store.cleanup();
            matches!(
                store.lease_liveness(&lease),
                Liveness::Dead | Liveness::Gone
            )
        },
    );
    assert_eq!(
        full_width(&store, root)
            .expect("verified cleanup frees the grant")
            .threads(),
        2
    );
}

fn mark(root: &Path, name: &str) {
    std::fs::write(root.join(name), "").expect("write fixture marker");
}

fn wait_for(root: &Path, name: &str, deadline: Instant) {
    let marker = root.join(name);
    until(deadline, name, || marker.exists());
}

fn until(deadline: Instant, message: &str, mut ready: impl FnMut() -> bool) {
    while !ready() {
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

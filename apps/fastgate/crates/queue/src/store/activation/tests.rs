use super::*;
use crate::machine::Machine;
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, RunId, Wait};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

fn interrupted(store: &Store, stop: Cut) {
    let ended = store
        .activate_jobs_with(|cut| {
            if cut == stop {
                Err(uncertain("activation fixture interrupted at a durable cut"))
            } else {
                Ok(())
            }
        })
        .expect_err("an interrupted activation returns no ledger handle");
    assert!(ended.cause.contains("fixture interrupted"), "{ended}");
}

#[test]
fn activation_resumes_after_every_durable_cut() {
    for cut in [Cut::Prepared, Cut::Launch, Cut::Lease, Cut::Active] {
        let dir = tempfile::tempdir().expect("private queue");
        let v1 = Store::at(dir.path()).expect("legacy store");
        interrupted(&v1, cut);

        let paths = Paths::for_store(&v1);
        let state = paths.read().expect("read").expect("manifest");
        if cut == Cut::Active {
            assert!(matches!(state, Activation::Active(_)));
        } else {
            assert!(matches!(state, Activation::Installing(_)));
        }
        for name in LIVE {
            let path = paths.v2.join(name);
            assert!(
                fs::read_dir(path)
                    .expect("empty live folder")
                    .next()
                    .is_none()
            );
        }
        let job = v1.activate_jobs().expect("resume activation");
        job.admission()
            .expect("verify the completed fence")
            .release()
            .expect("unlock");
        assert_eq!(job.root(), paths.v2);
        let record = v1.launch_record(&fence::run()).unwrap().unwrap();
        assert!(record.boot_id.is_none());
        assert_eq!(record.stage, crate::store::Stage::Unknown);
        assert!(matches!(
            v1.lease_liveness(&v1.lease_path(&fence::run())),
            Liveness::Unknown(_)
        ));
    }
}

pub(super) fn request(id: RunId, root: &Path) -> crate::Request {
    crate::Request {
        run: id,
        project: "fixture".into(),
        worktree: root.to_path_buf(),
        target: "fixture".into(),
        class: Class::Edit,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 256 << 20,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        checkout_cap: Cap::default(),
    }
}

pub(super) fn legacy_queue(store: &Store) -> Queue {
    let mut queue = Queue::new(
        store.clone(),
        Limits::from_config(&Default::default()).expect("limits"),
    );
    queue.scopes = false;
    queue.limits.disk_floor = fastgate_config::amount::Amount::Count(0);
    queue.probe = Probe::Fixed(Machine::fixed(16, 32 << 30, 32 << 30));
    queue
}

#[test]
fn the_reserved_name_can_be_an_old_lease_before_the_fence_is_complete() {
    let dir = tempfile::tempdir().expect("private queue");
    let v1 = Store::at(dir.path()).expect("legacy store");
    interrupted(&v1, Cut::Launch);
    let queue = legacy_queue(&v1);
    let req = request(fence::run(), dir.path());
    let lease = queue
        .admit(req, Wait::No, &mut |_| {})
        .expect("a real lease won at the partial cut");
    let failure = v1
        .activate_jobs()
        .expect_err("the live v1 lease blocks activation");
    assert!(failure.cause.contains("still holds the lease"), "{failure}");
    let record = v1.launch_record(&fence::run()).unwrap().unwrap();
    assert_eq!(record.stage, crate::store::Stage::Admitted);
    lease.release().expect("release the real legacy grant");

    let ledger = v1
        .activate_jobs()
        .expect("resume after the old grant has drained");
    ledger
        .admission()
        .expect("verify the fence")
        .release()
        .expect("unlock");
    assert_eq!(
        v1.launch_record(&fence::run()).unwrap().unwrap().stage,
        crate::store::Stage::Unknown
    );
}

#[test]
fn a_missing_active_fence_cannot_be_recreated_implicitly() {
    let dir = tempfile::tempdir().expect("private queue");
    let v1 = Store::at(dir.path()).expect("legacy store");
    let ledger = v1.activate_jobs().expect("activate");
    let routed = ledger.store().expect("route to v2");
    assert_eq!(v1.clone().routed().unwrap().root(), ledger.root());
    fs::remove_file(v1.lease_path(&fence::run())).expect("remove fixture fence");
    assert!(
        routed.admission().is_err(),
        "routed grants also require the fence"
    );
    assert!(
        ledger.admission().is_err(),
        "no grant through an incomplete fence"
    );
    assert!(
        v1.activate_jobs().is_err(),
        "no automatic downgrade or repair"
    );
}

struct LegacyFixture {
    private: tempfile::TempDir,
    old: PathBuf,
    peer: PathBuf,
    v1: Store,
}

impl LegacyFixture {
    fn new() -> Self {
        const LEGACY_GLOBAL_FILE: &str = "config.toml";
        let old = std::env::var_os("FG_TEST_OLD_QUEUE_BIN").expect("pinned 0.1.13 executable");
        let peer = std::env::var_os("FG_TEST_OLD_QUEUE_PEER")
            .expect("fixture peer compiled with pinned queue");
        let old = fs::canonicalize(old).expect("absolute old planner");
        let peer = fs::canonicalize(peer).expect("absolute legacy fixture peer");
        let version = Command::new(&old)
            .arg("--version")
            .output()
            .expect("legacy version");
        assert!(version.status.success());
        assert_eq!(
            String::from_utf8_lossy(&version.stdout).trim(),
            "fast-gate 0.1.13"
        );

        let private = tempfile::tempdir().expect("private old and new runtime");
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .current_dir(private.path())
                .status()
                .expect("private git root")
                .success()
        );
        let folder = private.path().join("fastgate");
        make_dir(&folder).expect("private runtime");
        let home = private.path().join("home");
        make_dir(&home).expect("fixture home");
        fs::write(
            home.join(LEGACY_GLOBAL_FILE),
            "[reserve]\ndisk-floor = '0KiB'\n",
        )
        .expect("fixture disk reserve");
        let v1 = Store::at(&folder.join("queue")).expect("shared ledger");
        Self {
            private,
            old,
            peer,
            v1,
        }
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(&self.old);
        command
            .env("FASTGATE_PRIVATE_QUEUE", self.private.path())
            .env("FASTGATE_HOME", self.private.path().join("home"))
            .env_remove(crate::LEASE_ENV)
            .current_dir(self.private.path())
            .arg("queue");
        command
    }

    fn peer(&self, mode: &str) -> Command {
        let mut command = Command::new(&self.peer);
        command
            .arg(mode)
            .arg(self.v1.root().parent().expect("queue"));
        command
    }

    fn planner(&self, run: &str) -> Output {
        self.cli()
            .args([
                "exec",
                "--run",
                run,
                "--no-wait",
                "--edit",
                "--threads",
                "1",
                "--memory",
                "256MiB",
                "--",
                "true",
            ])
            .output()
            .expect("legacy planner")
    }

    fn assert_refused(&self) {
        let claim = self.planner("legacy-after-fence");
        assert_fence_refused(claim);
        let cancel = self
            .cli()
            .args(["cancel", fence::run().as_str()])
            .output()
            .expect("legacy cancel");
        assert_fence_refused(cancel);
        assert!(!self.v1.cancel_path(&fence::run()).exists());
    }

    fn assert_real_prune_preserves_fence(&self) {
        let old = self.v1.dir("retired").join("stale.json");
        let stale = File::create(&old).expect("expired retired entry");
        stale
            .set_modified(SystemTime::UNIX_EPOCH)
            .expect("mark old");
        drop(stale);
        let output = self.peer("prune").output().expect("pinned legacy cleaner");
        assert!(output.status.success(), "{output:?}");
        assert!(!old.exists(), "the pinned binary's prune actually ran");
        assert!(self.v1.lease_path(&fence::run()).exists());
        assert!(self.v1.launch_path(&fence::run()).exists());
    }

    fn old_holder(&self, id: &str) -> (HeldPeer, PathBuf) {
        let ready = self.private.path().join(format!("{id}.ready"));
        let child = self
            .peer("hold")
            .arg(id)
            .arg(&ready)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("legacy admission holder");
        (HeldPeer(child), ready)
    }
}

struct HeldPeer(Child);

impl Drop for HeldPeer {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn ready(path: &Path) {
    let end = Instant::now() + Duration::from_secs(20);
    while !path.is_file() {
        assert!(
            Instant::now() < end,
            "legacy admission did not reach {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_fence_refused(output: Output) {
    let err = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(err.contains(fence::run().as_str()), "{err}");
}

#[test]
#[ignore = "requires the pinned 0.1.13 planner and fixture peer"]
fn the_actual_old_planner_cannot_cross_the_job_activation_fence() {
    let fixture = LegacyFixture::new();
    let (live, held) = fixture.old_holder("legacy-live");
    ready(&held);
    let failure = fixture
        .v1
        .activate_jobs()
        .expect_err("the existing legacy grant wins");
    assert!(failure.cause.contains("still holds the lease"), "{failure}");
    drop(live);

    interrupted(&fixture.v1, Cut::Prepared);
    let before = fixture.planner("legacy-before-fence");
    assert!(before.status.success(), "{before:?}");
    interrupted(&fixture.v1, Cut::Launch);
    let (collision, held) = fixture.old_holder(fence::run().as_str());
    ready(&held);
    assert!(
        fixture.v1.activate_jobs().is_err(),
        "the reserved name was a real v1 grant"
    );
    drop(collision);

    interrupted(&fixture.v1, Cut::Lease);
    fixture.assert_refused();
    let job = fixture.v1.activate_jobs().expect("finish activation");
    let out = job.root().join("retained-fixture");
    fs::write(&out, b"bytes left after the owners retired").expect("fixture data");
    drop(job);
    fixture.assert_real_prune_preserves_fence();
    fixture.assert_refused();

    let retired = fixture
        .v1
        .activate_jobs()
        .expect("reattach without older owners");
    let admission = retired.admission().expect("fence is still intact");
    assert!(
        out.exists(),
        "legacy actions cannot expose or erase retained output"
    );
    admission.release().expect("release admission");
    let launch = fixture.v1.launch_record(&fence::run()).unwrap().unwrap();
    assert!(
        launch.boot_id.is_none(),
        "the fence is independent of the current boot ID"
    );
}

#[test]
#[ignore = "requires the pinned 0.1.13 planner and fixture peer"]
fn a_reboot_can_renumber_the_device_but_cannot_replace_the_job_directories() {
    let fixture = LegacyFixture::new();
    let ledger = fixture.v1.activate_jobs().expect("activate");
    let paths = Paths::for_store(&fixture.v1);
    let Activation::Active(binding) = paths.read().unwrap().unwrap() else {
        panic!("missing active binding");
    };
    let reopened = Live::read(&fixture.v1, ledger.root()).expect("sample current directories");
    let renumbered = reopened.renumbered_sample(&binding.identity);
    binding
        .bind(&renumbered)
        .expect("the persisted identity survives a changed device number");
    fixture.assert_refused();
    drop(ledger);

    fs::rename(&paths.v2, paths.v2.with_extension("original")).unwrap();
    make_dir(&paths.v2).unwrap();
    for name in LIVE {
        make_dir(&paths.v2.join(name)).unwrap();
    }
    let refused = fixture
        .v1
        .activate_jobs()
        .expect_err("the new directories are unrelated");
    assert!(refused.cause.contains("was replaced"), "{refused}");
    fixture.assert_refused();
}

#[test]
#[ignore = "requires the pinned 0.1.13 planner and fixture peer"]
fn activation_and_the_actual_old_planner_contend_on_one_admission_lock() {
    let fixture = LegacyFixture::new();
    let marker = fixture.private.path().join("legacy-contender");
    let mut contender = None;
    let job = fixture
        .v1
        .activate_jobs_with(|cut| {
            if cut == Cut::Prepared {
                let child = fixture
                    .peer("contest")
                    .arg("legacy-contender")
                    .arg(&marker)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("old contender");
                contender = Some(child);
                ready(&marker);
            }
            Ok(())
        })
        .expect("the activator won admission");
    let output = contender
        .expect("old contender started")
        .wait_with_output()
        .expect("contender ends");
    assert!(output.status.success(), "{output:?}");
    job.admission()
        .expect("verify the fence")
        .release()
        .expect("unlock");
}

#[test]
fn activation_keeps_project_holds_and_the_boots_required_pressure_reading() {
    for cut in [Cut::Prepared, Cut::Launch, Cut::Lease, Cut::Active] {
        let dir = tempfile::tempdir().unwrap();
        let v1 = Store::at(dir.path()).unwrap();
        let hold = crate::store::Mark::Project("fixture".into());
        let legacy = legacy_queue(&v1);
        legacy.hold(&hold).unwrap();
        v1.observe_pressure(Some(0.0)).unwrap();
        interrupted(&v1, cut);

        let store = v1.activate_jobs().unwrap().store().unwrap();
        let current = legacy_queue(&store);
        let req = request(RunId::new("held").unwrap(), dir.path());
        let refused = current
            .admit(req.clone(), Wait::No, &mut |_| {})
            .unwrap_err();
        assert_eq!(refused.code.id, code::WOULD_WAIT.id, "{refused}");
        assert!(store.holds().unwrap().projects.contains("fixture"));
        assert!(current.release(&hold).unwrap());
        assert!(!v1.holds().unwrap().projects.contains("fixture"));
        let lease = current.admit(req, Wait::No, &mut |_| {}).unwrap();
        lease.release().unwrap();

        let missing = store.observe_pressure(None).unwrap_err();
        assert!(missing.cause.contains("disappeared"), "{missing}");
        store.observe_pressure(Some(0.0)).unwrap();
    }
}

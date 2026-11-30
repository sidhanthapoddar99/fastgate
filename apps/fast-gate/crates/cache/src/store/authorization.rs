use super::*;
use fast_gate_home::{Located, Source};
use std::sync::mpsc;

struct Probe {
    _folder: tempfile::TempDir,
    cache: Cache,
    key: Key,
    policy: NativePolicy,
    recorded: SystemTime,
}

impl Probe {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::open(&Located {
            path: folder.path().join("home"),
            source: Source::Variable,
        })
        .unwrap();
        let id = ProjectId::explicit("test-project").unwrap();
        let cache = Cache::open(&home, &id).unwrap();
        let key = serde_json::from_value(serde_json::to_value([7u8; 32]).unwrap()).unwrap();
        let policy =
            NativePolicy::deterministic_apart_from_traced_inputs(Duration::from_secs(60)).unwrap();
        let recorded = SystemTime::now();
        let candidate = Candidate {
            key,
            run_id: "recorded".into(),
            wall_ms: 12,
            domain: Some(cache.domain),
            inputs: None,
            clock: Some(policy.read_at_launch().unwrap()),
        };
        let key = candidate.key.clone();
        cache.publish(candidate, SystemTime::now()).unwrap();
        Self {
            _folder: folder,
            cache,
            key,
            policy,
            recorded,
        }
    }

    fn candidate(&self) -> Pass {
        match self.cache.find(&self.key, SystemTime::now()) {
            Lookup::Hit(pass) => pass,
            other => panic!("expected a candidate pass: {other:?}"),
        }
    }
}

#[test]
fn a_hit_check_held_past_the_clock_allowance_cannot_credit_the_pass() {
    let f = Probe::new();
    let pass = f.candidate();
    let (advanced, clock) = mpsc::sync_channel(1);
    let expired = f.recorded + Duration::from_secs(61);
    let result = f
        .cache
        .authorize_at(
            (&f.key, None),
            pass,
            f.policy,
            probe::deadline(None),
            move || {
                advanced.send(expired).unwrap();
                Ok(())
            },
            move || {
                clock
                    .try_recv()
                    .expect("the live check precedes the final clock")
            },
        )
        .unwrap();
    assert!(matches!(result, Lookup::Miss(_)));
}

#[test]
fn final_credit_cannot_hide_a_wall_clock_rollback() {
    let f = Probe::new();
    let pass = f.candidate();
    let earlier = f.recorded - Duration::from_secs(1);
    assert!(matches!(
        f.cache
            .authorize_at(
                (&f.key, None),
                pass,
                f.policy,
                probe::deadline(None),
                || Ok(()),
                move || earlier,
            )
            .unwrap(),
        Lookup::Miss(_)
    ));
}

#[test]
fn a_quarantine_between_candidate_lookup_and_credit_blocks_the_hit() {
    let f = Probe::new();
    let pass = f.candidate();
    let peer = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store::authorization::quarantine_fixture",
            "--ignored",
        ])
        .env("FG_TEST_QUARANTINE_HOME", f.cache.home.root())
        .output()
        .unwrap();
    assert!(
        peer.status.success(),
        "{}",
        String::from_utf8_lossy(&peer.stdout)
    );
    assert!(matches!(
        f.cache
            .authorize_before(
                (&f.key, None),
                pass,
                f.policy,
                probe::deadline(None),
                || Ok(())
            )
            .unwrap(),
        Lookup::Miss("this result key recorded a failure")
    ));
}

#[test]
#[ignore = "starts only as the explicitly supplied peer in an isolated cache home"]
fn quarantine_fixture() {
    let Some(path) = std::env::var_os("FG_TEST_QUARANTINE_HOME") else {
        return;
    };
    let home = Home::open(&Located {
        path: path.into(),
        source: Source::Variable,
    })
    .unwrap();
    let id = ProjectId::explicit("test-project").unwrap();
    let cache = Cache::open(&home, &id).unwrap();
    cache
        .record_failure(VerifiedFailure {
            key: Key([7; 32]),
            domain: Some(cache.domain),
        })
        .unwrap();
}

#[test]
fn a_failed_marker_write_leaves_a_durable_refusal_after_reopening_the_cache() {
    let f = Probe::new();
    let deadline = probe::deadline(None);
    let family = "attempt-fixture";
    let pending = f.cache.reserve_attempt(family.into(), deadline).unwrap();
    let lock = f.cache.directory.lock_key(family).unwrap();
    let failure = VerifiedFailure {
        key: f.key.clone(),
        domain: Some(f.cache.domain),
    };
    assert!(pending.refuse(failure, deadline).is_err());
    drop(lock);
    let store = Cache::open(&f.cache.home, &f.cache.project).unwrap();
    assert!(store.reserve_attempt(family.into(), deadline).is_err());
    assert_eq!(
        store
            .authorize_before(
                (&f.key, Some(family.into())),
                f.candidate(),
                f.policy,
                deadline,
                || Ok(()),
            )
            .unwrap(),
        Lookup::Miss("this execution family is in refusal")
    );
}

#[test]
fn an_affinity_change_during_the_live_check_refuses_final_credit() {
    use rustix::thread::{CpuSet, gettid, sched_getaffinity, sched_setaffinity};
    let f = Probe::new();
    let owner = gettid();
    let original = sched_getaffinity(Some(owner)).unwrap();
    if original.count() < 2 {
        // This fixture needs a mask it can narrow.
        return;
    }
    let expected = crate::Snapshot::read_affinity(owner).unwrap();
    let mut narrower = original;
    let first = (0..CpuSet::MAX_CPU)
        .find(|&cpu| narrower.is_set(cpu))
        .unwrap();
    narrower.unset(first);
    let result = f.cache.authorize_before(
        (&f.key, None),
        f.candidate(),
        f.policy,
        probe::deadline(None),
        move || {
            sched_setaffinity(Some(owner), &narrower).unwrap();
            crate::Snapshot::recheck_affinity(Some(expected), owner)
        },
    );
    sched_setaffinity(Some(owner), &original).unwrap();
    assert!(
        result
            .unwrap_err()
            .0
            .contains("observed CPU affinity changed")
    );
}

#[test]
fn both_live_samples_must_match_across_the_cache_decision() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU8, Ordering};

    let f = Probe::new();
    let initial = Arc::new(AtomicU8::new(0));
    let sample = Arc::clone(&initial);
    let result = f.cache.authorize_at(
        (&f.key, None),
        f.candidate(),
        f.policy,
        probe::deadline(None),
        move || Ok(sample.load(Ordering::Acquire)),
        move || {
            initial.store(1, Ordering::Release);
            SystemTime::now()
        },
    );
    assert!(
        result
            .unwrap_err()
            .0
            .contains("changed during hit authorization")
    );
}

#[test]
fn a_real_limit_change_between_samples_refuses_credit() {
    use rustix::process::{Resource, getrlimit, setrlimit};

    const CHILD: &str = "FG_TEST_CACHE_CREDIT_LIMIT";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store::authorization::a_real_limit_change_between_samples_refuses_credit",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let f = Probe::new();
    let original = getrlimit(Resource::Nofile);
    let mut changed = original;
    changed.current = Some(original.current.unwrap_or(2048).saturating_sub(1));
    let result = f.cache.authorize_at(
        (&f.key, None),
        f.candidate(),
        f.policy,
        probe::deadline(None),
        || Ok(getrlimit(Resource::Nofile).current),
        move || {
            setrlimit(Resource::Nofile, changed).unwrap();
            SystemTime::now()
        },
    );
    setrlimit(Resource::Nofile, original).unwrap();
    assert!(
        result
            .unwrap_err()
            .0
            .contains("changed during hit authorization")
    );
}

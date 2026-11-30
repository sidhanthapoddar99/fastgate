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
            &f.key,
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
                &f.key,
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
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                f.cache
                    .record_failure(VerifiedFailure {
                        key: f.key.clone(),
                        domain: Some(f.cache.domain),
                    })
                    .unwrap();
            })
            .join()
            .unwrap();
    });
    assert!(matches!(
        f.cache
            .authorize_before(&f.key, pass, f.policy, probe::deadline(None), || Ok(()))
            .unwrap(),
        Lookup::Miss("this result key recorded a failure")
    ));
}

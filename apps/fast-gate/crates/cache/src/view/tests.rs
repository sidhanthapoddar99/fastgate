use super::*;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

struct Held {
    view: ProtectedView,
    visits: AtomicUsize,
    block: Mutex<Option<mpsc::Receiver<()>>>,
}

struct Pin<'a>(&'a Held);

impl Provider for Held {
    fn pin(&self, _: &RunIdentity) -> Result<Box<dyn ViewPin + '_>, Unkeyable> {
        Ok(Box::new(Pin(self)))
    }
}

impl ViewPin for Pin<'_> {
    fn entered(&self) -> &ProtectedView {
        &self.0.view
    }

    fn recheck_grant(&self, deadline: Instant) -> Result<(), Unkeyable> {
        // Preparation and the first hit check succeed. Hold the recheck after reading the pass.
        if self.0.visits.fetch_add(1, Ordering::Relaxed) == 2 {
            let block = self.0.block.lock().unwrap().take().unwrap();
            let view = self.0.view.clone();
            return probe::within(deadline, move || {
                let _held_root = view;
                let _ = block.recv();
            })
            .map_err(|_| Unkeyable("held provider reached its deadline".into()));
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires a real read-only fixture mount"]
fn a_stalled_recheck_cannot_credit_an_existing_pass() {
    let root =
        PathBuf::from(std::env::var_os("FAST_GATE_TEST_CACHE_VIEWS").unwrap()).join("stable");
    let dir = tempfile::tempdir().unwrap();
    let home = fast_gate_home::Home::open(&fast_gate_home::Located {
        source: fast_gate_home::Source::Variable,
        path: dir.path().join("home"),
    })
    .unwrap();
    let project = fast_gate_home::ProjectId::explicit("held-provider").unwrap();
    let cache = Cache::open(&home, &project).unwrap();
    let view = ProtectedView::entered(
        &root,
        ViewStamp {
            manifest: [1; 32],
            policy: [2; 32],
            logical_root: "/source".into(),
        },
        [3; 32],
        "lane".into(),
        1,
    )
    .unwrap();
    let (release, blocked) = mpsc::sync_channel(0);
    let provider = Held {
        view,
        visits: AtomicUsize::new(0),
        block: Mutex::new(Some(blocked)),
    };
    let run = RunIdentity {
        run_id: "same-input".into(),
        target: "target".into(),
        lane: "whole".into(),
    };
    let context = Context {
        unit: &run.target,
        lane: &run.lane,
        config: b"test",
        fast_gate_binary: [4; 32],
        toolchain: &BTreeMap::new(),
        derived: &BTreeMap::new(),
        environment: &BTreeMap::new(),
    };
    let paths = BTreeSet::new();
    let now = SystemTime::now();
    let deadline = Instant::now() + Duration::from_secs(2);
    let snapshot = || {
        Snapshot::take_in(
            &provider.view,
            &context,
            &paths,
            cache.keys(),
            (now, deadline),
            None,
        )
        .unwrap()
    };
    let receipt = Candidate::stage_checked(snapshot(), snapshot(), &run, &[])
        .unwrap()
        .bind(&cache);
    let measured = receipt.wall_ms();
    cache.publish(receipt, now).unwrap();
    let ready = Prepared::prepare(
        &provider,
        &run,
        RecipeKey::unchanged(&context),
        Reads::Explicit(&paths),
        cache.keys(),
        (now, deadline),
    )
    .unwrap();
    let refusal = ready.credit_hit(&cache, now, true).unwrap_err();
    assert!(refusal.0.contains("held provider"), "{refusal:?}");
    assert!(!home.path(fast_gate_home::Area::Store).exists());
    let healthy = Prepared::start(&provider, &run, &context, &paths, cache.keys(), now).unwrap();
    assert!(matches!(
        healthy.lookup(&cache, now, true).unwrap(),
        Lookup::Hit(_)
    ));
    release.send(()).unwrap();
    for _ in 0..2 {
        assert!(matches!(
            healthy.credit_hit(&cache, now, true).unwrap(),
            Lookup::Hit(_)
        ));
    }
    let store = fast_gate_home::Reader::open(
        &home.path(fast_gate_home::Area::Store),
        fast_gate_home::store::MIGRATIONS,
    )
    .unwrap();
    let (count, milliseconds): (i64, i64) = store
        .connection()
        .query_row("SELECT count(*), sum(wall_ms) FROM cache_hit", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!((count, milliseconds), (1, i64::try_from(measured).unwrap()));
}

use crate::{Cache, Candidate, Context, Input, InputKind, Lookup, Observation, Presence, Snapshot};
use fast_gate_home::{Home, Located, ProjectId, Source};
use fast_gate_observe::{Policy, Recorder, RunIdentity};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

struct Fixture {
    folder: TempDir,
    home: Home,
    project: ProjectId,
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("fixture");
        let home = Home::open(&Located {
            path: folder.path().join("home"),
            source: Source::Variable,
        })
        .expect("home");
        let project = ProjectId::explicit("project").expect("project");
        Self {
            folder,
            home,
            project,
        }
    }

    fn slot(&self, name: &str, content: &str) -> std::path::PathBuf {
        let path = self.folder.path().join(name);
        fs::create_dir(&path).expect("create slot");
        fs::write(path.join("suite"), content).expect("create input");
        path
    }

    fn cache(&self) -> Cache {
        Cache::open(&self.home, &self.project).expect("cache")
    }

    fn snap(&self, slot: &Path, context: &Context<'_>) -> Snapshot {
        self.snapshot(slot, context, later()).expect("snapshot")
    }

    fn snapshot(
        &self,
        slot: &Path,
        context: &Context<'_>,
        now: SystemTime,
    ) -> Result<Snapshot, crate::Unkeyable> {
        Snapshot::take(
            slot,
            context,
            &BTreeSet::from([suite()]),
            &self.home.case_keys().expect("key"),
            now,
        )
    }
}

fn later() -> SystemTime {
    SystemTime::now() + Duration::from_secs(10)
}

fn context() -> Context<'static> {
    static TOOLS: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    static ENV: BTreeMap<OsString, OsString> = BTreeMap::new();
    Context {
        unit: "suite",
        lane: "normal",
        config: b"config",
        fast_gate_binary: [1; 32],
        toolchain: &TOOLS,
        derived: &TOOLS,
        environment: &ENV,
    }
}

fn suite() -> Input {
    Input {
        path: "suite".into(),
        kind: InputKind::Content,
    }
}

fn identity() -> RunIdentity {
    RunIdentity {
        run_id: "previous-run".into(),
        target: "suite".into(),
        lane: "normal".into(),
    }
}

fn seen_suite() -> Observation {
    Observation {
        input: suite(),
        presence: Presence::Present,
    }
}

fn stage(before: Snapshot, after: Snapshot) -> Result<Candidate, crate::Unkeyable> {
    Candidate::stage_checked(before, after, &identity(), &[seen_suite()])
}

#[test]
fn a_pass_is_shared_by_worktrees_and_its_key_can_be_reused_after_a_revert() {
    let f = Fixture::new();
    let a = f.slot("slot-a", "A");
    let b = f.slot("slot-b", "A");
    let ctx = context();
    let candidate = stage(f.snap(&a, &ctx), f.snap(&a, &ctx)).expect("stage");
    let pass = f.cache().publish(candidate, later()).expect("publish");
    let find = |slot: &Path| f.cache().find(f.snap(slot, &ctx).key(), later());
    assert_eq!(find(&b), Lookup::Hit(pass));
    fs::write(b.join("suite"), "B").expect("edit");
    assert!(matches!(find(&b), Lookup::Miss(_)));
    fs::write(b.join("suite"), "A").expect("revert");
    assert!(matches!(find(&b), Lookup::Hit(_)));
}

#[test]
fn a_verified_failure_permanently_blocks_the_same_key() {
    let f = Fixture::new();
    let root = f.slot("slot", "A");
    let context = context();
    let snapshot = || f.snap(&root, &context);
    let stage = || stage(snapshot(), snapshot()).unwrap();
    let cache = f.cache();
    cache.publish(stage(), later()).unwrap();
    let lookup = || f.cache().find(snapshot().key(), later());
    assert!(matches!(lookup(), Lookup::Hit(_)));

    let failed = stage().bind(&cache).into_failure();
    cache.record_failure(failed).unwrap();
    assert_eq!(lookup(), Lookup::Miss("this result key recorded a failure"));
    assert!(cache.publish(stage(), later()).is_err());
    fs::write(root.join("suite"), "B").unwrap();
    cache.publish(stage(), later()).unwrap();
    assert!(matches!(lookup(), Lookup::Hit(_)));
    fs::write(root.join("suite"), "A").unwrap();
    assert_eq!(lookup(), Lookup::Miss("this result key recorded a failure"));

    fs::write(root.join("suite"), "C").unwrap();
    cache
        .record_failure(stage().bind(&cache).into_failure())
        .unwrap();
    assert!(cache.publish(stage(), later()).is_err());
    assert_eq!(lookup(), Lookup::Miss("this result key recorded a failure"));
}

#[test]
fn an_absent_lookup_and_a_listing_each_invalidate_a_pass() {
    let f = Fixture::new();
    let root = f.slot("slot", "A");
    fs::create_dir(root.join("assets")).unwrap();
    let absent = Input {
        path: "optional".into(),
        kind: InputKind::Metadata,
    };
    let listing = Input {
        path: "assets".into(),
        kind: InputKind::Directory,
    };
    let paths = BTreeSet::from([absent.clone(), listing.clone()]);
    let keys = f.home.case_keys().unwrap();
    let snapshot = || Snapshot::take(&root, &context(), &paths, &keys, later()).unwrap();
    let observed = [
        Observation {
            input: absent,
            presence: Presence::Missing,
        },
        Observation {
            input: listing,
            presence: Presence::Present,
        },
    ];
    let run = identity();
    let candidate = Candidate::stage_checked(snapshot(), snapshot(), &run, &observed).unwrap();
    let cache = f.cache();
    cache.publish(candidate, later()).unwrap();
    let lookup = || cache.find(snapshot().key(), later());
    assert!(matches!(lookup(), Lookup::Hit(_)));

    fs::write(root.join("optional"), b"").unwrap();
    assert!(matches!(lookup(), Lookup::Miss(_)));
    fs::remove_file(root.join("optional")).unwrap();
    assert!(matches!(lookup(), Lookup::Hit(_)));

    fs::write(root.join("assets/added"), b"").unwrap();
    assert!(matches!(lookup(), Lookup::Miss(_)));
}

#[test]
fn equal_inputs_cannot_cross_a_project_or_home_boundary() {
    let f = Fixture::new();
    let root = f.slot("slot", "A");
    let ctx = context();
    let candidate = || stage(f.snap(&root, &ctx), f.snap(&root, &ctx)).unwrap();
    let correct = f.cache();
    let other_project = ProjectId::explicit("another-project").unwrap();
    let other_cache = Cache::open(&f.home, &other_project).unwrap();
    let another_home = Home::open(&Located {
        path: f.folder.path().join("another-home"),
        source: Source::Variable,
    })
    .unwrap();
    let other_home_cache = Cache::open(&another_home, &f.project).unwrap();
    for wrong in [&other_cache, &other_home_cache] {
        assert!(wrong.publish(candidate().bind(&correct), later()).is_err());
    }
    correct
        .publish(candidate().bind(&correct), later())
        .unwrap();
    let key = f.snap(&root, &ctx).key().clone();
    let entry = |home: &Home, project: &ProjectId| {
        let (dir, _) = home
            .cache_dir(fast_gate_home::CacheShare::Results, project)
            .unwrap();
        dir.join(key.hex())
    };
    let original = fs::read_dir(entry(&f.home, &f.project))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    for folder in [
        entry(&f.home, &other_project),
        entry(&another_home, &f.project),
    ] {
        fs::create_dir(&folder).unwrap();
        fs::copy(original.path(), folder.join(original.file_name())).unwrap();
    }
    assert!(matches!(correct.find(&key, later()), Lookup::Hit(_)));
    for wrong in [&other_cache, &other_home_cache] {
        assert_eq!(
            wrong.find(&key, later()),
            Lookup::Miss("the passing result has the wrong identity")
        );
    }
}

#[test]
fn publication_preserves_a_foreign_entry_and_refreshes_atomically() {
    let f = Fixture::new();
    let slot = f.slot("slot", "A");
    let ctx = context();
    let snapshot = || f.snap(&slot, &ctx);
    let cache = f.cache();
    let (dir, _) = f
        .home
        .cache_dir(fast_gate_home::CacheShare::Results, &f.project)
        .unwrap();
    let foreign = dir.join(snapshot().key().hex());
    fs::write(&foreign, b"foreign data").unwrap();
    assert!(
        cache
            .publish(stage(snapshot(), snapshot()).unwrap(), later())
            .is_err()
    );
    assert_eq!(fs::read(foreign).unwrap(), b"foreign data");

    fs::write(slot.join("suite"), "B").unwrap();
    let key = snapshot().key().clone();
    let now = later();
    cache
        .publish(stage(snapshot(), snapshot()).unwrap(), now)
        .unwrap();
    let start = std::sync::Barrier::new(3);
    let first = now + Duration::from_secs(1);
    let last = now + Duration::from_secs(2);
    std::thread::scope(|scope| {
        for (index, at) in [first, last].into_iter().enumerate() {
            let run = RunIdentity {
                run_id: format!("refresh-{index}"),
                ..identity()
            };
            let candidate =
                Candidate::stage_checked(snapshot(), snapshot(), &run, &[seen_suite()]).unwrap();
            let start = &start;
            let cache = &cache;
            scope.spawn(move || {
                start.wait();
                cache.publish(candidate, at).unwrap();
            });
        }
        start.wait();
        for _ in 0..16 {
            assert!(matches!(cache.find(&key, last), Lookup::Hit(_)));
        }
    });
    assert!(matches!(cache.find(&key, last), Lookup::Hit(pass) if pass.run_id == "refresh-1"));
}

#[test]
fn tool_environment_effective_config_lane_binary_and_mode_are_inputs() {
    let f = Fixture::new();
    let slot = f.slot("slot-a", "A");
    let ctx = context();
    let old = f.snap(&slot, &ctx);
    let tools = BTreeMap::from([("tool".into(), [2; 32])]);
    let env = BTreeMap::from([("FOO".into(), "other".into())]);
    let contexts = [
        Context {
            toolchain: &tools,
            ..context()
        },
        Context {
            environment: &env,
            ..context()
        },
        Context {
            config: b"different",
            ..context()
        },
        Context {
            lane: "landing",
            ..context()
        },
        Context {
            fast_gate_binary: [2; 32],
            ..context()
        },
    ];
    for changed in contexts {
        assert_ne!(old.key(), f.snap(&slot, &changed).key());
    }
    fs::set_permissions(slot.join("suite"), fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_ne!(old.key(), f.snap(&slot, &ctx).key());
}

#[test]
fn a_pass_with_a_changed_inode_or_recent_input_is_never_published() {
    let f = Fixture::new();
    let slot = f.slot("slot", "A");
    let ctx = context();
    let before = f.snap(&slot, &ctx);
    fs::write(slot.join("new"), "A").expect("replacement");
    fs::rename(slot.join("new"), slot.join("suite")).expect("swap same bytes");
    let after = f.snap(&slot, &ctx);
    assert_eq!(before.key(), after.key());
    let why = stage(before, after).unwrap_err();
    assert!(why.0.contains("changed while"));
    let recent = f.snapshot(&slot, &ctx, SystemTime::now()).expect("recent");
    let why = stage(recent, f.snap(&slot, &ctx)).unwrap_err();
    assert!(why.0.contains("two seconds"));
}

#[test]
fn a_mismatched_or_unkeyed_recording_leaves_no_pass() {
    let f = Fixture::new();
    let slot = f.slot("slot-a", "A");
    let ctx = context();
    let run = identity();
    let live = Recorder::new(Policy::project(slot.clone()), run.clone()).finish();
    let mut wrong = run.clone();
    wrong.run_id = "wrong-run".into();
    let check =
        |expected| Candidate::stage(f.snap(&slot, &ctx), f.snap(&slot, &ctx), expected, &live, 0);
    assert!(check(&wrong).unwrap_err().0.contains("another run"));
    assert!(check(&run).unwrap_err().0.contains("incomplete"));

    let seen = [
        seen_suite(),
        Observation {
            input: Input {
                path: "undeclared".into(),
                kind: InputKind::Content,
            },
            presence: Presence::Present,
        },
    ];
    assert!(
        Candidate::stage_checked(f.snap(&slot, &ctx), f.snap(&slot, &ctx), &run, &seen)
            .unwrap_err()
            .0
            .contains("absent from its key")
    );
    assert!(matches!(
        f.cache().find(f.snap(&slot, &ctx).key(), later()),
        Lookup::Miss(_)
    ));
}

#[test]
fn a_pass_requires_each_observed_lookup_to_match_the_snapshots() {
    let f = Fixture::new();
    let slot = f.slot("slot", "A");
    let keys = f.home.case_keys().expect("key");
    let present = Input {
        path: "suite".into(),
        kind: InputKind::Metadata,
    };
    let missing = Input {
        path: "optional".into(),
        kind: InputKind::Metadata,
    };
    let paths = BTreeSet::from([present.clone(), missing.clone()]);
    let snapshot = || Snapshot::take(&slot, &context(), &paths, &keys, later()).expect("snapshot");
    let stage =
        |inputs: Vec<_>| Candidate::stage_checked(snapshot(), snapshot(), &identity(), &inputs);
    let found = Observation {
        input: present.clone(),
        presence: Presence::Present,
    };
    let not_found = Observation {
        input: missing.clone(),
        presence: Presence::Missing,
    };
    assert!(stage(vec![found.clone(), not_found.clone()]).is_ok());
    for conflict in [
        Observation {
            input: present,
            presence: Presence::Missing,
        },
        Observation {
            input: missing,
            presence: Presence::Present,
        },
    ] {
        let why = stage(vec![conflict.clone()]).unwrap_err();
        assert!(why.0.contains("presence differs"), "{why:?}");
        let why = stage(vec![found.clone(), not_found.clone(), conflict]).unwrap_err();
        assert!(why.0.contains("presence differs"), "{why:?}");
    }
}

#[test]
fn an_expired_or_future_receipt_is_a_miss() {
    let f = Fixture::new();
    let slot = f.slot("slot-a", "A");
    let ctx = context();
    let cache = f.cache();
    let now = later();
    let candidate = stage(f.snap(&slot, &ctx), f.snap(&slot, &ctx)).expect("stage");
    cache.publish(candidate, now).expect("pass");
    let current = f.snap(&slot, &ctx);
    let days = |count: u64| Duration::from_secs(count * 86_400);
    assert_eq!(
        cache.find(current.key(), now - days(1)),
        Lookup::Miss("the passing result is dated in the future")
    );
    assert_eq!(
        cache.find(current.key(), now + days(30)),
        Lookup::Miss("the passing result expired")
    );
}

#[test]
fn project_symlinks_and_paths_outside_the_root_are_unkeyable() {
    let f = Fixture::new();
    let slot = f.slot("slot", "A");
    fs::remove_file(slot.join("suite")).expect("remove original");
    std::os::unix::fs::symlink("../home", slot.join("suite")).expect("symlink");
    assert!(f.snapshot(&slot, &context(), later()).is_err());
    let keys = f.home.case_keys().expect("key");
    let inputs = BTreeSet::from([Input {
        path: "../home".into(),
        kind: InputKind::Directory,
    }]);
    assert!(Snapshot::take(&slot, &context(), &inputs, &keys, later()).is_err());
}

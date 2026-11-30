use fast_gate_cache::{
    Cache, Candidate, Context, Input, InputKind, Lookup, Observation, Presence, Recording,
    Snapshot, VerifiedRun,
};
use fast_gate_home::{Home, Located, ProjectId, Source};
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
    ) -> Result<Snapshot, fast_gate_cache::Unkeyable> {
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

fn passed() -> VerifiedRun {
    VerifiedRun {
        run_id: "previous-run".into(),
        unit: "suite".into(),
        lane: "normal".into(),
        recording: Recording::Complete {
            run_id: "previous-run".into(),
            unit: "suite".into(),
            lane: "normal".into(),
            inputs: vec![Observation {
                input: suite(),
                presence: Presence::Present,
            }],
        },
    }
}

#[test]
fn a_pass_is_shared_by_worktrees_and_its_key_can_be_reused_after_a_revert() {
    let f = Fixture::new();
    let a = f.slot("slot-a", "A");
    let b = f.slot("slot-b", "A");
    let ctx = context();
    let candidate = Candidate::stage(f.snap(&a, &ctx), f.snap(&a, &ctx), &passed()).expect("stage");
    let pass = f.cache().publish(candidate, later()).expect("publish");
    let find = |slot: &Path| f.cache().find(f.snap(slot, &ctx).key(), later());
    assert_eq!(find(&b), Lookup::Hit(pass));
    fs::write(b.join("suite"), "B").expect("edit");
    assert!(matches!(find(&b), Lookup::Miss(_)));
    fs::write(b.join("suite"), "A").expect("revert");
    assert!(matches!(find(&b), Lookup::Hit(_)));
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
    let why = Candidate::stage(before, after, &passed()).unwrap_err();
    assert!(why.0.contains("changed while"));
    let recent = f.snapshot(&slot, &ctx, SystemTime::now()).expect("recent");
    let why = Candidate::stage(recent, f.snap(&slot, &ctx), &passed()).unwrap_err();
    assert!(why.0.contains("two seconds"));
}

#[test]
fn a_mismatched_or_unkeyed_recording_leaves_no_pass() {
    let f = Fixture::new();
    let slot = f.slot("slot-a", "A");
    let ctx = context();
    let mut seen = passed();
    seen.run_id = "wrong-run".into();
    let publish =
        |seen: &VerifiedRun| Candidate::stage(f.snap(&slot, &ctx), f.snap(&slot, &ctx), seen);
    assert!(publish(&seen).unwrap_err().0.contains("another run"));
    seen = passed();
    if let Recording::Complete { inputs, .. } = &mut seen.recording {
        inputs.push(Observation {
            input: Input {
                path: "undeclared".into(),
                kind: InputKind::Content,
            },
            presence: Presence::Present,
        });
    }
    assert!(
        publish(&seen)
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
    let stage = |inputs| {
        let mut run = passed();
        if let Recording::Complete { inputs: seen, .. } = &mut run.recording {
            *seen = inputs;
        }
        Candidate::stage(snapshot(), snapshot(), &run)
    };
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
    let candidate =
        Candidate::stage(f.snap(&slot, &ctx), f.snap(&slot, &ctx), &passed()).expect("stage");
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

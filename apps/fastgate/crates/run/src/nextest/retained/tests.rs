use super::*;
use std::os::unix::fs::DirBuilderExt;
mod prepare;
use crate::{
    folder::{Folder, Scratch},
    process::{Launcher, owned},
    verdict,
};
use fastgate_cache::{Context, Snapshot as KeySnapshot};
use fastgate_config::{Find, LoadOptions, load};
use fastgate_home::{Home, Located, ProjectId, Source as HomeSource};
use fastgate_queue::{
    RunId,
    lanes::{
        BuildKey, LanePins, LanePool, LaneStatus, Mirror, MountIntent, Snapshot, Source,
        SourceIntent,
    },
    model::Registration,
};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    num::{NonZeroU16, NonZeroU64},
    os::unix::fs::PermissionsExt,
    time::SystemTime,
};

#[test]
fn retained_tool_metadata_cannot_be_changed_after_sealing() {
    let mut metadata = MetadataFile::new(b"nextest metadata").unwrap();
    assert!(metadata.file.write_all(b"edit").is_err());
    assert_eq!(fs::read(metadata.proc_path()).unwrap(), b"nextest metadata");
}

#[test]
#[ignore = "requires real cargo-nextest and native read-only FUSE retention"]
fn nextest_builds_once_lists_once_and_runs_the_keyed_artifact() {
    owned::install().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    make_project(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let folder = Folder::claim(&temp.path().join("reports")).unwrap();
    let private = temp.path().join("home");
    let scratch = Scratch::start(
        &private,
        &format!("retained-{}", std::process::id()),
        &mut Vec::new(),
    )
    .unwrap();
    let log = temp.path().join("cargo-calls");
    let env = record_cargo(&root, &log);
    let launcher = Launcher::new(&root, &[], &env, &folder, "retained.log", None).unwrap();
    let ctx = RunCtx {
        root: &root,
        target: "test",
        run: &loaded.config.runs["test"],
        folder: &folder,
        scratch: &scratch,
        width: 1,
        priorities: &[],
        case_order: &[],
        subset: None,
        launcher: &launcher,
        cargo_placement: None,
    };
    let built = BuiltNextest::build(&ctx).unwrap_or_else(|why| fail(&launcher, why));
    exercise_retained(temp.path(), &launcher, built, &ctx);
    let calls = fs::read_to_string(log).unwrap();
    assert_eq!(
        calls.matches(" --list-type binaries-only").count(),
        1,
        "{calls}"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.starts_with("nextest list") && line.contains("--binaries-metadata"))
            .count(),
        1,
        "{calls}"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.starts_with("nextest run") && line.contains("--binaries-metadata"))
            .count(),
        1,
        "{calls}"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| {
                line.split_ascii_whitespace().any(|arg| arg == "test") && line.contains("--no-run")
            })
            .count(),
        1,
        "{calls}"
    );
    println!("one Cargo build, one pre-lookup case list and one retained execution");
}

fn exercise_retained(
    parent: &Path,
    launcher: &Launcher,
    built: BuiltNextest<'_>,
    ctx: &RunCtx<'_>,
) {
    const CAP: NonZeroU64 = NonZeroU64::new(64 << 20).unwrap();
    let project = ProjectId::explicit("retained").unwrap();
    let lane = LanePool::new(project.clone(), NonZeroU16::new(1).unwrap())
        .choose(BuildKey([5; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let lane_root = parent.join("artifact-lane");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&lane_root)
        .unwrap();
    let control = lane_root.join("control");
    fs::create_dir(&control).unwrap();
    let control_identity = MountIntent::plan(&control).unwrap().parent_identity();
    let mut pins = LanePins::open(
        lane,
        RunId::new("artifact-epoch").unwrap(),
        &control,
        control_identity,
    )
    .unwrap();
    let writer = Registration {
        run: RunId::new("artifact-build").unwrap(),
        seq: 1,
        ledger_root: None,
    };
    let generation = pins.begin_write(writer.clone()).unwrap();
    let owner = File::open(&lane_root).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &writer),
        &owner,
        OsStr::new("artifacts"),
    )
    .unwrap();
    let data = binaries(&built);
    let snapshot = Snapshot::new(data.iter().map(|(path, bytes)| {
        (
            path.clone(),
            Source::File {
                bytes,
                executable: true,
            },
        )
    }))
    .unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    let mount_intent = MountIntent::plan(&lane_root).unwrap();
    pins.expect_source(
        &generation,
        &writer,
        SourceIntent {
            manifest: snapshot.manifest().digest(),
            policy: [1; 32],
            logical_root: "/retained-nextest".into(),
        },
    )
    .unwrap();
    let mut publication = mirror
        .publish(
            &mut pins,
            (&generation, &writer),
            &mount_intent,
            Path::new("/retained-nextest"),
            [1; 32],
            CAP,
        )
        .unwrap();
    {
        let grant = publication.claim(&pins, &writer).unwrap();
        let mount = grant.mount_request(CAP).unwrap();
        let root = ReadOnlyRoot::open(mount.provider()).unwrap();
        let retained = built.list(root).unwrap_or_else(|why| fail(launcher, why));
        key_includes_retained_bytes(parent, &retained);
        let mut phase = Phase::Running;
        let driven = crate::driver::drive(&retained, ctx, None, &mut phase, &mut |_| {});
        let result = verdict::decide(&driven.evidence);
        assert_eq!(
            result.status,
            verdict::TargetStatus::Passed,
            "{}",
            fs::read_to_string(launcher.log_path()).unwrap()
        );
        assert_eq!(launcher.finish().retire, crate::process::Retire::Clean);
    }
    pins.publish(&generation, &writer, []).unwrap();
    pins.begin_retirement(&generation).unwrap();
    publication.retire(&mut pins).unwrap();
    mirror.evict(&mut pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
}

fn binaries(built: &BuiltNextest<'_>) -> Vec<(PathBuf, Vec<u8>)> {
    built
        .metadata
        .binaries
        .0
        .values()
        .map(|binary| {
            let relative = binary.path.strip_prefix(built.target_directory()).unwrap();
            (relative.to_owned(), fs::read(&binary.path).unwrap())
        })
        .collect()
}

fn key_includes_retained_bytes(parent: &Path, retained: &RetainedNextest<'_>) {
    let home = Home::open(&Located {
        path: parent.join("key-home"),
        source: HomeSource::Variable,
    })
    .unwrap();
    let keys = home.case_keys().unwrap();
    let tools = BTreeMap::new();
    let environment = BTreeMap::<OsString, OsString>::new();
    retained
        .inspect_inputs(|identities, cases| {
            assert_eq!(cases.len(), 1);
            let name = identities
                .keys()
                .find(|name| name.starts_with("nextest binary "))
                .expect("retained executable");
            let mut different = identities.clone();
            different.get_mut(name).unwrap()[0] ^= 1;
            let snapshot = |artifacts| {
                KeySnapshot::take(
                    parent,
                    &Context {
                        unit: "test",
                        lane: "whole",
                        config: b"config",
                        fastgate_binary: [0; 32],
                        toolchain: &tools,
                        derived: artifacts,
                        environment: &environment,
                    },
                    &BTreeSet::new(),
                    &keys,
                    SystemTime::now(),
                )
                .unwrap()
            };
            assert_ne!(snapshot(identities).key(), snapshot(&different).key());
        })
        .unwrap();
}

fn make_project(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"retained_fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"retained_fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "#[test]\nfn one() { assert_eq!(2 + 2, 4); }\n",
    )
    .unwrap();
    fs::write(
        root.join("fastgate.toml"),
        "[defaults]\nrust-runner = \"nextest\"\n[target.test]\nrunner = \"rust\"\nlib = true\nowns = [\"src/**\"]\n",
    )
    .unwrap();
}

fn record_cargo(root: &Path, log: &Path) -> BTreeMap<String, String> {
    let shim = root.join("cargo");
    fs::write(
        &shim,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FG_RETAINED_CARGO_LOG\"\n\
         if [ \"$1\" = nextest ]; then exec cargo-nextest \"$@\"; fi\n\
         exec \"$FG_RETAINED_CARGO_REAL\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
    BTreeMap::from([
        (
            "PATH".into(),
            format!("{}:{}", root.display(), std::env::var("PATH").unwrap()),
        ),
        ("CARGO".into(), shim.to_str().unwrap().into()),
        ("FG_RETAINED_CARGO_REAL".into(), env!("CARGO").into()),
        ("FG_RETAINED_CARGO_LOG".into(), log.to_str().unwrap().into()),
    ])
}

fn fail(launcher: &Launcher, why: Box<fastgate_diag::Diagnostic>) -> ! {
    panic!(
        "{why}: {}",
        fs::read_to_string(launcher.log_path()).unwrap()
    );
}

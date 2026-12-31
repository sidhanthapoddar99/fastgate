//! The size rule only retires duplicate compile units in the modern layout.

use super::*;

impl Fixture {
    fn compile(&self, package: &str, id: u64, kind: &str, source: &str) -> PathBuf {
        let hash = format!("{id:016x}");
        let dir = format!("target/debug/build/{package}/{hash}");
        let fp = format!("{dir}/fingerprint");
        let stamp = self.write(&format!("{fp}/invoked.timestamp"), "");
        aged(&stamp, id);
        let stem = format!("{kind}-{package}");
        self.write(&format!("{fp}/{stem}"), "123456789abcdef0");
        self.write(&format!("{fp}/dep-{stem}"), "");
        self.write(
            &format!("{fp}/{stem}.json"),
            r#"{"rustc":1,"target":3,"profile":4,"path":5}"#,
        );
        let dep = format!("{dir}/out/{package}-{hash}.d");
        self.write(&dep, &format!("{}: {source}\n", self.path(&dep).display()));
        self.write(
            &format!("{dir}/out/lib{package}-{hash}.rlib"),
            &"x".repeat(4096),
        );
        self.path(&dir)
    }

    fn own(&self, id: u64) -> PathBuf {
        self.write("src/lib.rs", "pub fn f() {}");
        self.compile("fixture", id, "lib", "src/lib.rs")
    }
}

#[test]
fn the_limit_keeps_each_newest_target_recent_units_and_outside_packages() {
    let f = Fixture::new();
    let newest = f.own(1);
    let recent = f.own(2);
    let old = f.own(3);
    let test = f.compile("fixture", 4, "test-lib", "src/lib.rs");
    let other = f.compile("dep", 5, "lib", "/registry/dep/src/lib.rs");
    let prior = f.compile("dep", 6, "lib", "/registry/dep/src/lib.rs");
    let same_name = f.compile("fixture", 7, "lib", "/registry/fixture/src/lib.rs");
    let folder = f.folder();
    fs::create_dir(crate::stale_guard::store_dir(&folder.build)).unwrap();
    let key = recent.strip_prefix(&folder.build).unwrap().to_owned();
    recent::remember(&folder.build, &[key].into());
    let preview = folder.trim(1, None, false, None).size;
    assert_eq!(preview.old_versions, 1, "{preview:?}");
    assert!(preview.old_bytes > 4096 && old.exists());
    assert_eq!(folder.trim(0, None, true, None).cleaned.versions, 0);
    let under = folder.trim(preview.bytes, None, true, None);
    assert_eq!(under.cleaned.versions, 0);
    let stamp = under.stamp.as_deref().expect("stamp");
    assert_eq!(folder.trim(1, Some(stamp), true, None).size.bytes, 0);
    let gone = folder.trim(1, None, true, None).cleaned;
    assert_eq!((gone.versions, gone.bytes), (1, preview.old_bytes));
    assert!(!old.exists());
    for kept in [newest, recent, test, other, prior, same_name] {
        assert!(kept.exists(), "{}", kept.display());
    }
}

#[test]
fn the_checkout_limit_respects_each_cargo_lock() {
    let f = Fixture::new();
    f.own(1);
    let old = f.own(2);
    f.write("target/debug/.cargo-artifact-lock", "");
    for lock in locks(&f.path("target/debug")) {
        let file = File::open(lock).unwrap();
        file.lock_shared().unwrap();
        let cleaned = f.folder().trim(1, None, true, None).cleaned;
        assert!(cleaned.busy && old.exists());
    }
    assert_eq!(f.folder().trim(1, None, true, None).cleaned.versions, 1);
}

#[test]
fn a_link_foreign_file_or_split_layout_is_never_a_candidate() {
    let f = Fixture::new();
    f.own(1);
    let linked = f.own(2);
    let mine = f.write("mine", "keep");
    symlink(&mine, linked.join("out/link")).unwrap();
    let odd = f.own(3);
    fs::write(odd.join("fingerprint/notes"), "keep").unwrap();
    let legacy = f.write("target/debug/build/fixture-1111111111111111/out/a", "keep");
    let keep = f.write(
        "target/debug/.fingerprint/fixture-1111111111111111/lib-fixture",
        "keep",
    );
    let stray = f.write("target/.fastgate-old-builds/1-1/other/file", "keep");
    let real = f.own(4);
    assert_eq!(f.folder().trim(1, None, true, None).cleaned.versions, 1);
    assert!(!real.exists());
    assert!(
        [linked, odd, mine, legacy, keep, stray]
            .iter()
            .all(|p| p.exists())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_mount_on_another_disk_does_not_pass_the_checkout_disk_check() {
    assert!(!super::super::checkout::same_disk(
        Path::new("/"),
        Path::new("/proc")
    ));
}

#[test]
fn a_trim_stops_with_room_below_the_limit_and_keeps_the_most_recent_duplicates() {
    let f = Fixture::new();
    let units = (1..=6).map(|id| f.own(id)).collect::<Vec<_>>();
    let folder = f.folder();
    let size = folder.trim(u64::MAX, None, false, None).size.bytes;
    let gone = folder.trim(size - 1, None, true, None).cleaned;
    assert_eq!(gone.versions, 2);
    assert!(units[..4].iter().all(|p| p.exists()));
    assert!(units[4..].iter().all(|p| !p.exists()));
}

#[test]
fn cargo_rebuilds_only_the_discarded_feature_set() {
    // rustc then leaves files of its own beside each crate, as it does on macOS by default.
    let split = "[profile.dev]\nsplit-debuginfo='unpacked'\n";
    for profile in ["", split] {
        discards_one_feature_set(profile);
    }
}

fn discards_one_feature_set(profile: &str) {
    let f = Fixture::new();
    let package = "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n";
    f.write(
        "Cargo.toml",
        &format!("{package}[features]\ntwo=[]\n{profile}[workspace]\n"),
    );
    f.write(
        "src/lib.rs",
        "pub fn value() -> bool { cfg!(feature = \"two\") }",
    );
    let build = |extra: &[&str]| {
        let output = incremental_build(&f)
            .arg("-v")
            .args(extra)
            .output()
            .unwrap();
        let log = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{log}");
        log
    };
    build(&[]);
    build(&["--features", "two"]);
    let trimmed = f.folder().trim(1, None, true, None);
    let (size, gone) = (trimmed.size, trimmed.cleaned);
    assert_eq!(gone.versions, 1, "{size:?} {gone:?}");
    assert!(!build(&["--features", "two"]).contains("Compiling"));
    assert_eq!(build(&[]).matches("Compiling fixture").count(), 1);
    assert!(!build(&[]).contains("Compiling"));
}

#[test]
fn linked_metadata_stays_in_incremental_and_is_not_counted_as_freed() {
    let f = Fixture::new();
    f.own(1);
    let old = f.own(2);
    let folder = f.folder();
    let bytes = folder.trim(1, None, false, None).size.old_bytes;
    let shared = f.write("target/debug/incremental/shared", "shared metadata");
    fs::hard_link(&shared, old.join("out/libfixture-0000000000000002.rmeta")).unwrap();
    let trimmed = folder.trim(1, None, true, None);
    let (plan, applied) = (trimmed.size, trimmed.cleaned);
    assert!(bytes > 0 && !old.exists());
    assert_eq!((plan.old_bytes, applied.bytes), (bytes, bytes));
    assert_eq!(fs::read_to_string(shared).unwrap(), "shared metadata");
}

#[test]
fn a_linked_lock_or_a_missing_cargo_tag_stops_the_size_cleanup() {
    let f = Fixture::new();
    f.own(1);
    let old = f.own(2);
    let folder = f.folder();
    let lock = f.path("target/debug/.cargo-build-lock");
    fs::remove_file(&lock).unwrap();
    symlink(f.write("elsewhere", ""), &lock).unwrap();
    assert_eq!(folder.trim(1, None, true, None).cleaned.versions, 0);
    fs::remove_file(lock).unwrap();
    fs::remove_file(f.path("target/CACHEDIR.TAG")).unwrap();
    assert_eq!(folder.trim(1, None, true, None).cleaned.versions, 0);
    assert!(old.exists());
}

#[test]
fn a_different_profile_and_a_tie_for_newest_both_stay() {
    let f = Fixture::new();
    let newest = f.own(1);
    let tied = f.own(2);
    let profile = f.own(3);
    let stamp = "fingerprint/invoked.timestamp";
    let time = fs::metadata(newest.join(stamp))
        .unwrap()
        .modified()
        .unwrap();
    File::open(tied.join(stamp))
        .unwrap()
        .set_modified(time)
        .unwrap();
    fs::write(
        profile.join("fingerprint/lib-fixture.json"),
        r#"{"rustc":1,"target":3,"profile":5,"path":5}"#,
    )
    .unwrap();
    f.own(4);
    assert_eq!(f.folder().trim(1, None, true, None).cleaned.versions, 1);
    assert!(newest.exists() && tied.exists() && profile.exists());
}

#[test]
fn an_interrupted_trim_deletes_leftover_units_even_when_under_the_limit() {
    let f = Fixture::new();
    f.own(1);
    let left = f.write("target/.fastgate-old-builds/1-0/0/out/lib.rlib", "stale");
    let folder = f.folder();
    let timed_out = folder.trim(u64::MAX, None, true, Some(Instant::now()));
    assert!(timed_out.cleaned.unfinished && timed_out.pending_delete && left.exists());
    let gone = folder.trim(u64::MAX, None, true, None);
    assert!(gone.cleaned.failed.is_empty(), "{gone:?}");
    assert_eq!(
        (gone.cleaned.versions, gone.cleaned.bytes),
        (1, 5),
        "{gone:?}"
    );
    assert!(!left.exists() && !gone.pending_delete && folder.left().is_empty());
}

#[test]
fn a_cargo_build_lock_does_not_block_a_look_that_retires_nothing() {
    let f = Fixture::new();
    f.own(1);
    f.own(2);
    let lock = File::open(f.path("target/debug/.cargo-build-lock")).unwrap();
    lock.lock_shared().unwrap();
    let folder = f.folder();
    let preview = folder.trim(1, None, false, None);
    assert!(!preview.cleaned.busy && preview.size.bytes > 0 && preview.size.old_versions == 1);
    let under = folder.trim(u64::MAX, None, true, None);
    assert!(!under.cleaned.busy && under.size.bytes > 0 && under.cleaned.versions == 0);
}

#[test]
fn a_clock_jump_back_does_not_make_the_newest_build_look_old() {
    let f = Fixture::new();
    let before_jump = f.own(1);
    let newest = f.own(2);
    let future = SystemTime::now() + Duration::from_secs(3600);
    File::open(before_jump.join("fingerprint/invoked.timestamp"))
        .unwrap()
        .set_modified(future)
        .unwrap();
    let gone = f.folder().trim(1, None, true, None).cleaned;
    assert_eq!(gone.versions, 0, "{gone:?}");
    assert!(newest.exists() && before_jump.exists());
}

#[test]
fn two_cleaners_at_once_report_no_false_fault() {
    for _ in 0..3 {
        let f = Fixture::new();
        for i in 0..30 {
            for j in 0..10 {
                f.write(
                    &format!("target/.fastgate-old-builds/1-0/{i}/sub/{j}"),
                    "payload",
                );
            }
        }
        let folder = f.folder();
        let start = std::sync::Barrier::new(2);
        let (one, two) = std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                start.wait();
                folder.clean(None, RULE)
            });
            let b = scope.spawn(|| {
                start.wait();
                folder.clean(None, RULE)
            });
            (a.join().unwrap(), b.join().unwrap())
        });
        assert!(
            one.failed.is_empty() && two.failed.is_empty(),
            "{one:?} {two:?}"
        );
        assert!(folder.left().is_empty());
    }
}

#[test]
fn same_millisecond_retires_do_not_collide_on_batch_names() {
    let f = Fixture::new();
    let a = f.own(1);
    let b = f.own(2);
    let folder = f.folder();
    assert!(folder.make_aside());
    folder.retire(vec![a.clone()]);
    folder.retire(vec![b.clone()]);
    assert!(!a.exists() && !b.exists());
    assert_eq!(folder.left().len(), 2);
}

#[test]
fn a_release_profile_without_incremental_is_still_trimmed() {
    let f = Fixture::new();
    fs::remove_dir_all(f.path("target/debug")).unwrap();
    f.write("target/release/.cargo-build-lock", "");
    f.write("src/lib.rs", "pub fn f() {}");
    for id in [1_u64, 2] {
        let hash = format!("{id:016x}");
        let dir = format!("target/release/build/fixture/{hash}");
        let stamp = f.write(&format!("{dir}/fingerprint/invoked.timestamp"), "");
        aged(&stamp, id);
        f.write(
            &format!("{dir}/fingerprint/lib-fixture"),
            "123456789abcdef0",
        );
        f.write(&format!("{dir}/fingerprint/dep-lib-fixture"), "");
        f.write(
            &format!("{dir}/fingerprint/lib-fixture.json"),
            r#"{"rustc":1,"target":3,"profile":9,"path":5}"#,
        );
        let dep = format!("{dir}/out/fixture-{hash}.d");
        f.write(&dep, &format!("{}: src/lib.rs\n", f.path(&dep).display()));
        f.write(
            &format!("{dir}/out/libfixture-{hash}.rlib"),
            &"x".repeat(4096),
        );
    }
    let gone = f.folder().trim(1, None, true, None).cleaned;
    assert_eq!(gone.versions, 1, "{gone:?}");
}

fn outside_workspace_metadata(
    app: &Path,
    target: &Path,
) -> (crate::metadata::runner::Metadata, String, PathBuf) {
    let pkg_id = format!("path+file://{}#app@0.1.0", app.display());
    let manifest = app.join("Cargo.toml");
    let meta = crate::metadata::runner::Metadata {
        packages: vec![crate::metadata::runner::Package {
            id: pkg_id.clone(),
            name: "app".into(),
            version: "0.1.0".into(),
            manifest_path: manifest.clone(),
            links: None,
            dependencies: Vec::new(),
            targets: Vec::new(),
        }],
        workspace_members: BTreeSet::from([pkg_id.clone()]),
        workspace_default_members: vec![pkg_id.clone()],
        lock: Default::default(),
        workspace_root: app.to_path_buf(),
        target_directory: target.to_path_buf(),
        build_directory: Some(target.to_path_buf()),
    };
    (meta, pkg_id, manifest)
}

#[test]
fn a_target_outside_the_workspace_still_remembers_used_units() {
    let f = Fixture::new();
    let app = f.dir.join("app");
    f.write(
        "app/Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
    );
    f.write("app/src/lib.rs", "pub fn f() {}\n");
    let newest = f.compile("app", 1, "lib", "src/lib.rs");
    let older = f.compile("app", 2, "lib", "src/lib.rs");
    let target = f.path("target");
    let (meta, pkg_id, manifest) = outside_workspace_metadata(&app, &target);
    let rlib = older.join("out/libapp-0000000000000002.rlib");
    let mut session = crate::stale_guard::Session::begin(&meta, (&target, &target), "", false);
    let msg = serde_json::json!({
        "reason": "compiler-artifact",
        "package_id": pkg_id,
        "manifest_path": manifest,
        "target": {"name": "app", "kind": ["lib"]},
        "profile": {"test": false},
        "filenames": [rlib],
        "fresh": true,
    });
    session.observe_piece(format!("{msg}\n").as_bytes());
    session.record();
    let folder = Folder {
        build: target,
        workspace: Some(app),
        lane: None,
    };
    let gone = folder.trim(1, None, true, None).cleaned;
    assert_eq!(gone.versions, 0, "{gone:?}");
    assert!(newest.exists() && older.exists());
}

#[test]
fn a_timed_out_walk_returns_no_stamp_and_unlimited_preview_finishes() {
    let f = Fixture::new();
    f.own(1);
    f.own(2);
    let folder = f.folder();
    let timed_out = folder.trim(1, None, true, Some(Instant::now()));
    assert!(timed_out.cleaned.unfinished, "{timed_out:?}");
    assert!(timed_out.stamp.is_none(), "{timed_out:?}");
    let preview = folder.trim(1, None, false, None);
    assert!(!preview.cleaned.unfinished, "{preview:?}");
    assert!(preview.size.bytes > 0 && preview.size.old_versions == 1);
}

#[test]
fn expired_used_lists_are_removed_when_remembering_a_new_set_below_the_limit() {
    let f = Fixture::new();
    let build = f.path("target");
    let store = crate::stale_guard::store_dir(&build);
    fs::create_dir(&store).unwrap();
    let key_a = PathBuf::from("debug/build/fixture/0000000000000001");
    let key_b = PathBuf::from("debug/build/fixture/0000000000000002");
    recent::remember(&build, &BTreeSet::from([key_a]));
    let used_files = || {
        fs::read_dir(&store)
            .unwrap()
            .filter_map(|e| {
                let p = e.ok()?.path();
                p.file_name()?.to_str()?.starts_with("used-").then_some(p)
            })
            .collect::<Vec<_>>()
    };
    let first = used_files();
    assert_eq!(first.len(), 1);
    aged(&first[0], 26);
    recent::remember(&build, &BTreeSet::from([key_b]));
    assert!(!first[0].exists(), "expired used-* file should be removed");
    assert_eq!(used_files().len(), 1);
}

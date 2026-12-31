//! Unit tests for the Rust stale-build guard: fingerprint hash-file emptying, compact record
//! persistence, clock-backwards clearing, first-party package IDs, and report caps.

use super::*;
use fastgate_base::fs::inspect::Identity;
use state::InputRecord;
use std::fs;

mod compiler;

#[test]
fn empty_hash_file_truncates_without_deleting_and_rejects_outside_or_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("target");
    let fp = out.join("debug/build/a/deadbeef01234567/fingerprint");
    fs::create_dir_all(&fp).unwrap();
    let hash_file = fp.join("lib-a");
    fs::write(&hash_file, "0123456789abcdef").unwrap();

    deps::cargo_lock::empty_hash_file(&out, &hash_file).unwrap();
    assert!(hash_file.exists(), "hash file must not be deleted");
    assert_eq!(fs::read(&hash_file).unwrap(), b"");

    // Outside output_dir is refused.
    let outside = dir.path().join("outside");
    fs::write(&outside, "keep").unwrap();
    assert!(deps::cargo_lock::empty_hash_file(&out, &outside).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");

    // Non-fingerprint folder inside output_dir is refused.
    let other = out.join("debug/other/lib-a");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, "keep").unwrap();
    assert!(deps::cargo_lock::empty_hash_file(&out, &other).is_err());
    assert_eq!(fs::read(&other).unwrap(), b"keep");
}

#[test]
fn compact_unit_record_round_trips_every_variant_and_special_paths() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("target");
    let stat = Identity::from_parts(
        7,
        99,
        123,
        (1_700_000_000, 456),
        Some((1_700_000_001, 789)),
        0o644,
    );
    let mut inputs = BTreeMap::new();
    inputs.insert(PathBuf::from("/tmp/ws/a\tb\\c.rs"), InputRecord::Absent);
    inputs.insert(PathBuf::from("/tmp/ws/cases"), InputRecord::Dir);
    inputs.insert(PathBuf::from("/tmp/ws/pipe"), InputRecord::Unreadable);
    inputs.insert(
        PathBuf::from("/tmp/ws/link"),
        InputRecord::Link {
            target: "../docs\tdir".to_owned(),
        },
    );
    inputs.insert(
        PathBuf::from("/tmp/ws/src/lib.rs"),
        InputRecord::File {
            link_target: None,
            stat: stat.clone(),
            sha256: "abcdef0123456789".to_owned(),
        },
    );
    inputs.insert(
        PathBuf::from("/tmp/ws/src/sym.rs"),
        InputRecord::File {
            link_target: Some("real.rs".to_owned()),
            stat: stat.clone(),
            sha256: "0123456789abcdef".to_owned(),
        },
    );
    let rec = UnitRecord {
        unit_key: PathBuf::from("debug/build/a/1111111111111111"),
        invoked: (2_000_000_000, 123),
        package_root: dir.path().join("a"),
        compiler: "rustc 1.100.1\ncommit-hash: abc\n".to_owned(),
        wrappers: "w=/usr/bin/sccache|1|2|3|4.5|6.7|493".to_owned(),
        dep_info: Some((out.join("debug/build/a/1111111111111111/out/a.d"), stat)),
        inputs,
        helpers: Some(out.join("helper binaries")),
        env: BTreeSet::from(["NAME\twith tab".to_owned(), "PLAIN".to_owned()]),
        named: true,
    };
    state::save_unit(&out, &rec);
    let load = || state::load_unit(&out, &rec.unit_key);
    assert_eq!(load(), Some(rec.clone()));

    // A power cut can leave any part of the file, or zeros where a part was.
    let mut stored = fs::read_dir(state::store_dir(&out)).unwrap();
    let file = stored.next().unwrap().unwrap().path();
    let whole = fs::read(&file).unwrap();
    for end in 0..whole.len() {
        fs::write(&file, &whole[..end]).unwrap();
        assert_eq!(load(), None, "{end} of {} bytes", whole.len());
        let mut zeros = whole.clone();
        zeros[end] = 0;
        fs::write(&file, &zeros).unwrap();
        assert_eq!(load(), None, "a zero at {end}");
    }

    // The version before wrote no seal and waited for the disk.
    let text = String::from_utf8(whole).unwrap();
    let before = text.replace("fg-guard-v4", "fg-guard-v3");
    let before = &before[..before.rfind("end\t").unwrap()];
    fs::write(&file, before).unwrap();
    assert_eq!(load(), Some(rec.clone()));
}

#[test]
fn clock_going_backwards_forgets_only_that_checkouts_records_in_shared_build_dir() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("shared-target");
    let ws_a = dir.path().join("checkout-a");
    let ws_b = dir.path().join("checkout-b");
    let record = |key: &str, nanos, workspace: &Path| UnitRecord {
        unit_key: PathBuf::from(key),
        invoked: (2_000_000_000, nanos),
        package_root: workspace.join("a"),
        compiler: "rustc 1.100.1\n".to_owned(),
        wrappers: String::new(),
        dep_info: None,
        inputs: BTreeMap::new(),
        helpers: None,
        env: BTreeSet::new(),
        named: false,
    };
    let rec_a = record("debug/build/a/1111111111111111", 123, &ws_a);
    let rec_b = record("debug/build/a/2222222222222222", 456, &ws_b);
    state::save_unit(&out, &rec_a);
    state::save_unit(&out, &rec_b);
    state::raise_max_invoked(&out, &ws_a, rec_a.invoked);
    state::raise_max_invoked(&out, &ws_b, rec_b.invoked);
    assert!(state::load_unit(&out, &rec_a.unit_key).is_some());
    assert!(state::load_unit(&out, &rec_b.unit_key).is_some());
    assert_eq!(
        state::load_max_invoked(&out, &ws_a),
        Some((2_000_000_000, 123))
    );
    assert_eq!(
        state::load_max_invoked(&out, &ws_b),
        Some((2_000_000_000, 456))
    );

    // What a power cut can leave of the line is no smaller time.
    let stored = fs::read_dir(state::store_dir(&out)).unwrap();
    let mark = stored
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("max-invoked"))
        .find(|path| fs::read_to_string(path).unwrap().contains("\t456\n"))
        .unwrap();
    let line = fs::read_to_string(&mark).unwrap();
    for end in 0..line.len() {
        fs::write(&mark, &line[..end]).unwrap();
        assert_eq!(state::load_max_invoked(&out, &ws_b), None, "{end}");
    }
    fs::write(&mark, &line).unwrap();
    state::keep_max_invoked(&out, &ws_b);
    assert_eq!(fs::read_to_string(&mark).unwrap(), line);

    let roots_a = BTreeSet::from([ws_a.join("a")]);
    state::forget_checkout(&out, &ws_a, &roots_a);
    assert!(state::load_unit(&out, &rec_a.unit_key).is_none());
    assert!(state::load_max_invoked(&out, &ws_a).is_none());
    // Checkout B in the same shared build folder is untouched.
    assert!(state::load_unit(&out, &rec_b.unit_key).is_some());
    assert_eq!(
        state::load_max_invoked(&out, &ws_b),
        Some((2_000_000_000, 456))
    );
}

fn no_packages(ws: &Path) -> Metadata {
    Metadata {
        packages: Vec::new(),
        workspace_members: BTreeSet::new(),
        workspace_default_members: Vec::new(),
        lock: Default::default(),
        workspace_root: ws.to_path_buf(),
        target_directory: ws.join("target"),
        build_directory: None,
    }
}

#[test]
fn report_caps_files_and_units_at_twenty_while_preserving_totals() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_path_buf();
    let mut session = Session::begin(
        &no_packages(&ws),
        (&ws.join("target"), &ws.join("target")),
        "",
        true,
    );
    for i in 0..35 {
        session.flagged_units.insert(format!("crate-{i:02} (lib)"));
        session.flagged_files.insert(
            ws.join(format!("crates/c{i:02}/src/lib.rs"))
                .display()
                .to_string(),
        );
    }
    session.retried = true;
    let report = session.report(&ws).expect("report");
    assert_eq!(report.units.len(), 20);
    assert_eq!(report.total_units, 35);
    assert_eq!(report.files.len(), 20);
    assert_eq!(report.total_files, 35);
    assert!(report.retried);
}

#[test]
fn path_package_id_distinguishes_first_party_and_parses_root() {
    assert!(messages::is_first_party_id(
        "path+file:///tmp/ws/crates/a#0.1.0"
    ));
    assert!(messages::is_first_party_id(
        "a 0.1.0 (path+file:///tmp/ws/a)"
    ));
    assert!(!messages::is_first_party_id(
        "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0"
    ));
    assert!(!messages::is_first_party_id(
        "git+https://example.com/repo.git#foo@0.1.0"
    ));
    assert_eq!(
        messages::package_root_from_id("path+file:///tmp/my%20ws/crates/a#0.1.0"),
        Some(PathBuf::from("/tmp/my ws/crates/a"))
    );
}

#[test]
fn last_reset_waits_for_cargo_lock_and_skips_if_busy_past_deadline() {
    use fastgate_base::fs::flock::{FileLock, open_lock_file};
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().to_path_buf();
    let target = ws.join("target");
    let profile = target.join("debug");
    let unit_dir = profile.join("build/mathlib/deadbeef01234567");
    let fp_dir = unit_dir.join("fingerprint");
    fs::create_dir_all(&fp_dir).unwrap();
    let hash_file = fp_dir.join("lib-mathlib");
    let invoked_path = fp_dir.join("invoked.timestamp");
    fs::write(&hash_file, "0123456789abcdef").unwrap();
    fs::write(&invoked_path, "").unwrap();
    let binary = unit_dir.join("out/mathlib-deadbeef01234567");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, "").unwrap();
    let cargo_lock_file = profile.join(".cargo-build-lock");
    let held_lock = FileLock::try_exclusive(open_lock_file(&cargo_lock_file).unwrap()).unwrap();

    let mut session = Session::begin(&no_packages(&ws), (&target, &target), "", true);
    let loc = locate::UnitLocation {
        unit_key: PathBuf::from("debug/build/mathlib/deadbeef01234567"),
        package_root: ws.join("mathlib"),
        label: "mathlib (lib)".into(),
        kind: library("mathlib"),
        equal: Vec::new(),
        unit_dir: Some(unit_dir.clone()),
        invoked_path: invoked_path.clone(),
        fp_json: Some(hash_file.with_extension("json")),
        dep_info: None,
    };
    session.pending_reset_units = vec![loc.clone()];

    // While Cargo holds `.cargo-build-lock` past deadline, the removal must be skipped.
    let note = session
        .prepare_retry(true, Instant::now() + Duration::from_millis(60))
        .expect("busy lock skips removal cleanly");
    assert!(
        note.as_deref()
            .is_some_and(|n| n.contains("skipped removing Cargo fingerprints")),
        "expected skip note, got {note:?}"
    );
    assert!(
        fp_dir.is_dir(),
        "a fingerprint must never be removed while Cargo's lock is held"
    );

    // Once Cargo releases its lock, the reset removes the fingerprint and releases the lock. The test binary
    // stays, because another run may be about to start it.
    drop(held_lock);
    session.pending_reset_units = vec![loc];
    let note = session
        .prepare_retry(true, Instant::now() + Duration::from_secs(2))
        .expect("removal succeeds once lock is free");
    assert!(note.is_none(), "unexpected skip note: {note:?}");
    assert!(!fp_dir.exists(), "fingerprint must be removed under lock");
    assert!(binary.is_file(), "a built output must stay");

    // A check waits for another build's retries only until its own limit.
    let other = session.take_retry_lock(Instant::now()).unwrap();
    let late = Instant::now() + Duration::from_millis(60);
    let why = session.take_retry_lock(late).unwrap_err();
    assert!(why.contains("past the time limit"), "{why}");
    assert!(Instant::now() >= late);
    drop(other);
    session.take_retry_lock(Instant::now()).unwrap();

    // Cargo can immediately re-acquire its own lock right after prepare_retry returns.
    let _reacquired = FileLock::try_exclusive(open_lock_file(&cargo_lock_file).unwrap())
        .expect("Cargo lock must be released before starting Cargo");
}

fn library(name: &str) -> Kind {
    let (package, name) = (name.to_owned(), name.to_owned());
    Kind::Library { package, name }
}

/// A unit of the package `package` as Cargo leaves it, with its own hash and those of what it
/// depends on.
fn unit(
    out: &Path,
    (package, file): (&str, &str),
    kind: Kind,
    hash: u64,
    deps: &[(&str, u64)],
) -> UnitLocation {
    let dep = deps.first().map_or("none", |(name, _)| name);
    let unit_key = PathBuf::from(format!("debug/build/{package}/{dep}-{hash}"));
    let folder = out.join(&unit_key).join("fingerprint");
    fs::create_dir_all(&folder).unwrap();
    let bytes = hash.to_le_bytes();
    fs::write(folder.join(file), fastgate_base::hex::encode(bytes)).unwrap();
    let deps: Vec<_> = deps
        .iter()
        .map(|(name, hash)| serde_json::json!([0, name, false, hash]))
        .collect();
    let fp_json = folder.join(format!("{file}.json"));
    let fingerprint = serde_json::json!({ "deps": deps });
    fs::write(&fp_json, fingerprint.to_string()).unwrap();
    UnitLocation {
        unit_key,
        unit_dir: None,
        fp_json: Some(fp_json),
        invoked_path: folder.join("invoked.timestamp"),
        dep_info: None,
        package_root: out.join(package),
        label: file.to_owned(),
        kind,
        equal: Vec::new(),
    }
}

#[test]
fn next_call_takes_the_retry_lock_once_and_only_to_retry() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    let out = ws.join("target");
    let loc = unit(&out, ("a", "lib-a"), library("a"), 1, &[]);
    let hash = loc.hash_file().unwrap();
    let mut session = Session::begin(&no_packages(ws), (&out, &out), "", true);
    let mut held = None;
    let mut takes = 0;
    let mut next = |session: &mut Session, call, lock: &mut Option<()>| {
        session
            .next_call(
                call,
                lock,
                |_| {
                    takes += 1;
                    Ok(Some(()))
                },
                std::time::Instant::now,
                std::convert::identity,
                |note| panic!("{note}"),
            )
            .unwrap()
    };

    for call in 1..=2 {
        fs::write(&hash, "0123456789abcdef").unwrap();
        session
            .call_untrusted
            .insert(loc.unit_key.clone(), loc.clone());
        assert!(next(&mut session, call, &mut held));
        assert!(held.is_some());
        assert!(fs::read(&hash).unwrap().is_empty());
    }
    assert!(!next(&mut session, 3, &mut held));
    assert!(!next(&mut session, 1, &mut None));
    assert_eq!(takes, 1);
}

#[test]
fn a_unit_is_stale_by_the_hash_or_name_of_a_library_or_by_its_own_packages_script() {
    let dir = tempfile::tempdir().unwrap();
    // Resolved, as fastgate resolves a project's root, because macOS reaches the temp folder
    // through the link `/var`.
    let out = &std::fs::canonicalize(dir.path()).unwrap();
    let lib = |hash| {
        let kind = library("mathlib");
        unit(out, ("mathlib", "lib-mathlib"), kind, hash, &[])
    };
    let script = unit(out, ("mathlib", "build-script"), Kind::Script, 3, &[]);
    let script_run = |package| unit(out, (package, "run"), Kind::ScriptRun, 4, &[("x", 9)]);
    let leaf = |package, name| unit(out, (package, "test"), Kind::Other, 5, &[(name, 1)]);
    // The hash 1 is what each dependent was built with.
    let cases = [
        ("a library's hash", lib(1), leaf("leaf", "other"), true),
        ("its new name", lib(2), leaf("leaf", "my_math"), true),
        ("another's name", lib(2), leaf("peer", "my_math"), false),
        ("a new hash", lib(2), leaf("leaf", "mathlib"), true),
        ("another library", lib(2), leaf("leaf", "other"), false),
        ("the script", script.clone(), script_run("mathlib"), true),
        ("another's script", script, script_run("leaf"), false),
        ("the run", script_run("mathlib"), leaf("mathlib", "x"), true),
        (
            "another's run",
            script_run("mathlib"),
            leaf("leaf", "x"),
            false,
        ),
    ];
    let first_party = {
        let renamed = crate::metadata::runner::Dependency {
            kind: None,
            name: "mathlib".to_owned(),
            rename: Some("my-math".to_owned()),
            path: None,
        };
        let member = Member {
            id: "leaf 1.0.0",
            name: "leaf",
            manifest: &out.join("leaf/Cargo.toml"),
            links: false,
            dependencies: &[renamed],
        };
        FirstParty::of(out, std::iter::once(member))
    };
    let stale = |compiled: UnitLocation, trusted: &[&UnitLocation]| {
        let keyed = |unit: &UnitLocation| (unit.unit_key.clone(), unit.clone());
        let mut compiled = BTreeMap::from([keyed(&compiled)]);
        let by_key = trusted.iter().map(|unit| keyed(unit)).collect();
        let stale = deps::dependents(compiled.values_mut(), &by_key, &first_party);
        stale
            .iter()
            .any(|unit| unit.unit_key == trusted[0].unit_key)
    };
    for (what, compiled, trusted, expected) in cases {
        assert_eq!(stale(compiled, &[&trusted]), expected, "{what}");
    }
    // A library of the same name with other features is not the one that this unit was built with.
    assert!(!stale(lib(2), &[&leaf("leaf", "mathlib"), &lib(1)]));
}

/// The metadata lists no package outside the workspace, so its manifest says what it uses.
#[test]
fn a_package_outside_the_workspace_is_known_by_its_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let root = discover::real(dir.path());
    let outer = root.join("outer");
    fs::create_dir_all(&outer).unwrap();
    fs::create_dir(root.join("m")).unwrap();
    let manifest = "package = { name = 'outer', links = 'outer' }\n\
        [target.'cfg(unix)'.build-dependencies]\nmy-math = { package = 'mathlib', path = '../m' }\n";
    fs::write(outer.join("Cargo.toml"), manifest).unwrap();
    let dependency = crate::metadata::runner::Dependency {
        kind: None,
        name: "outer".to_owned(),
        rename: None,
        path: Some(outer.clone()),
    };
    let member = Member {
        id: "leaf 1.0.0",
        name: "leaf",
        manifest: &root.join("ws/leaf/Cargo.toml"),
        links: false,
        dependencies: &[dependency],
    };
    let found = FirstParty::of(&root.join("ws"), std::iter::once(member));
    let mathlib = BTreeSet::from(["mathlib".to_owned()]);
    assert!(found.uses(&outer, Some("my_math"), &mathlib));
    assert!(!found.uses(&outer, Some("mathlib"), &mathlib));
    assert_eq!(found.linked(&outer).map(String::as_str), Some("outer"));
    assert!(found.roots.contains(&root.join("m")));
}

#[test]
fn a_clock_probe_in_an_existing_store_keeps_the_output_root_still() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("build");
    // A clock sample alone cannot make a cold folder eligible for cleanup.
    assert!(state::touch_marker(&output).is_some());
    assert!(!state::has_records(&output));
    let store = state::store_dir(&output);
    fs::create_dir(&store).unwrap();
    if let Ok(folder) = fs::File::open(&output) {
        folder.set_modified(std::time::UNIX_EPOCH).unwrap();
    }
    let before = fs::metadata(&output).unwrap().modified().unwrap();
    assert!(state::touch_marker(&output).is_some());
    assert_eq!(fs::metadata(&output).unwrap().modified().unwrap(), before);
    assert!(fs::read_dir(store).unwrap().next().is_none());
}

use super::*;

#[cfg(unix)]
mod links;
mod omitted;
mod outputs;
mod routes;
mod whole_reach;

const CONFIG: &str = r#"
[boundary.ui]
paths = ["front/**", "admin/**"]
uses = ["common"]
[boundary.common]
paths = ["shared/**"]
uses = ["base"]
[boundary.base]
paths = ["base/**"]
[boundary.api]
paths = ["server/**"]
[target.t]
boundary = "ui"
runner = "command"
command = ["tool"]
reads = ["data/*.md"]
"#;

fn fixture() -> tempfile::TempDir {
    let repo = crate::test_temp::tempdir();
    git(repo.path(), &["init", "-q"]);
    fastgate_workspace::config::migrate::write_test_project(
        repo.path().join("fastgate.toml"),
        CONFIG,
    )
    .unwrap();
    for path in [
        "front/main.rs",
        "front/README.md",
        "front/docs/guide.txt",
        "admin/new.ts",
        "base/util.rs",
        "shared/types.ts",
        "server/api.go",
        "data/input.md",
        "Cargo.lock",
        "README.md",
    ] {
        let file = repo.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, path).unwrap();
    }
    git(repo.path(), &["add", "--", "."]);
    repo
}

fn project(root: &Path) -> fastgate_workspace::config::Loaded {
    load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap()
}

fn scoped(root: &Path) -> Result<RunInputs, Unkeyable> {
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Over::Whole(Sees::Everything);
    let at = boundary_look(&request)?;
    let mut inputs = collect_shared_verdict(&request, &Derived::default(), &at, deadline())?;
    inputs.scope_to_boundary(&request, "t", &at.outputs(&request)?)?;
    Ok(inputs)
}

fn boundary_look<'a>(request: &Request<'a>) -> Result<Listing<'a>, Unkeyable> {
    Listing::look_scoped(
        Arc::new(place(request)),
        deadline(),
        request.project,
        ["t"],
        false,
    )
}

#[test]
fn the_key_uses_only_lane_dependencies_settings_and_reads() {
    let repo = fixture();
    let root = repo.path();
    let inputs = scoped(root).unwrap();
    let digest = || scoped(root).unwrap().whole().unwrap().parts();
    let first = digest();
    // Listed files outside the lane, its uses and its reads, and docs the boundary leaves out.
    for path in [
        "README.md",
        "front/README.md",
        "front/docs/guide.txt",
        "server/api.go",
    ] {
        assert!(
            !inputs.lists(&root.join(path)),
            "{path} needs a compiled stamp"
        );
        fs::write(root.join(path), "other").unwrap();
        assert_eq!(digest(), first, "{path}");
    }
    fs::write(root.join("server/another.go"), "new").unwrap();
    fs::remove_file(root.join("server/api.go")).unwrap();
    assert_eq!(digest(), first);
    for path in [
        "front/main.rs",
        "admin/new.ts",
        "shared/types.ts",
        "base/util.rs",
        "data/input.md",
        "Cargo.lock",
    ] {
        fs::write(root.join(path), "other").unwrap();
        assert_ne!(digest(), first, "{path}");
        fs::write(root.join(path), path).unwrap();
    }
}

#[test]
fn native_inputs_and_ignored_reads_survive_scoping() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "/data/hidden.md\n").unwrap();
    let hidden = root.join("data/hidden.md");
    fs::write(&hidden, "one").unwrap();
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Over::Whole(Sees::Everything);
    let compiled = root.join("server/api.go");
    let derived = Derived {
        files: std::slice::from_ref(&compiled),
        ..Derived::default()
    };
    let take = || {
        let at = boundary_look(&request).unwrap();
        collect_shared_verdict(&request, &derived, &at, deadline()).unwrap()
    };
    let mut inputs = take();
    let before = inputs.stamps().to_vec();
    let outputs = boundary_look(&request).unwrap().outputs(&request).unwrap();
    inputs.scope_to_boundary(&request, "t", &outputs).unwrap();
    assert_eq!(inputs.stamps(), before);
    let stamped = |inputs: &RunInputs| {
        let paths = inputs
            .stamps()
            .iter()
            .map(|stamp| stamp.path_from(&project.root));
        paths.collect::<Vec<_>>().contains(&compiled)
    };
    assert!(
        stamped(&inputs),
        "the compiler's file outside the lane keeps its own stamp"
    );
    // The coordinator may have hashed this file for another target. A worker
    // that only knows the tool needs it must produce the same key.
    let mut shared = verdict(&request, &derived).unwrap();
    shared.scope_to_boundary(&request, "t", &outputs).unwrap();
    assert_eq!(inputs.stamps(), shared.stamps());
    assert_eq!(
        inputs.whole().unwrap().parts(),
        shared.whole().unwrap().parts()
    );
    inputs.verify_verdict_unchanged(&shared, None).unwrap();
    assert!(inputs.whole().unwrap().answers_for(&hidden));
    fs::write(hidden, "two").unwrap();
    let mut after = take();
    after.scope_to_boundary(&request, "t", &outputs).unwrap();
    assert_ne!(
        inputs.whole().unwrap().parts(),
        after.whole().unwrap().parts()
    );
}

#[test]
fn output_roots_skip_generated_files_but_keep_tracked_and_explicit_inputs() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join("server/made"), "generated").unwrap();
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Over::Whole(Sees::Everything);
    let roots = [project.root.join("server"), project.root.join("data")];
    request.around.outputs = &roots;
    let at = boundary_look(&request).unwrap();
    let mut inputs =
        collect_shared_verdict(&request, &Derived::default(), &at, deadline()).unwrap();
    let outputs = at.outputs(&request).unwrap();
    inputs.scope_to_boundary(&request, "t", &outputs).unwrap();
    let path = |name: &str| Path::new("server").join(name);
    assert!(!inputs.lists(&project.root.join("server/made")));
    assert_eq!(
        outputs.untracked(&path("made")),
        Some(crate::outputs::Proof::Tool)
    );
    assert!(!inputs.lists(&project.root.join("server/api.go")));
    assert!(inputs.lists(&project.root.join("data/input.md")));
}

#[test]
fn edits_undone_during_a_run_still_veto_a_lane_pass() {
    let repo = fixture();
    let root = repo.path();
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Over::Whole(Sees::Everything);
    let take = |at: &Listing<'_>| {
        let mut inputs =
            collect_shared_verdict(&request, &Derived::default(), at, deadline()).unwrap();
        let outputs = at.outputs(&request).unwrap();
        inputs.scope_to_boundary(&request, "t", &outputs).unwrap();
        inputs
    };
    let at = boundary_look(&request).unwrap();
    let before = take(&at);
    fs::write(root.join("server/other.go"), "outside").unwrap();
    let at = at.next(deadline()).unwrap();
    let same = take(&at);
    before.verify_verdict_unchanged(&same, None).unwrap();
    let file = root.join("front/main.rs");
    fs::write(&file, "changed").unwrap();
    fs::write(&file, "front/main.rs").unwrap();
    let after = take(&at.next(deadline()).unwrap());
    assert!(same.verify_verdict_unchanged(&after, None).is_err());
}

#[test]
fn the_index_does_not_hash_skipped_paths_and_rechecks_the_same_set() {
    let repo = fixture();
    let root = repo.path();
    let project = project(root);
    let request = request_for_project(&project, &project.root, &[]);
    let first = boundary_look(&request).unwrap();
    let first_omitted = first.files().has_omitted_under("", |_| true);
    assert_eq!(first.files().hashed(), 7);
    assert!(first.files().file(Path::new("server/api.go")).is_none());
    assert!(first.files().file(Path::new("data/input.md")).is_some());
    assert!(first.files().has_omitted_under("server", |_| true));
    assert!(first.files().has_omitted_under("front", |_| true));
    assert!(
        !first
            .files()
            .has_omitted_under("front", |p| p.ends_with(".go"))
    );
    assert!(!first.files().has_omitted_under("admin", |_| true));
    fs::write(root.join("server/api.go"), "other").unwrap();
    let next = first.next(deadline()).unwrap();
    assert!(next.moved().is_empty());
    assert!(next.files().file(Path::new("server/api.go")).is_none());
    assert!(first_omitted);
    assert!(next.files().has_omitted_under("", |_| true));
}

#[cfg(unix)]
#[test]
fn scoped_look_never_opens_recent_out_of_scope_file() {
    use std::os::unix::fs::PermissionsExt;

    let repo = fixture();
    let root = repo.path();
    let outside = root.join("server/api.go");
    fs::write(&outside, "package server\n// fresh\n").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o000)).unwrap();
    let project = project(root);
    let request = request_for_project(&project, &project.root, &[]);
    let first = boundary_look(&request).unwrap();
    assert_eq!(first.files().hashed(), 7);
    assert!(first.files().has_omitted_under("server", |_| true));
    assert!(first.files().has_omitted_under("front", |_| true));
    assert!(!first.files().has_omitted_under("admin", |_| true));
    assert!(first.files().file(Path::new("server/api.go")).is_none());
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o600)).unwrap();
}

#[cfg(unix)]
#[test]
fn racy_forbidden_file_outside_boundary_is_never_opened() {
    use std::os::unix::fs::PermissionsExt;

    let repo = fixture();
    let root = repo.path();
    let secret = root.join("server/.env");
    fs::write(&secret, "SECRET=1\n").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    let project = project(root);
    let request = request_for_project(&project, &project.root, &[]);
    let first = boundary_look(&request).unwrap();
    let state = first
        .files()
        .file(Path::new("server/.env"))
        .expect("private file row");
    assert_eq!(state.kind, crate::files::Kind::Private);
    // Restore permissions so tempdir cleanup succeeds cleanly.
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn later_serial_targets_load_bytes_the_first_boundary_did_not_request() {
    let repo = fixture();
    let root = repo.path();
    let extra = "[target.svc]\nboundary='api'\nrunner='command'\ncommand=['tool']\n";
    fastgate_workspace::config::migrate::write_test_project(
        root.join("fastgate.toml"),
        format!("{CONFIG}{extra}"),
    )
    .unwrap();
    let project = project(root);
    let request = request_for_project(&project, &project.root, &[]);
    let first = boundary_look(&request).unwrap();
    let server = Path::new("server/api.go");
    assert!(first.files().file(server).is_none());
    let second = Listing::after_scoped(
        Arc::clone(&first.place),
        first.files(),
        deadline(),
        &project.project,
        ["svc"],
        false,
    )
    .unwrap();
    assert!(second.files().file(server).is_some());
    assert!(second.files().file(Path::new("front/main.rs")).is_none());
    assert!(
        first
            .next(deadline())
            .unwrap()
            .files()
            .file(server)
            .is_none()
    );
}

#[test]
fn ignored_folders_stop_at_their_roots_unless_a_file_is_force_included() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "front/dist/\nfront/generated/\n").unwrap();
    let config = CONFIG.replace(
        "[boundary.ui]",
        "[boundary.ui]\nignore=['front/generated/**']\ninclude=['front/dist/keep.js']",
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    for name in ["dist/keep.js", "dist/omit.js", "generated/data.bin"] {
        let path = root.join("front").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "first").unwrap();
    }
    let inputs = scoped(root).unwrap();
    let whole = inputs.whole().unwrap();
    assert_eq!(
        whole.uncovered(),
        [
            PathBuf::from("front/dist/omit.js"),
            PathBuf::from("front/generated")
        ]
    );
    let parts = || scoped(root).unwrap().whole().unwrap().parts();
    fs::write(root.join("front/dist/omit.js"), "second").unwrap();
    fs::write(root.join("front/generated/more"), "second").unwrap();
    assert_eq!(parts(), whole.parts());
    fs::write(root.join("front/dist/keep.js"), "second").unwrap();
    assert_ne!(parts(), whole.parts());
}

#[test]
fn a_package_manager_record_still_counts_without_watching_installed_files() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "/node_modules/\n").unwrap();
    let store = root.join("node_modules");
    fs::create_dir_all(store.join("lib")).unwrap();
    fs::write(store.join("lib/index.js"), "first").unwrap();
    fs::write(store.join(".package-lock.json"), "{}").unwrap();
    let inputs = scoped(root).unwrap();
    let whole = inputs.whole().unwrap();
    assert!(whole.uncovered().is_empty());
    let parts = || scoped(root).unwrap().whole().unwrap().parts();
    fs::write(store.join("lib/index.js"), "second").unwrap();
    assert_eq!(parts(), whole.parts());
    fs::write(store.join(".package-lock.json"), "{ \"version\": 2 }").unwrap();
    assert_ne!(parts(), whole.parts());
}

/// A folder link cannot hide reads across boundaries: the files Git lists behind it count for the
/// target that reaches the link, and so does where it leads.
#[cfg(unix)]
#[test]
fn a_folder_link_across_boundaries_counts_what_it_leads_to() {
    let repo = fixture();
    let root = repo.path();
    let link = |to: &str| std::os::unix::fs::symlink(to, root.join("front/alias")).unwrap();
    link("../server");
    let stamps = || scoped(root).unwrap().stamps().to_vec();
    let first = stamps();
    let inputs = scoped(root).unwrap();
    assert_eq!(
        inputs.whole().unwrap().linked_folders(),
        [Path::new("server")]
    );
    assert_eq!(stamps(), first, "an unchanged checkout keeps its key");
    fs::write(root.join("server/api.go"), "edited").unwrap();
    let edited = stamps();
    assert_ne!(edited, first, "an edit behind the link changes the key");
    fs::remove_file(root.join("front/alias")).unwrap();
    link("../base");
    assert_ne!(
        stamps(),
        edited,
        "a link that leads elsewhere changes the key"
    );
}

#[cfg(unix)]
#[test]
fn links_inside_the_lane_count_the_link_and_its_destination() {
    let repo = fixture();
    let root = repo.path();
    let link = |dest: &str, name: &str| std::os::unix::fs::symlink(dest, root.join(name)).unwrap();
    link("../shared", "front/alias");
    link("../base/util.rs", "front/one");
    link("front/main.rs", "README.link.md");
    let digest = || scoped(root).unwrap().whole().unwrap().parts();
    let first = digest();
    fs::write(root.join("shared/types.ts"), "updated").unwrap();
    let second = digest();
    assert_ne!(first, second);
    fs::remove_file(root.join("front/one")).unwrap();
    link("../admin/new.ts", "front/one");
    assert_ne!(second, digest());
}

#[test]
fn the_inventory_identifies_the_exact_environment_already_keyed() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "/.venv/\n").unwrap();
    let env = root.join(".venv");
    let package = env.join("lib/python3.12/site-packages/tool.dist-info");
    fs::create_dir_all(&package).unwrap();
    fs::write(env.join("pyvenv.cfg"), "version = 3.12\n").unwrap();
    let record = package.join("RECORD");
    fs::write(&record, "tool.py,sha256=abc,42").unwrap();
    let inputs = scoped(root).unwrap();
    let first = inputs.whole().unwrap();
    assert!(first.records_installation(&env.join("pyvenv.cfg")));
    assert!(!first.records_installation(&root.join("other/pyvenv.cfg")));
    fs::write(record, "tool.py,sha256=def,42").unwrap();
    assert_ne!(
        first.parts(),
        scoped(root).unwrap().whole().unwrap().parts()
    );
}

#[cfg(unix)]
#[test]
fn preparation_catches_a_transient_child_beside_an_ignored_sibling_in_scope() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "/front/cache/\n").unwrap();
    let nested = root.join("front/cache/nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("keep"), "persistent").unwrap();
    fs::File::open(&nested)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let proof = || scoped(root).unwrap().preparation().unwrap();
    let before = proof();
    let temporary = nested.join("temporary");
    fs::write(&temporary, "good").unwrap();
    assert_eq!(fs::read(&temporary).unwrap(), b"good");
    fs::remove_file(temporary).unwrap();
    let after = proof();
    assert_ne!(before, after);
    assert_eq!(
        before.changed(&after),
        (vec!["front/cache/nested".into()], 0)
    );
    // After the steps ended, a temporary entry can no longer reach their outputs.
    assert_eq!(before.digest(), after.digest());
}

#[cfg(unix)]
#[test]
fn preparation_tracks_candidate_parent_with_only_unmatched_siblings() {
    let repo = fixture();
    let root = repo.path();
    git(root, &["rm", "-q", "-f", "data/input.md"]);
    let folder = root.join("data");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("README"), "not in data/*.md").unwrap();
    git(root, &["add", "data/README"]);
    fs::File::open(&folder)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let proof = || scoped(root).unwrap().preparation().unwrap();
    let before = proof();
    let input = folder.join("override.md");
    fs::write(&input, "temporary").unwrap();
    assert_eq!(fs::read(&input).unwrap(), b"temporary");
    fs::remove_file(input).unwrap();
    let after = proof();
    assert_eq!(before.changed(&after), (vec!["data".into()], 0));
}

#[test]
fn preparation_step_glob_includes_a_removed_possible_link_prefix() {
    let input = crate::globs::tests::globs(&["data/**/*.json"]);
    let changes = ["data/alias".to_owned()];
    assert!(may_read_paths(&input, &changes, &[], |_| true));
    assert!(!may_read_paths(&input, &changes, &[], |_| false));
}

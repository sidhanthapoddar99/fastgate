//! Credential files: never opened, and still in the key.

use super::*;

/// A commit with a credential file that Git can vouch for by its stamp alone.
#[cfg(unix)]
fn sealed_env() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(&["a"]);
    // So the change of the permissions below is not a change to Git.
    git(&fixture.root, &["config", "core.trustctime", "false"]);
    fixture.write("app/.env", "SECRET=1");
    let env = fixture.root.join("app/.env");
    let old = SystemTime::now() - Duration::from_secs(1000);
    let file = File::options().write(true).open(&env).expect("opened");
    file.set_times(FileTimes::new().set_modified(old))
        .expect("an old time");
    git(&fixture.root, &["add", "-A"]);
    git(&fixture.root, &["commit", "-qm", "env"]);
    fs::set_permissions(&env, fs::Permissions::from_mode(0o0)).expect("sealed");
    assert!(
        fs::read(&env).is_err(),
        "the test needs a user without every right"
    );
    fixture
}

#[cfg(unix)]
#[test]
fn a_tracked_one_that_git_vouches_for_counts_by_its_blob_and_is_never_opened() {
    let fixture = sealed_env();
    let files = fixture.look();
    let env = files.file(Path::new("app/.env")).expect("tracked");
    assert_eq!(env.kind, Kind::Blob);
    assert_eq!(files.unopened(), names(&[]));
    assert_eq!(files.again(until()), Ok(()));
    let other = fixture.home.path().join("other");
    git(
        &fixture.root,
        &["worktree", "add", "-q", other.to_str().expect("text")],
    );
    let there = fixture.try_at(&other).expect("a look");
    assert_eq!(
        there.whole(),
        files.whole(),
        "another worktree shares the key"
    );
}

#[cfg(unix)]
#[test]
fn a_modified_one_counts_by_size_and_time_and_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = sealed_env();
    later();
    let files = fixture.look();
    let env = fixture.root.join("app/.env");
    fs::set_permissions(&env, fs::Permissions::from_mode(0o600)).expect("opened");
    fixture.write("app/.env", "SECRET=2");
    fs::set_permissions(&env, fs::Permissions::from_mode(0o0)).expect("sealed");
    assert_eq!(files.again(until()), changed(&["app/.env"]));
    let edited = fixture.look();
    let state = edited.file(Path::new("app/.env")).expect("tracked");
    assert_eq!(state.kind, Kind::Private);
    assert_eq!(edited.unopened(), names(&["app/.env"]));
    assert_ne!(edited.whole(), files.whole());
}

#[test]
fn git_does_not_vouch_for_a_file_it_was_told_to_take_as_unchanged() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let fixture = Fixture::new(&[".env"]);
        git(&fixture.root, &["update-index", flag, ".env"]);
        fixture.write(".env", "other");
        let files = fixture.look();
        assert_eq!(files.unopened(), names(&[".env"]), "{flag}");
    }
}

#[test]
fn an_excluded_name_lifts_those_git_does_not_vouch_for() {
    let mut fixture = Fixture::new(&["a", ".env.production", "tracked/local"]);
    let clean = fixture.look().whole();
    fixture.write("app/.env", "PORT=1");
    let files = fixture.look();
    assert_eq!(files.unopened(), names(&["app/.env"]));
    assert_ne!(files.whole(), clean);
    fixture.exclude = [".env", ".env.production", "local"].map(Into::into).into();
    let lifted = fixture.look();
    assert_eq!(
        lifted.whole(),
        clean,
        "the vouched one and the tracked one stay"
    );
    later();
    let lifted = fixture.look();
    fixture.write(".env.production", "PORT=2");
    fixture.write("new/local", "x");
    let edited = fixture.look();
    assert_eq!(edited.file(Path::new(".env.production")), None);
    assert_eq!(edited.unopened(), names(&[]));
    // An ordinary addable file remains available for a target with explicit reads.
    assert!(edited.file(Path::new("new/local")).is_some());
    assert!(lifted.file(Path::new("tracked/local")).is_some());
}

#[cfg(unix)]
#[test]
fn a_link_to_one_does_not_open_it() {
    let fixture = sealed_env();
    link("app/.env", fixture.root.join("settings"));
    let files = fixture.look();
    assert_eq!(files.unopened(), names(&["settings"]));
}

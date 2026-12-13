//! What moves the key, and what does not.

use super::*;

#[test]
fn an_edit_that_was_undone_still_counts() {
    let fixture = Fixture::new(&["a", "b"]);
    later();
    let files = fixture.look();
    sleep(Duration::from_millis(10));
    // On Unix the write time is put back too.
    if cfg!(unix) {
        fixture.swap("a", "x");
        fixture.swap("a", "a");
    } else {
        fixture.write("a", "a");
    }
    assert_eq!(files.again(until()), changed(&["a"]));
    assert_eq!(fixture.look().whole(), files.whole(), "the content is back");
}

#[cfg(unix)]
#[test]
fn new_content_under_an_old_size_and_time_is_read_and_named() {
    let fixture = Fixture::new(&["a", "b"]);
    later();
    let files = fixture.look();
    let ran = SystemTime::now()..SystemTime::now();
    fixture.swap("a", "x");
    assert_eq!(files.again(until()), changed(&["a"]));
    let now = fixture.look();
    assert_eq!(now.hashed(), 1);
    assert_ne!(now.whole(), files.whole());
    assert!(now.changed_with_old_time(&ran).contains(&"a".into()));
    // Only the index can tell, when the tool ran long before.
    let long_ago = SystemTime::UNIX_EPOCH..SystemTime::UNIX_EPOCH;
    assert_eq!(now.changed_with_old_time(&long_ago), names(&["a"]));
}

#[test]
fn a_second_write_in_the_same_second_is_named_and_a_later_one_is_not() {
    let fixture = Fixture::new(&["a"]);
    let files = fixture.look();
    let at = |secs: i64| {
        let written = fs::metadata(fixture.root.join("a")).and_then(|meta| meta.modified());
        let written = written.expect("a time");
        match secs {
            0.. => written + Duration::from_secs(secs.unsigned_abs()),
            _ => written - Duration::from_secs(secs.unsigned_abs()),
        }
    };
    assert_eq!(files.changed_with_old_time(&(at(0)..at(0))), names(&["a"]));
    // The tool ended before the second of the write, so its record has an older time.
    assert_eq!(files.changed_with_old_time(&(at(-9)..at(-5))), names(&[]));
    // Nothing was written since the tool began.
    assert_eq!(files.changed_with_old_time(&(at(9)..at(9))), names(&[]));
}

#[test]
fn a_new_file_that_is_gone_again_is_named() {
    let fixture = Fixture::new(&["a"]);
    fixture.write("new", "x");
    later();
    let files = fixture.look();
    fs::remove_file(fixture.root.join("new")).expect("removed");
    assert_eq!(files.again(until()), changed(&["new"]));
}

#[test]
fn a_renamed_file_is_two_changes() {
    let fixture = Fixture::new(&["a", "b"]);
    later();
    let files = fixture.look();
    fs::rename(fixture.root.join("a"), fixture.root.join("c")).expect("renamed");
    assert_eq!(files.again(until()), changed(&["a", "c"]));
    let now = fixture.look();
    assert_ne!(now.whole(), files.whole());
    assert_eq!(
        now.file(Path::new("a")).expect("tracked").kind,
        Kind::Absent
    );
    assert_eq!(now.whole(), fixture.afresh().whole());
}

#[test]
fn a_deleted_file_is_like_one_that_was_never_there() {
    let fixture = Fixture::new(&["a", "src/b"]);
    later();
    let files = fixture.look();
    let before = SystemTime::now() - Duration::from_secs(5);
    fs::remove_dir_all(fixture.root.join("src")).expect("deleted");
    assert_eq!(files.again(until()), changed(&["src/b"]));
    let gone = fixture.look();
    assert_ne!(gone.whole(), files.whole());
    assert!(gone.changed_since(before).contains(&"src/b".into()));
    git(&fixture.root, &["commit", "-qam", "gone"]);
    let committed = fixture.look();
    assert_eq!(committed.whole(), gone.whole());
    assert_eq!(committed.file(Path::new("src/b")), None);
}

#[cfg(unix)]
#[test]
fn the_executable_bit_counts_and_other_permissions_do_not() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(&["a"]);
    let set = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(fixture.root.join("a"), mode).expect("set");
        fixture.look().whole()
    };
    let plain = set(0o644);
    assert_eq!(set(0o600), plain);
    assert_ne!(set(0o755), plain);
}

#[test]
fn a_link_counts_by_its_text_and_by_the_file_behind_it() {
    let fixture = Fixture::new(&["a", "b"]);
    let outside = fixture.home.path().join("outside");
    fs::write(&outside, "one").expect("written");
    link("a", fixture.root.join("inner"));
    link(&outside, fixture.root.join("outer"));
    later();
    let files = fixture.look();
    sleep(Duration::from_millis(10));
    fs::write(&outside, "two").expect("written");
    assert_eq!(files.again(until()), changed(&["outer"]));
    let edited = fixture.look();
    assert_ne!(edited.whole(), files.whole());
    let same = fixture.root.join("inner");
    fs::remove_file(&same).expect("removed");
    fixture.write("c", "a");
    link("c", same);
    assert_eq!(edited.again(until()), changed(&["c", "inner"]));
    let minus = BTreeSet::from(["c".into()]);
    let moved = fixture.look().digest_without(&minus);
    assert_ne!(moved, edited.digest_without(&minus), "the text counts");
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_outside_the_checkout_gives_no_key() {
    let fixture = Fixture::new(&["a", "src/b"]);
    link("src", fixture.root.join("inside"));
    link("circle", fixture.root.join("circle"));
    link("/dev/null", fixture.root.join("device"));
    fixture.look();
    link(fixture.home.path(), fixture.root.join("away"));
    let why = fixture.refusal();
    assert_eq!(why, "`away` is a link to a folder outside the checkout");
}

#[test]
fn two_worktrees_with_one_tree_have_one_digest() {
    let fixture = Fixture::new(&["a", "src/b", ".env.production"]);
    let other = fixture.home.path().join("other");
    let path = other.to_str().expect("text");
    git(&fixture.root, &["worktree", "add", "-q", path]);
    let here = fixture.look();
    let there = fixture.try_at(&other).expect("a look");
    assert_eq!(here.whole(), there.whole());
    fs::write(other.join("a"), "other").expect("written");
    let there = fixture.try_at(&other).expect("a look");
    assert_ne!(here.whole(), there.whole());
    let keep = |path: &Path| path != Path::new("a");
    assert_eq!(here.digest(&keep), there.digest(&keep));
}

#[test]
fn a_project_in_a_folder_sees_the_files_above_it() {
    let fixture = Fixture::new(&["app/main", "shared/data"]);
    let app = fixture.root.join("app");
    later();
    let files = fixture.try_at(&app).expect("a look");
    let above = files.file(Path::new("shared/data")).expect("listed");
    assert_eq!(above.kind, Kind::File);
    fixture.write("shared/new", "x");
    assert_eq!(files.again(until()), changed(&["shared/new"]));
}

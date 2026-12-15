//! What stands at one path, for the records of what a test opened.

use super::*;

impl Fixture {
    fn at(&self, path: &str) -> State {
        self.look()
            .path_state(&self.root.join(path))
            .expect("a state")
    }

    fn names(&self, path: &str) -> State {
        self.look()
            .names_state(&self.root.join(path))
            .expect("a state")
    }
}

#[test]
fn a_listed_file_counts_by_its_content_and_any_other_by_its_revision() {
    let fixture = Fixture::new(&["a", ".gitignore"]);
    fixture.write(".gitignore", "made");
    fixture.write("made", "x");
    let (listed, ignored) = (fixture.at("a"), fixture.at("made"));
    sleep(Duration::from_millis(10));
    fixture.write("a", "a");
    fixture.write("made", "x");
    assert_eq!(fixture.at("a").text, listed.text, "the same bytes");
    assert_ne!(fixture.at("made").text, ignored.text);
    fixture.write("a", "b");
    assert_ne!(fixture.at("a").text, listed.text);
}

#[test]
fn a_file_that_changed_after_the_look_shows_its_new_content() {
    let fixture = Fixture::new(&["a"]);
    later();
    let files = fixture.look();
    let before = files.path_state(&fixture.root.join("a")).expect("a state");
    fixture.swap("a", "b");
    let after = files.path_state(&fixture.root.join("a")).expect("a state");
    assert_ne!(after.text, before.text);
}

#[test]
fn a_file_a_folder_and_nothing_are_three_states() {
    let fixture = Fixture::new(&["a"]);
    let file = fixture.at("a");
    fs::remove_file(fixture.root.join("a")).expect("removed");
    let gone = fixture.at("a");
    fs::create_dir(fixture.root.join("a")).expect("a folder");
    let folder = fixture.at("a");
    assert!(gone.is_missing() && !folder.is_missing() && !file.is_missing());
    assert_ne!(file.text, folder.text);
    assert!(fixture.at("none/below").is_missing());
}

#[test]
fn a_folder_lists_its_names_and_not_what_they_hold() {
    let fixture = Fixture::new(&["d/a", "d/b"]);
    let names = fixture.names("d");
    fixture.write("d/a", "other");
    assert_eq!(fixture.names("d").text, names.text);
    fixture.write("d/c", "");
    assert_ne!(fixture.names("d").text, names.text);
    fs::remove_file(fixture.root.join("d/c")).expect("removed");
    assert_eq!(fixture.names("d").text, names.text);
    fs::remove_file(fixture.root.join("d/b")).expect("removed");
    fs::create_dir(fixture.root.join("d/b")).expect("a folder");
    assert_ne!(fixture.names("d").text, names.text, "another kind");
    assert!(fixture.names("none").is_missing());
}

#[test]
fn a_link_counts_by_its_text_and_by_the_file_behind_it() {
    let fixture = Fixture::new(&["a", "b"]);
    link("a", fixture.root.join("l"));
    let first = fixture.at("l");
    assert_eq!(fixture.at("l").text, first.text);
    sleep(Duration::from_millis(10));
    fixture.write("a", "other");
    assert_ne!(fixture.at("l").text, first.text);
    fs::remove_file(fixture.root.join("l")).expect("removed");
    link("b", fixture.root.join("l"));
    assert_ne!(fixture.at("l").text, first.text);
}

#[cfg(unix)]
#[test]
fn a_credential_file_is_never_opened() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(&["a", ".env"]);
    let env = fixture.root.join(".env");
    fs::set_permissions(&env, fs::Permissions::from_mode(0o0)).expect("sealed");
    let state = fixture.at(".env");
    assert!(state.text.starts_with('r'), "{state:?}");
}

#[test]
fn a_state_held_at_a_start_only_when_its_last_change_is_older() {
    let fixture = Fixture::new(&["a"]);
    let before = SystemTime::now() - Duration::from_secs(1);
    let state = fixture.at("a");
    assert!(!state.held_at(before));
    assert!(state.held_at(SystemTime::now() + Duration::from_secs(1)));
    assert!(fixture.at("none").held_at(before), "nothing has no time");
    assert!(!fixture.names(".").held_at(before));
}

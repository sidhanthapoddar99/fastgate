//! Folders and files that the user who runs the tests may not open.

use super::ignored::{all, ignored, ignoring, of};
use super::*;
use crate::files::ignored::Wanted;
use crate::globs::tests::globs;
use std::os::unix::fs::PermissionsExt;

/// Whoever runs the tests may not look into such a folder, such as one that a container keeps its
/// data in, so it hides nothing from the key. Its files join the key once they can be read. Where
/// the config names the folder, it says that something reads it.
#[test]
fn a_folder_shut_to_this_user_counts_by_itself_unless_the_config_names_it() {
    let fixture = ignoring("data\n");
    fixture.write("data/kept/version", "19");
    fixture.write("data/local", "one");
    let kept = fixture.root.join("data/kept");
    let mode = |mode| fs::set_permissions(&kept, fs::Permissions::from_mode(mode)).expect("a mode");
    let every = || {
        let files = fixture.look();
        let entries = files.ignored_entries(until()).expect("entries");
        files.every_ignored(&entries, until())
    };
    let open = (ignored(&fixture, &all()).files(), every());
    mode(0o0);
    assert!(
        fs::read_dir(&kept).is_err(),
        "the test needs a user without every right"
    );
    let shut = (ignored(&fixture, &all()).files(), every());
    assert!(shut.1.is_ok(), "{shut:?}");
    assert_ne!(shut, open, "what it holds counts only while it can be read");
    assert_eq!((ignored(&fixture, &all()).files(), every()), shut);
    fixture.write("data/local", "two");
    assert_ne!(ignored(&fixture, &all()).files(), shut.0, "the rest counts");

    let naming = |glob: &str| Wanted {
        reads: globs(&[glob]),
        ..all()
    };
    let look = |glob: &str| of(&fixture.look(), &naming(glob)).map(|found| found.files());
    assert!(look("data/**").is_ok(), "a glob over the folder above");
    let why = look("data/kept/*").expect_err("named").0;
    assert!(why.contains("`data/kept` could not be read"), "{why}");

    // A file in it opens for anybody who knows its name.
    mode(0o100);
    let why = of(&fixture.look(), &all()).err().expect("enterable").0;
    assert!(why.contains("`data/kept` could not be read"), "{why}");
    assert!(every().is_err());
    mode(0o700);
    assert_eq!(fs::read_dir(&kept).expect("listed").count(), 1);
}

/// It counts by its size and time, as a file that fastgate never opens does.
#[test]
fn a_file_shut_to_this_user_counts_without_its_bytes() {
    let fixture = ignoring("data\n");
    fixture.write("data/dump", "one");
    let dump = fixture.root.join("data/dump");
    let mode = |mode| fs::set_permissions(&dump, fs::Permissions::from_mode(mode)).expect("a mode");
    let files = || ignored(&fixture, &all()).files();
    let open = files();
    mode(0o0);
    assert!(
        fs::read(&dump).is_err(),
        "the test needs a user without every right"
    );
    let shut = files();
    assert_ne!(shut, open);
    assert_eq!(files(), shut);
    mode(0o600);
    assert_eq!(files(), open, "the same bytes");
    fixture.write("data/dump", "three");
    mode(0o0);
    assert_ne!(files(), shut, "another size");
}

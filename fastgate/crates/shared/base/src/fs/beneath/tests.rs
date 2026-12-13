use super::Beneath;
use crate::fs::link::symlink;
use std::path::Path;

fn pinned() -> (tempfile::TempDir, tempfile::TempDir, Beneath) {
    let root = tempfile::tempdir().expect("root");
    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(root.path().join("file.spec"), "").expect("file");
    std::fs::create_dir(root.path().join("folder")).expect("folder");
    std::fs::write(root.path().join("folder").join("inner.spec"), "").expect("inner");
    std::fs::write(outside.path().join("target.spec"), "").expect("target");
    let beneath = Beneath::open(root.path()).expect("pin");
    (root, outside, beneath)
}

#[test]
fn a_regular_file_is_known_an_absent_name_is_none_and_a_folder_is_not_regular() {
    let (_root, _outside, beneath) = pinned();
    assert_eq!(beneath.regular(Path::new("file.spec")).unwrap(), Some(true));
    assert_eq!(
        beneath
            .regular(&Path::new("folder").join("inner.spec"))
            .unwrap(),
        Some(true)
    );
    assert_eq!(beneath.regular(Path::new("missing.spec")).unwrap(), None);
    assert_eq!(beneath.regular(Path::new("folder")).unwrap(), Some(false));
    let inner = Path::new("folder").join("inner.spec");
    assert!(beneath.open_regular(&inner).is_ok());
    for refused in ["missing.spec", "folder"] {
        assert!(beneath.open_regular(Path::new(refused)).is_err());
    }
}

/// Each platform refuses a link at the last name its own way: Linux with an error, macOS and
/// Windows by calling the link no regular file. None of them may say yes through it.
#[test]
fn a_link_at_the_last_name_is_never_taken_for_the_file_it_points_at() {
    let (root, outside, beneath) = pinned();
    symlink(
        &outside.path().join("target.spec"),
        &root.path().join("outside.spec"),
    )
    .expect("link");
    symlink(
        &root.path().join("file.spec"),
        &root.path().join("inside.spec"),
    )
    .expect("link");
    for name in ["outside.spec", "inside.spec"] {
        let seen = beneath.regular(Path::new(name));
        assert!(
            !matches!(seen, Ok(Some(true))),
            "{name} is a link, not a regular file: {seen:?}"
        );
        assert!(beneath.open_regular(Path::new(name)).is_err(), "{name}");
    }
}

#[test]
fn a_link_on_the_way_to_the_last_name_is_never_followed() {
    let (root, outside, beneath) = pinned();
    symlink(outside.path(), &root.path().join("away")).expect("link");
    symlink(&root.path().join("folder"), &root.path().join("near")).expect("link");
    for path in [
        Path::new("away").join("target.spec"),
        Path::new("near").join("inner.spec"),
    ] {
        let seen = beneath.regular(&path);
        assert!(
            !matches!(seen, Ok(Some(true))),
            "{} passes through a link: {seen:?}",
            path.display()
        );
        assert!(beneath.open_regular(&path).is_err(), "{}", path.display());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_refuses_a_path_that_climbs_out_of_the_folder() {
    let (_root, outside, beneath) = pinned();
    let name = outside.path().file_name().expect("name");
    let climb = Path::new("..").join(name).join("target.spec");
    assert!(beneath.regular(&climb).is_err());
    assert!(beneath.open_regular(&climb).is_err());
}

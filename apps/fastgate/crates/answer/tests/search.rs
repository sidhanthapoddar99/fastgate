use crate::common::{Tree, found};
use fastgate_answer::{End, Kind, LastLink};
use rustix::io::Errno;
use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::Path,
};

/// A tree with a file `x` and a folder `d` that can be read but not searched, and links to `d/.`
/// and `d/`. The mode is put back when the tree is dropped, so the folder can be removed.
struct Unsearchable(Tree);

impl Unsearchable {
    fn new() -> Self {
        let tree = Tree::new();
        tree.write("x", b"x");
        tree.mkdir("d");
        tree.link("to-dot", "d/.");
        tree.link("to-slash", "d/");
        fs::set_permissions(tree.path("d"), Permissions::from_mode(0o644)).unwrap();
        Self(tree)
    }
}

impl Drop for Unsearchable {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.0.path("d"), Permissions::from_mode(0o755));
    }
}

/// The kernel checks search permission on a folder before it looks up any name in it, `.` and
/// `..` included, in a link's target too.
#[test]
fn dot_and_dot_dot_need_search_permission_on_their_folder_as_in_the_kernel() {
    let Unsearchable(tree) = &Unsearchable::new();
    for (path, label) in [("d/../x", "d/.."), ("d/.", "d/."), ("to-dot", "d/.")] {
        let kernel = fs::metadata(tree.path(path)).map_err(|error| error.raw_os_error());
        assert_eq!(
            kernel.err(),
            Some(Some(Errno::ACCESS.raw_os_error())),
            "the kernel must refuse {path}; this test needs an account without CAP_DAC_OVERRIDE"
        );
        let resolution = tree.root.resolve(Path::new(path), LastLink::Follow);
        let errno = Errno::ACCESS;
        let label = label.into();
        assert_eq!(resolution.end, End::Missing { label, errno }, "{path}");
    }
}

/// A trailing slash only says the object is a folder, so the kernel asks no search permission.
#[test]
fn a_trailing_slash_needs_no_search_permission_as_in_the_kernel() {
    let Unsearchable(tree) = &Unsearchable::new();
    for path in ["d/", "to-slash"] {
        assert!(
            fs::metadata(tree.path(path)).is_ok(),
            "the kernel finds {path}"
        );
        let slash = tree.root.resolve(Path::new(path), LastLink::Follow);
        assert_eq!(
            found(&slash.end),
            (Path::new("d"), Kind::Directory),
            "{path}"
        );
    }
}

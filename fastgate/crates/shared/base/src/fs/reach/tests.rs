//! The walk's rule, checked beneath a temp folder that stands in for `/`, with the test's own user
//! standing in for root: no test can make a folder that root owns.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

fn owned_by_me(folder: &Stat) -> bool {
    folder.st_uid == rustix::process::getuid().as_raw() && only_its_owner_writes(folder)
}

/// A root folder only its owner writes, holding `real/f` and a folder `sys` like it.
struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let root = std::fs::canonicalize(dir.path()).expect("resolved temp");
        let tree = Self { _dir: dir, root };
        tree.folder("", 0o755);
        tree.folder("real", 0o755);
        tree.folder("sys", 0o755);
        std::fs::write(tree.root.join("real/f"), "x").expect("file");
        tree
    }

    /// Makes the folder `relative` with `mode`, and says the case's premise holds.
    fn folder(&self, relative: &str, mode: u32) {
        let folder = self.root.join(relative);
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).expect("mode");
        let stat = rustix::fs::stat(&folder).expect("stat");
        assert_eq!(owned_by_me(&stat), mode & 0o022 == 0, "{relative}");
    }

    fn link(&self, relative: &str, target: &str) {
        symlink(target, self.root.join(relative)).expect("link");
    }

    fn reach(&self, relative: &str) -> io::Result<Reached> {
        let flags = FOLDER | OFlags::CLOEXEC;
        let root = rustix::fs::open(&self.root, flags, Mode::empty()).expect("root");
        walk(root, &self.root, relative.as_bytes(), owned_by_me)
    }

    fn read(&self, relative: &str) -> io::Result<String> {
        io::read_to_string(self.reach(relative)?.read()?)
    }
}

#[test]
fn a_link_whose_folders_only_their_owner_writes_is_followed() {
    let tree = Tree::new();
    tree.link("sys/abs", "/real");
    tree.link("sys/rel", "../real");
    for path in [
        "sys/abs/f",
        "sys/rel/f",
        "sys/abs/../real/f",
        "../../real/f",
    ] {
        assert_eq!(tree.read(path).expect(path), "x", "{path}");
    }
    let reached = tree.reach("sys/abs/f").expect("reached");
    assert_eq!(reached.folder_path, tree.root.join("real"));
    assert_eq!(reached.name, "f");
}

#[test]
fn a_link_below_a_folder_others_may_write_is_refused() {
    let tree = Tree::new();
    tree.folder("open", 0o777);
    tree.folder("open/sub", 0o755);
    tree.link("open/sub/link", "/real");
    tree.link("open/link", "/real");
    assert!(tree.read("open/sub/link/f").is_err());
    assert!(tree.read("open/link/f").is_err());
}

#[test]
fn a_link_that_leads_to_a_private_path_is_refused() {
    let tree = Tree::new();
    tree.folder(".cswap", 0o755);
    std::fs::write(tree.root.join(".cswap/key"), "secret").expect("file");
    tree.link("sys/keys", "/.cswap");
    let refused = tree.reach("sys/keys/key").err().expect("refused");
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn a_trailing_dot_or_slash_asks_for_a_folder() {
    let tree = Tree::new();
    assert!(tree.reach("real/f/.").is_err());
    assert!(tree.reach("real/f/").is_err());
    for path in ["real/.", "real/", "real/.."] {
        let entry = tree.reach(path).and_then(|reached| reached.metadata());
        assert!(
            entry.expect(path).is_some_and(|entry| entry.is_dir()),
            "{path}"
        );
    }
}

#[test]
fn a_missing_folder_on_the_way_reaches_as_absent() {
    let tree = Tree::new();
    let reached = tree.reach("none/f").expect("reached");
    assert!(reached.missing);
    assert_eq!(reached.name, "none");
    assert!(reached.metadata().expect("absent").is_none());
    assert!(reached.absent().expect("absent"));
    let last = tree.reach("real/none").expect("reached");
    assert!(!last.missing && last.absent().expect("absent"));
    assert!(
        !tree
            .reach("real/f")
            .expect("reached")
            .absent()
            .expect("there")
    );
}

#[test]
fn a_link_loop_stops() {
    let tree = Tree::new();
    tree.link("sys/loop", "loop");
    assert!(tree.reach("sys/loop/f").is_err());
}

#[test]
fn the_last_part_is_never_followed() {
    let tree = Tree::new();
    tree.link("sys/f", "/real/f");
    assert!(tree.read("sys/f").is_err());
    let entry = tree.reach("sys/f").and_then(|reached| reached.metadata());
    assert!(!entry.is_ok_and(|entry| entry.is_some_and(|entry| entry.is_file())));
}

/// Set in the child that runs [`a_deep_path_is_reached_under_a_low_descriptor_limit`] again.
const UNDER_A_LOW_LIMIT: &str = "FG_REACH_UNDER_A_LOW_LIMIT";

/// A path deeper than the process may hold handles is still reached, because the walk keeps the
/// root and the folder reached, never one handle per folder. The case runs again in a child whose
/// limit is 64 descriptors, so the limit binds no other test.
#[test]
fn a_deep_path_is_reached_under_a_low_descriptor_limit() {
    if std::env::var_os(UNDER_A_LOW_LIMIT).is_none() {
        let name = "fs::reach::tests::a_deep_path_is_reached_under_a_low_descriptor_limit";
        let output = std::process::Command::new("sh")
            .args([
                "-c",
                r#"ulimit -n 64 && exec "$0" --exact "$1" --test-threads 1"#,
            ])
            .arg(std::env::current_exe().expect("this test"))
            .arg(name)
            .env(UNDER_A_LOW_LIMIT, "1")
            .output()
            .expect("the case under a low limit");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        assert!(
            said.contains("1 passed"),
            "the case ran in the child: {said}"
        );
        return;
    }
    let tree = Tree::new();
    let deep = ["d"; 100].join("/");
    std::fs::create_dir_all(tree.root.join(&deep)).expect("deep folders");
    std::fs::write(tree.root.join(&deep).join("f"), "x").expect("file");
    assert_eq!(tree.read(&format!("{deep}/f")).expect("a deep file"), "x");
    let back = format!("{deep}/{}real/f", "../".repeat(100));
    assert_eq!(tree.read(&back).expect("back up to the root"), "x");
}

/// A folder its user may search but not list is walked, as the kernel walks it: a file below it
/// is found and a missing one is absent.
#[test]
fn a_folder_that_may_be_searched_but_not_listed_is_walked() {
    let tree = Tree::new();
    tree.folder("search", 0o755);
    std::fs::write(tree.root.join("search/f"), "x").expect("file");
    tree.folder("search", 0o311);
    let found = tree
        .reach("search/f")
        .and_then(|reached| reached.metadata());
    let missing = tree.reach("search/none/f").map(|reached| reached.missing);
    tree.folder("search", 0o755);
    assert!(found.expect("found").is_some_and(|entry| entry.is_file()));
    assert!(missing.expect("absent"));
}

use super::*;
use fastgate_answer::Coarse;
use fastgate_tree::{Ask, Root, ShapeBuilder};
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn fixture() -> TempDir {
    let runtime = PathBuf::from(std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime"));
    fs::create_dir_all(&runtime).unwrap();
    tempfile::Builder::new()
        .prefix("enrol-")
        .tempdir_in(runtime)
        .unwrap()
}

fn shape(root: Root, path: &[u8], ask: Ask) -> Shape {
    let mut builder = ShapeBuilder::new();
    builder.ask(&Label::new(root, path).unwrap(), ask).unwrap();
    builder.finish().unwrap()
}

#[test]
fn candidates_changed_tracked_and_launch_paths_are_rebased_and_unioned() {
    let fixture = fixture();
    let checkout = fixture.path().join("checkout");
    let tool = fixture.path().join("tool");
    fs::create_dir(&checkout).unwrap();
    fs::create_dir(&tool).unwrap();
    let roots = Roots::new(&checkout)
        .unwrap()
        .with_tool("compiler", &tool)
        .unwrap();
    let candidate = shape(Root::tool("compiler").unwrap(), b"bin/rustc", Ask::EXEC);
    let forbidden = shape(Root::Checkout, b"nested/.env", Ask::READ);
    let paths = enrol(
        &roots,
        Enrolment {
            candidates: &[&candidate, &forbidden],
            changed: &["src/lib.rs".into(), "removed".into()],
            launch: &[tool.join("loader")],
            tracked: &["src/lib.rs".into(), "other".into()],
            ..Enrolment::default()
        },
    )
    .unwrap();
    let local = ["", "nested", "src/lib.rs", "other", "removed"].map(|name| checkout.join(name));
    let tools = ["", "loader", "bin", "bin/rustc"].map(|name| tool.join(name));
    assert_eq!(paths, local.into_iter().chain(tools).collect());
}

#[test]
fn only_ignored_directories_entered_by_shapes_are_enumerated_without_following_links() {
    let fixture = fixture();
    let checkout = fixture.path();
    let entered = checkout.join("ignored");
    let skipped = checkout.join("not-entered");
    fs::create_dir_all(entered.join("deep")).unwrap();
    fs::create_dir(&skipped).unwrap();
    fs::write(entered.join("deep/input"), "enrol this").unwrap();
    fs::write(skipped.join("other"), "do not enrol").unwrap();
    symlink(&skipped, entered.join("shortcut")).unwrap();
    let root = Pinned::pin(&entered).unwrap();
    settle(&root, Path::new(""));
    settle(&root, Path::new("deep"));
    let archived = shape(Root::Checkout, b"ignored", Ask::LIST);
    let roots = Roots::new(checkout).unwrap();
    let paths = enrol(
        &roots,
        Enrolment {
            stored_shapes: &[&archived],
            ignored_dirs: &["ignored/".into(), "not-entered/".into()],
            ..Enrolment::default()
        },
    )
    .unwrap();
    assert_eq!(
        paths,
        BTreeSet::from([entered.join("deep/input"), entered.join("shortcut")])
    );
}

#[test]
fn host_enrolment_keeps_only_permitted_exact_candidate_asks() {
    let fixture = fixture();
    let roots = Roots::new(fixture.path()).unwrap();
    let allowed = b"proc/sys/vm/overcommit_memory";
    let denied = b"proc/self/status";
    let allowed_shape = shape(Root::Host, allowed, Ask::READ);
    let denied_shape = shape(Root::Host, denied, Ask::READ);
    let before = enrol_reads(
        &roots,
        Enrolment {
            candidates: &[&allowed_shape, &denied_shape],
            ..Enrolment::default()
        },
        &mut Memo::new(),
        &fastgate_answer::NoLease,
    )
    .unwrap();
    let label = Label::new(Root::Host, allowed).unwrap();
    assert!(before.value(&label, Ask::READ).is_some());
    assert!(before.value(&label, Ask::EXISTS).is_none());
    let label = Label::new(Root::Host, denied).unwrap();
    assert!(before.value(&label, Ask::READ).is_none());
}

fn settle(root: &Pinned, label: &Path) {
    let stamp = root.stat(label).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !stamp.settled(Coarse::now()) {
        assert!(
            Instant::now() < deadline,
            "{} should settle",
            root.path().join(label).display()
        );
        std::thread::yield_now();
    }
}

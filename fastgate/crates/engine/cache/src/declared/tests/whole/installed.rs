//! An installed package folder keeps its stamp across the steps, which can make and remove a
//! module in it, and counts by its entries at the handoff, where a program that imported the
//! package may since have written its bytecode cache inside.

use super::*;
use crate::files::preparation::MOST_ENTRIES;

const SITE: &str = "app/.venv/lib/python3.14/site-packages";
const PACKAGE: &str = "app/.venv/lib/python3.14/site-packages/pkg";

fn venv() -> Checkout {
    let c = Checkout::new("");
    c.write(".gitignore", "/app/.venv/\n");
    c.write(
        "app/.venv/pyvenv.cfg",
        "include-system-site-packages = false\n",
    );
    c.write(&format!("{PACKAGE}/__init__.py"), "VALUE = 1\n");
    c.write(
        &format!("{SITE}/pkg-1.0.dist-info/METADATA"),
        "Name: pkg\nVersion: 1.0\n",
    );
    c.write(
        &format!("{SITE}/pkg-1.0.dist-info/RECORD"),
        "pkg/__init__.py,,\n",
    );
    c
}

fn proof(c: &Checkout) -> Preparation {
    c.inputs(Sees::Everything, &[])
        .unwrap()
        .preparation()
        .unwrap()
}

/// Whether a consumer that looks at `after` takes the steps the coordinator proved at `before`.
fn handed_on(before: &Preparation, after: &Preparation) -> bool {
    let mut remaining = usize::MAX;
    let index = before.worker_details(&mut remaining).unwrap();
    let same = before.digest() == after.digest();
    assert_eq!(same, after.worker_changes(&index) == (Vec::new(), 0));
    same
}

fn bytecode(c: &Checkout) {
    c.write(
        &format!("{PACKAGE}/__pycache__/__init__.cpython-314.pyc"),
        "bytecode",
    );
}

#[test]
fn a_module_made_and_removed_during_the_steps_moves_its_package_across_them() {
    let c = venv();
    let before = proof(&c);
    let module = c.dir.path().join(PACKAGE).join("override.py");
    fs::write(&module, "VALUE = 2\n").unwrap();
    fs::remove_file(&module).unwrap();
    let after = proof(&c);
    assert_ne!(before, after);
    assert_eq!(before.changed(&after), (vec![PathBuf::from(PACKAGE)], 0));
}

#[test]
fn a_bytecode_cache_moves_its_package_across_the_steps_but_not_at_the_handoff() {
    let c = venv();
    let before = proof(&c);
    bytecode(&c);
    let after = proof(&c);
    // The steps' own check makes them run once more; a later look then matches.
    assert_ne!(before, after);
    assert!(handed_on(&before, &after));
}

#[test]
fn a_package_entry_named_like_a_cache_still_counts_at_the_handoff() {
    for entry in [
        "coverage/__init__.py",
        "coverage",
        "__pycache__",
        ".coverage",
    ] {
        let c = venv();
        let before = proof(&c);
        c.write(&format!("{PACKAGE}/{entry}"), "data");
        assert!(!handed_on(&before, &proof(&c)), "{entry}");
    }
}

#[test]
fn a_package_folder_with_more_entries_than_are_listed_keeps_its_stamp_at_the_handoff() {
    let c = venv();
    let folder = c.dir.path().join(PACKAGE);
    for n in 0..MOST_ENTRIES {
        fs::write(folder.join(format!("m{n}.py")), "").unwrap();
    }
    let before = proof(&c);
    bytecode(&c);
    assert!(!handed_on(&before, &proof(&c)));
}

/// Changes inside an installed package that neither its entries nor its stamp before them show.
/// They stop no consumer today.
#[test]
fn changes_an_installed_package_does_not_show_at_the_handoff() {
    // A rewrite of the same size whose last write is set back.
    let c = venv();
    let init = c.dir.path().join(PACKAGE).join("__init__.py");
    let written = fs::metadata(&init).unwrap().modified().unwrap();
    let before = proof(&c);
    fs::write(&init, "VALUE = 2\n").unwrap();
    let file = fs::File::options().write(true).open(&init).unwrap();
    file.set_modified(written).unwrap();
    assert!(handed_on(&before, &proof(&c)), "a same-size rewrite");
    // A module added to a subpackage.
    let c = venv();
    c.write(&format!("{PACKAGE}/sub/__init__.py"), "");
    let before = proof(&c);
    c.write(&format!("{PACKAGE}/sub/extra.py"), "X = 1\n");
    assert!(handed_on(&before, &proof(&c)), "a module in a subpackage");
}

#[cfg(unix)]
#[test]
fn a_change_behind_a_link_in_an_installed_package_does_not_show_at_the_handoff() {
    let c = venv();
    c.write("app/.venv/shared.txt", "one");
    let shared = c.dir.path().join("app/.venv/shared.txt");
    std::os::unix::fs::symlink(&shared, c.dir.path().join(PACKAGE).join("data")).unwrap();
    let before = proof(&c);
    fs::write(&shared, "a longer text").unwrap();
    assert!(handed_on(&before, &proof(&c)));
}

#[test]
fn a_changed_ignored_path_is_picked_among_those_kept() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let since = (now.as_secs().cast_signed(), i64::from(now.subsec_nanos()));
    let c = venv();
    let inputs = c.inputs(Sees::Everything, &[]).unwrap();
    let whole = inputs.whole().unwrap();
    assert_eq!(
        whole.ignored_since(since, |_| true),
        Some(PathBuf::from(PACKAGE))
    );
    // A path the caller may not show hides no other that changed.
    let other = whole.ignored_since(since, |path| path != Path::new(PACKAGE));
    assert!(other.is_some_and(|path| path != Path::new(PACKAGE)));
}

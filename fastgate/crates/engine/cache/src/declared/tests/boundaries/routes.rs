//! A walk enters an ignored folder for a boundary's include only where the include could match.

use super::*;
use crate::files::tests::{OnDisk, taken_on_disk};

/// `front/*/vendor/**` reaches below `front/a/vendor` and nowhere else two names under `front`,
/// so the walk never lists inside an installed tree beside it, and the vendored file still counts.
#[test]
fn a_walk_never_lists_an_installed_tree_that_an_include_cannot_reach() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "node_modules/\n/front/a/vendor/\n").unwrap();
    let config = CONFIG.replace(
        "[boundary.ui]",
        "[boundary.ui]\ninclude=['front/*/vendor/**']",
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    for path in [
        "front/a/web/node_modules/pkg/package.json",
        "front/a/web/node_modules/pkg/deep/inner/index.js",
        "front/a/vendor/lib.js",
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "first").unwrap();
    }
    taken_on_disk();
    let parts = scoped(root).unwrap().whole().parts();
    let installed = fastgate_base::path::canonical(root).unwrap();
    let installed = installed.join("front/a/web/node_modules/pkg");
    let read: Vec<_> = taken_on_disk()
        .into_iter()
        .filter(|(what, at)| *what == OnDisk::Folder && at.starts_with(&installed))
        .collect();
    assert!(read.is_empty(), "{read:?}");
    fs::write(root.join("front/a/vendor/lib.js"), "second").unwrap();
    assert_ne!(scoped(root).unwrap().whole().parts(), parts);
}

/// A character class may hold a `/` in its text, so a route through one is never ruled out by
/// splitting the glob on `/`: an edit to the installed file the include names changes the key, even
/// with the package record unchanged.
#[test]
fn an_include_with_a_character_class_still_counts_an_installed_file() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    let include = "include=['front/[^/]/node_modules/pkg/index.js']";
    let config = CONFIG.replace("[boundary.ui]", &format!("[boundary.ui]\n{include}"));
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    let package = root.join("front/a/node_modules/pkg");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("package.json"), r#"{"version":"1.0.0"}"#).unwrap();
    fs::write(package.join("index.js"), "first").unwrap();
    let parts = scoped(root).unwrap().whole().parts();
    fs::write(package.join("index.js"), "second").unwrap();
    assert_ne!(scoped(root).unwrap().whole().parts(), parts);
}

/// A `.fastignore` exception that reopens a file in a Cargo folder Git ignores counts that file for
/// a target whose runner wants no programs: the walk honours the exception before it passes the
/// folder by as a build's private state.
#[test]
fn an_exception_into_a_cargo_folder_counts_its_file_without_programs() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "/front/objects/\n").unwrap();
    fs::write(root.join(".fastignore"), "!/front/objects/fixture.json\n").unwrap();
    let objects = root.join("front/objects");
    fs::create_dir_all(&objects).unwrap();
    fs::write(objects.join(fastgate_base::ignored::CARGO_MARKER), "{}").unwrap();
    fs::write(objects.join("fixture.json"), "first").unwrap();
    let parts = || {
        let project = project(root);
        let mut request = request_for_project(&project, &project.root, &[]);
        request.over = Sees::Folders;
        let at = boundary_look(&request).unwrap();
        let mut inputs =
            collect_shared_verdict(&request, &Derived::default(), &at, deadline()).unwrap();
        let outputs = at.outputs(&request).unwrap();
        inputs.scope_to_boundary(&request, "t", &outputs).unwrap();
        inputs.whole().parts()
    };
    let first = parts();
    fs::write(objects.join("fixture.json"), "second").unwrap();
    assert_ne!(parts(), first);
}

/// A program that Cargo leaves for others to start counts though the boundary names nothing of its
/// folder, whether Cargo's note or only its tag says whose folder it is.
#[test]
fn a_program_in_a_cargo_folder_counts_beyond_the_boundary() {
    use fastgate_base::ignored::{CACHE_TAG, CARGO_MARKER, CARGO_TAG};
    for (mark, text) in [(CARGO_MARKER, "{}"), (CACHE_TAG, CARGO_TAG)] {
        let repo = fixture();
        let root = repo.path();
        fs::write(root.join(".gitignore"), "/objects/\n").unwrap();
        fs::create_dir_all(root.join("objects/debug")).unwrap();
        fs::write(root.join("objects").join(mark), text).unwrap();
        let program = root.join("objects/debug/app.wasm");
        fs::write(&program, "first").unwrap();
        let first = scoped(root).unwrap().whole().parts();
        fs::write(&program, "second").unwrap();
        assert_ne!(scoped(root).unwrap().whole().parts(), first, "{mark}");
    }
}

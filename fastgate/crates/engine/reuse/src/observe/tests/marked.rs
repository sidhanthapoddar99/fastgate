//! A folder whose listing shows a cache's marker file is asked about once, and one the caller says
//! is a cache is neither watched nor entered. A folder without the name costs no question.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

use super::super::{Marker, Observer, Watched};
use super::support::{put, quiet, read, root, set, settle};

#[test]
fn a_marked_cache_folder_gets_no_watch_and_only_folders_with_the_name_are_asked() {
    let (_dir, root) = root();
    let (plain, cache, deep, fake) = (
        root.join("plain/a"),
        root.join("cache/b"),
        root.join("cache/sub/c"),
        root.join("fake/d"),
    );
    for path in [&plain, &cache, &deep, &fake] {
        put(path, "x");
    }
    put(&root.join("cache/MARK"), "yes");
    put(&root.join("fake/MARK"), "no");
    settle(&[&plain, &cache, &deep, &fake]);
    let asked = RefCell::new(Vec::<PathBuf>::new());
    let marks = |folder: &Path| {
        asked.borrow_mut().push(folder.to_path_buf());
        folder.ends_with("cache")
    };
    let observer = Observer::arm(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: Some(Marker {
            name: "MARK",
            marks: &marks,
        }),
        listing: None,
    });
    for path in [&plain, &cache, &deep, &fake] {
        read(path);
    }
    let observed = observer.finish();
    assert_eq!(observed.stable, set(&[&plain, &fake]));
    let mut asked = asked.into_inner();
    asked.sort();
    assert_eq!(asked, [root.join("cache"), root.join("fake")]);
    quiet(&observed);
}

#[test]
fn a_marked_root_gets_no_watch() {
    let (_dir, root) = root();
    let file = root.join("a");
    put(&file, "x");
    put(&root.join("MARK"), "yes");
    settle(&[&file]);
    let observer = Observer::arm(Watched {
        roots: std::slice::from_ref(&root),
        files: &[],
        prune: &|_| false,
        cache: Some(Marker {
            name: "MARK",
            marks: &|_| true,
        }),
        listing: None,
    });
    read(&file);
    let observed = observer.finish();
    assert!(observed.stable.is_empty(), "{observed:?}");
    quiet(&observed);
}

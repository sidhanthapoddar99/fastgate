//! A scoped walk judges each entry it leaves out once, and asks the disk whether it is a link.

use super::*;
use crate::files::tests::{OnDisk, taken_on_disk, taken_proofs};

/// Ten files and a folder in an ignored folder that the boundary does not read: the walk works
/// out each one's output proof once and asks the disk once whether it is a link, when it leaves it
/// out. They still count as left out.
#[test]
fn a_left_out_entry_is_judged_once_and_looked_at_once() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "front/dist/\n").unwrap();
    let include = "include=['front/dist/keep.js']";
    let config = CONFIG.replace("[boundary.ui]", &format!("[boundary.ui]\n{include}"));
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    let dist = root.join("front/dist");
    fs::create_dir_all(dist.join("sub")).unwrap();
    fs::write(dist.join("sub/inner.js"), "").unwrap();
    fs::write(dist.join("keep.js"), "").unwrap();
    let left: Vec<String> = (0..10)
        .map(|at| format!("front/dist/omit-{at}.js"))
        .collect();
    for path in &left {
        fs::write(root.join(path), "").unwrap();
    }
    taken_on_disk();
    taken_proofs();
    let inputs = scoped(root).unwrap();
    let uncovered = inputs.whole().unwrap().uncovered().to_vec();
    let proofs = taken_proofs();
    let looked: Vec<_> = taken_on_disk()
        .into_iter()
        .filter(|(what, _)| *what == OnDisk::Link)
        .collect();
    for path in left.iter().chain([&"front/dist/sub".to_owned()]) {
        let full = dist.parent().unwrap().parent().unwrap().join(path);
        let times = looked.iter().filter(|(_, at)| *at == full).count();
        assert_eq!(times, 1, "{path}: {looked:?}");
        let times = proofs
            .iter()
            .filter(|proved| proved.ends_with(path.as_str()))
            .count();
        assert_eq!(times, 1, "{path}: {proofs:?}");
        assert!(
            uncovered.contains(&PathBuf::from(path)),
            "{path}: {uncovered:?}"
        );
    }
}

/// A file that becomes a link after its folder was listed, and before the walk judges it, is a
/// link to that walk: it is keyed by where it leads or refused, never left out as the file the
/// listing saw. A test could read the good file through the link, and the bad file could return
/// before the last look.
#[cfg(unix)]
#[test]
fn an_entry_that_became_a_link_after_its_folder_was_listed_is_not_left_out_as_a_file() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "front/dist/\n").unwrap();
    let include = "include=['front/dist/keep.js']";
    let config = CONFIG.replace("[boundary.ui]", &format!("[boundary.ui]\n{include}"));
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    let dist = root.join("front/dist");
    fs::create_dir_all(&dist).unwrap();
    fs::write(dist.join("keep.js"), "").unwrap();
    fs::write(dist.join("omit-0.js"), "bad").unwrap();
    let (link, good) = (dist.join("omit-0.js"), root.join("front/main.rs"));
    let swap = move || {
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&good, &link).unwrap();
    };
    crate::files::tests::after_listing("front/dist", Box::new(swap));
    if let Ok(inputs) = scoped(root) {
        let uncovered = inputs.whole().unwrap().uncovered().to_vec();
        let left = PathBuf::from("front/dist/omit-0.js");
        assert!(!uncovered.contains(&left), "{uncovered:?}");
    }
}

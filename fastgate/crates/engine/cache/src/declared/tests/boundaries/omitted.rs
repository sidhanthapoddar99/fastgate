//! A scoped walk judges each entry it leaves out once, from what the listing already said.

use super::*;
use crate::files::tests::{OnDisk, taken_on_disk, taken_proofs};

/// Moves the folder's last change an hour back, as for a folder nobody touched lately, so its
/// listing vouches for its entries.
fn settle(folder: &Path) {
    let hour = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::open(folder).unwrap().set_modified(hour).unwrap();
}

/// Ten files and a folder in an ignored folder that the boundary does not read: the walk works
/// out each one's output proof once and looks at none of them again on disk, because the listing
/// already said which of them is a link. They still count as left out.
#[test]
fn a_left_out_entry_is_judged_once_and_never_looked_at_again() {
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
    settle(&dist);
    taken_on_disk();
    taken_proofs();
    let inputs = scoped(root).unwrap();
    let uncovered = inputs.whole().unwrap().uncovered().to_vec();
    let proofs = taken_proofs();
    let looked: Vec<_> = taken_on_disk()
        .into_iter()
        .filter(|(what, at)| *what == OnDisk::Link && at.starts_with(&dist) && *at != dist)
        .collect();
    assert!(looked.is_empty(), "{looked:?}");
    for path in left.iter().chain([&"front/dist/sub".to_owned()]) {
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
    settle(&dist);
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

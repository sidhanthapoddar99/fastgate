use super::*;

#[test]
fn an_input_that_changed_or_went_missing_is_named() {
    let dir = tempfile::tempdir().unwrap();
    // Resolved, because a receipt takes only paths that hold no `..`.
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let (kept, moved) = (path("kept.d.ts"), path("moved.d.ts"));
    for file in [&kept, &moved] {
        std::fs::write(file, "one").unwrap();
    }
    let receipt = FileReceipt::take([kept.as_str(), moved.as_str()]).unwrap();
    receipt.verify().unwrap();

    std::fs::write(&moved, "another").unwrap();
    let why = receipt.verify().unwrap_err();
    assert_eq!(failed_at(&why), Some(Path::new(&moved)));
    assert_eq!(why.kind(), io::ErrorKind::InvalidData);
    let said = format!("{moved}: a native input changed after it was observed");
    assert_eq!(why.to_string(), said);

    std::fs::remove_file(&moved).unwrap();
    let why = receipt.verify().unwrap_err();
    assert_eq!(failed_at(&why), Some(Path::new(&moved)));
}
/// A package's file and the folder of another checkout beside it.
#[cfg(unix)]
fn package() -> (tempfile::TempDir, std::path::PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let file = root.join("package/index.d.ts");
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "one").unwrap();
    let name = file.to_str().unwrap().to_owned();
    (dir, root, name)
}

/// Runs `change` until the change time of `file` moves, because the clock behind it is coarse.
#[cfg(unix)]
fn until_it_shows(file: &str, mut change: impl FnMut(usize)) {
    let time = || file::changed(&Path::new(file).symlink_metadata().unwrap());
    let before = time();
    for round in 0..5_000 {
        change(round);
        if time() != before {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the change never showed");
}

#[cfg(unix)]
fn link_elsewhere(root: &Path, file: &str) {
    until_it_shows(file, |round| {
        std::fs::hard_link(file, root.join(format!("copy-{round}"))).unwrap();
    });
}

#[cfg(unix)]
#[test]
fn a_link_another_checkout_makes_to_an_input_is_no_change() {
    let (_dir, root, file) = package();
    let first = FileReceipt::take([file.as_str()]).unwrap();
    link_elsewhere(&root, &file);
    first.verify().unwrap();

    // Two checks of one command, with the link made between them.
    let next = FileReceipt::take([file.as_str()]).unwrap();
    for (one, other) in [(&first, &next), (&next, &first)] {
        let receipts = FileReceipts::default();
        for receipt in [one, other] {
            let sent = serde_json::to_vec(receipt).unwrap();
            receipts
                .add(serde_json::from_slice(&sent).unwrap())
                .unwrap();
        }
        receipts.finish().unwrap().verify().unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_linked_input_moved_away_and_put_back_is_still_a_change() {
    let (_dir, root, file) = package();
    link_elsewhere(&root, &file);
    let receipt = FileReceipt::take([file.as_str()]).unwrap();
    until_it_shows(&file, |_| {
        std::fs::rename(&file, root.join("aside")).unwrap();
        std::fs::write(&file, "two").unwrap();
        std::fs::rename(root.join("aside"), &file).unwrap();
    });
    assert!(receipt.verify().is_err());
}

#[cfg(unix)]
#[test]
fn two_observations_keep_the_refusal_of_a_file_left_with_one_name_in_either_order() {
    let (_dir, root, file) = package();
    let copy = root.join("copy");
    std::fs::hard_link(&file, &copy).unwrap();
    let take = || FileReceipt::take([file.as_str()]).unwrap();
    let (linked, also_linked) = (take(), take());
    until_it_shows(&file, |_| {
        std::fs::remove_file(&copy).unwrap();
        std::fs::hard_link(&file, &copy).unwrap();
    });
    std::fs::remove_file(&copy).unwrap();
    assert!(linked.verify().is_err());
    for order in [[linked, take()], [take(), also_linked]] {
        let receipts = FileReceipts::default();
        let added = order.into_iter().try_for_each(|next| receipts.add(next));
        assert!(added.is_err() || receipts.finish().unwrap().verify().is_err());
    }
}

#[cfg(unix)]
#[test]
fn the_facts_of_an_input_hold_its_owner() {
    let (_dir, _root, file) = package();
    let meta = Path::new(&file).metadata().unwrap();
    let (user, group) = file::owner(&meta);
    let owner = u64::from(user) << 32 | u64::from(group);
    assert_eq!(facts(Path::new(&file), &meta).unwrap()[3], owner);
}

#[cfg(unix)]
#[test]
fn a_linked_input_given_to_another_group_is_still_a_change() {
    use std::os::unix::fs::MetadataExt;
    let (_dir, root, file) = package();
    let group = || Path::new(&file).metadata().unwrap().gid();
    let own = group();
    let groups = rustix::process::getgroups().unwrap();
    let Some(&other) = groups.iter().find(|group| group.as_raw() != own) else {
        // An account with one group cannot give a file to another.
        return;
    };
    link_elsewhere(&root, &file);
    let receipt = FileReceipt::take([file.as_str()]).unwrap();
    rustix::fs::chown(file.as_str(), None, Some(other)).unwrap();
    assert_ne!(group(), own);
    assert!(receipt.verify().is_err());
}

#[cfg(unix)]
#[test]
fn a_linked_input_with_another_size_mode_time_or_file_is_still_a_change() {
    use std::os::unix::fs::PermissionsExt;
    type Change = fn(&Path, &Path);
    let changes: [(&str, Change); 4] = [
        ("an edit in place", |file, _| {
            let time = || file.metadata().unwrap().modified().unwrap();
            let before = time();
            while time() == before {
                std::fs::write(file, "two").unwrap();
            }
        }),
        ("another size under the old time", |file, _| {
            let time = file.metadata().unwrap().modified().unwrap();
            std::fs::write(file, "longer").unwrap();
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(time).unwrap();
        }),
        ("another mode", |file, _| {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }),
        ("another file with the same time", |file, root| {
            let time = file.metadata().unwrap().modified().unwrap();
            let other = root.join("other");
            std::fs::write(&other, "two").unwrap();
            let open = std::fs::File::options().write(true).open(&other).unwrap();
            open.set_modified(time).unwrap();
            std::fs::hard_link(&other, root.join("other-too")).unwrap();
            std::fs::rename(other, file).unwrap();
        }),
    ];
    for (name, change) in changes {
        let (_dir, root, file) = package();
        let receipt = FileReceipt::take([file.as_str()]).unwrap();
        link_elsewhere(&root, &file);
        change(Path::new(&file), &root);
        assert!(receipt.verify().is_err(), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_moved_change_time_on_an_input_with_one_name_is_still_a_change() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, _root, file) = package();
    let mode = Path::new(&file).metadata().unwrap().permissions().mode();
    let receipt = FileReceipt::take([file.as_str()]).unwrap();
    until_it_shows(&file, |_| {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    });
    assert!(receipt.verify().is_err());
}

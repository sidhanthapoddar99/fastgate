use super::Watch;
use std::fs;
use std::os::unix::{fs::symlink, net::UnixListener};
use std::path::Path;
use tempfile::TempDir;

const GUIDE: &str = "docs/guide.md";

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("docs")).unwrap();
    fs::write(dir.path().join(GUIDE), "old").unwrap();
    dir
}

fn start(root: &Path) -> Watch {
    Watch::start(root, &[GUIDE.into()]).unwrap()
}

#[test]
fn other_files_in_the_same_folder_do_not_contradict_the_promise() {
    let dir = fixture();
    let root = dir.path();
    let watch = start(root);
    fs::write(root.join("docs/other"), "x").unwrap();
    fs::read(root.join("docs/other")).unwrap();
    watch.finish().unwrap();
}

#[test]
fn an_open_alone_identifies_the_offending_file_among_many() {
    let dir = fixture();
    let root = dir.path();
    fs::write(root.join("other"), "x").unwrap();
    let watch = Watch::start(root, &["other".into(), GUIDE.into()]).unwrap();
    let _still_open = fs::File::open(root.join(GUIDE)).unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn a_read_through_another_name_is_still_a_read() {
    let dir = fixture();
    let root = dir.path();
    symlink("docs", root.join("alias")).unwrap();
    let watch = start(root);
    fs::read(root.join("alias/../docs/guide.md")).unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn setup_writes_and_teardown_restores_are_still_changes() {
    let dir = fixture();
    let watch = start(dir.path());
    let file = dir.path().join(GUIDE);
    fs::write(&file, "new").unwrap();
    fs::write(&file, "old").unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn changing_a_parent_even_temporarily_invalidates_the_watch() {
    let dir = fixture();
    let root = dir.path();
    let watch = start(root);
    fs::rename(root.join("docs"), root.join("away")).unwrap();
    fs::rename(root.join("away"), root.join("docs")).unwrap();
    assert!(watch.finish().unwrap_err().contains("docs"));
}

#[test]
fn missing_and_replaced_names_never_become_proved_inputs_by_a_failed_create() {
    let dir = fixture();
    let root = dir.path();
    let watch = start(root);
    let file = root.join(GUIDE);
    assert!(fs::File::create_new(&file).is_err());
    fs::rename(&file, root.join("saved")).unwrap();
    assert!(Watch::start(root, &[GUIDE.into()]).is_err());
    fs::File::create_new(&file).unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn links_and_sockets_cannot_be_watched_as_regular_files() {
    let dir = fixture();
    let root = dir.path();
    symlink("docs", root.join("via")).unwrap();
    symlink(GUIDE, root.join("link")).unwrap();
    let _socket = UnixListener::bind(root.join("socket")).unwrap();
    for name in ["via/guide.md", "link", "socket"] {
        assert!(Watch::start(root, &[name.into()]).is_err(), "{name}");
    }
    assert!(Watch::start(&root.join("via"), &["guide.md".into()]).is_err());
}

#[test]
fn ambiguous_spellings_and_private_names_are_rejected() {
    let dir = fixture();
    let root = dir.path();
    for name in [
        "./docs/guide.md",
        "docs//guide.md",
        "docs/../docs/guide.md",
        "docs/./guide.md",
        ".env.local",
        "",
    ] {
        assert!(Watch::start(root, &[name.into()]).is_err(), "{name}");
    }
    let absolute = root.join(GUIDE).to_str().unwrap().to_owned();
    assert!(Watch::start(root, &[absolute]).is_err());
}

#[test]
fn hard_links_duplicate_watches_and_oversized_tables_are_rejected() {
    let dir = fixture();
    let root = dir.path();
    assert!(Watch::start(root, &[GUIDE.into(), GUIDE.into()]).is_err());
    assert!(Watch::start(root, &vec![GUIDE.into(); 65_537]).is_err());
    fs::hard_link(root.join(GUIDE), root.join("other")).unwrap();
    assert!(Watch::start(root, &[GUIDE.into()]).is_err());
}

#[test]
fn adding_a_hard_link_temporarily_invalidates_the_watch() {
    let dir = fixture();
    let root = dir.path();
    let watch = start(root);
    fs::hard_link(root.join(GUIDE), root.join("other")).unwrap();
    fs::remove_file(root.join("other")).unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn a_hit_rechecks_the_file_kind_without_opening_the_file() {
    let dir = fixture();
    let root = dir.path();
    let watch = start(root);
    Watch::validate(root, &[GUIDE.into()]).unwrap();
    watch.finish().unwrap();
    fs::rename(root.join(GUIDE), root.join("old")).unwrap();
    symlink("../old", root.join(GUIDE)).unwrap();
    assert!(Watch::validate(root, &[GUIDE.into()]).is_err());
}

#[test]
fn a_compiler_stamp_never_silences_a_second_unaccounted_read() {
    let dir = fixture();
    let root = dir.path();
    let compiled = root.join("source");
    fs::write(&compiled, "compiled").unwrap();
    let covered = std::collections::BTreeSet::from([compiled.clone()]);
    let watch = Watch::start(root, &["source".into(), GUIDE.into()]).unwrap();
    for _ in 0..100 {
        fs::read(&compiled).unwrap();
    }
    fs::read(root.join(GUIDE)).unwrap();
    assert!(
        watch
            .finish_with(|| Ok(covered.clone()))
            .unwrap_err()
            .contains(GUIDE)
    );
    let next = Watch::start(root, &["source".into()]).unwrap();
    fs::read(&compiled).unwrap();
    next.finish_with(|| Ok(covered.clone())).unwrap();
}

#[test]
fn a_write_or_a_lock_open_is_never_ignored_for_a_compiled_input() {
    let dir = fixture();
    let root = dir.path();
    let file = root.join(GUIDE);
    let covered = std::collections::BTreeSet::from([file.clone()]);
    let watch = start(root);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&file)
        .unwrap();
    lock.try_lock().unwrap();
    drop(lock);
    assert!(
        watch
            .finish_with(|| Ok(covered.clone()))
            .unwrap_err()
            .contains(GUIDE)
    );
    let watch = start(root);
    fs::write(&file, "old").unwrap();
    assert!(
        watch
            .finish_with(|| Ok(covered.clone()))
            .unwrap_err()
            .contains(GUIDE)
    );
}

#[test]
fn a_socket_replacing_a_path_temporarily_cannot_preserve_the_contract() {
    let dir = fixture();
    let root = dir.path();
    let watch = start(root);
    let file = root.join(GUIDE);
    let saved = file.with_extension("saved");
    fs::rename(&file, &saved).unwrap();
    let listener = UnixListener::bind(&file).unwrap();
    drop(listener);
    fs::rename(&saved, &file).unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn an_ignored_folder_reports_the_opened_child_without_reading_its_contents() {
    let dir = fixture();
    let watch = Watch::start(dir.path(), &["docs".into()]).unwrap();
    fs::read(dir.path().join(GUIDE)).unwrap();
    assert!(watch.finish().unwrap_err().contains(GUIDE));
}

#[test]
fn a_recursive_watch_identifies_deeper_unlisted_paths() {
    let dir = fixture();
    let root = dir.path();
    fs::create_dir(root.join("docs/nested")).unwrap();
    fs::write(root.join("docs/nested/hidden"), "a").unwrap();
    let watch = Watch::start(root, &["docs".into()]).unwrap();
    fs::read(root.join("docs/nested/hidden")).unwrap();
    assert!(watch.finish().unwrap_err().contains("docs/nested/hidden"));
    Watch::validate(root, &["docs".into()]).unwrap();
}

#[test]
fn a_large_tree_warns_and_keeps_watching_its_immediate_children() {
    let dir = fixture();
    let root = dir.path();
    fs::create_dir(root.join("docs/.cache")).unwrap();
    let file = root.join("docs/.cache/file");
    fs::File::create(&file).unwrap().set_len(257 << 20).unwrap();
    let watch = Watch::start(root, &["docs".into()]).unwrap();
    fs::File::open(&file).unwrap();
    watch.finish().unwrap();
    fs::rename(file, root.join("docs/large")).unwrap();
    let watch = Watch::start(root, &["docs".into()]).unwrap();
    assert_eq!(watch.unwatched(), ["docs"]);
    fs::File::open(root.join("docs/large")).unwrap();
    assert!(watch.finish().unwrap_err().contains("docs/large"));
    Watch::validate(root, &["docs".into()]).unwrap();
}

#[test]
fn only_peer_opens_during_a_build_are_exempt() {
    let dir = fixture();
    let root = dir.path();
    let peer = root.join(GUIDE);
    let peers = std::slice::from_ref(&peer);
    for stage in ["setup", "build", "test", "other"] {
        fs::write(root.join("other"), "input").unwrap();
        let watch = Watch::start(root, &[GUIDE.into(), "other".into()]).unwrap();
        if stage == "setup" {
            fs::read(&peer).unwrap();
        }
        watch.begin_build();
        fs::read(&peer).unwrap();
        if stage == "other" {
            fs::read(root.join("other")).unwrap();
        }
        watch.end_build(peers);
        if stage == "test" {
            fs::read(&peer).unwrap();
        }
        match stage {
            "build" => watch.finish().unwrap(),
            "other" => assert!(watch.finish().unwrap_err().contains("other")),
            _ => assert!(watch.finish().unwrap_err().contains(GUIDE)),
        }
    }
}

#[test]
fn output_order_survives_a_checkpoint_and_a_write_after_a_read_proves_nothing() {
    let dir = fixture();
    let root = dir.path();
    let path = root.join(GUIDE);
    for rewrite in [false, true] {
        let watch = Watch::start(root, &["docs".into()]).unwrap();
        fs::write(&path, "generated").unwrap();
        watch.begin_build();
        fs::read(&path).unwrap();
        if rewrite {
            fs::write(&path, "generated").unwrap();
            let why = watch.reads().unwrap_err();
            assert!(why.contains(GUIDE) && why.contains("after a read"), "{why}");
        } else {
            let reads = watch.reads().unwrap();
            assert!(reads.generated.contains(&path));
            assert!(reads.paths.contains(&path));
        }
    }
}

/// The same bytes at the end do not show what a test read between its reads.
#[test]
fn an_ignored_input_read_then_written_with_its_bytes_is_never_proved() {
    let dir = fixture();
    let root = dir.path();
    let path = root.join(GUIDE);
    let watch = Watch::start(root, &["docs".into()]).unwrap();
    fs::read(&path).unwrap();
    fs::write(&path, "new").unwrap();
    fs::read(&path).unwrap();
    fs::write(&path, "old").unwrap();
    assert!(watch.reads().unwrap_err().contains(GUIDE));
}

#[test]
fn a_read_while_the_writer_is_still_open_cannot_prove_a_generated_file() {
    use std::io::Write;
    let dir = fixture();
    let root = dir.path();
    let path = root.join(GUIDE);
    let watch = Watch::start(root, &["docs".into()]).unwrap();
    let mut writer = fs::File::create(&path).unwrap();
    writer.write_all(b"generated").unwrap();
    fs::read(&path).unwrap();
    drop(writer);
    assert!(watch.reads().unwrap_err().contains(GUIDE));
}

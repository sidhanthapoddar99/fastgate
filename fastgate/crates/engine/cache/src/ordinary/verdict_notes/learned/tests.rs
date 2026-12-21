use super::*;
use crate::ordinary::tests::Fixture;

/// A record of `path`, an opened file below `top` as it is now.
fn opened(top: &Path, path: &str) -> Learned {
    let mut learned = Learned::default();
    let now = revision(top, path).expect("a file");
    learned.opened.insert(path.into(), now);
    learned
}

#[test]
fn a_kept_record_replaces_the_one_before_and_an_empty_one_removes_it() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    std::fs::write(root.join("a"), "a").unwrap();
    std::fs::write(root.join("b"), "b").unwrap();
    assert!(store.learned(root).is_empty());
    store.keep_learned(root, "t", opened(root, "a"));
    store.keep_learned(root, "u", opened(root, "b"));
    store.keep_learned(root, "t", opened(root, "b"));
    let kept = store.learned(root);
    assert_eq!(kept.get("t"), Some(&opened(root, "b")));
    assert_eq!(kept.get("u"), Some(&opened(root, "b")));
    store.keep_learned(root, "t", Learned::default());
    store.keep_learned(root, "u", Learned::default());
    assert!(store.learned(root).is_empty());
    assert!(!store.learned_path(root).exists(), "no empty record stays");
}

#[test]
fn a_record_of_another_shape_is_a_missing_record() {
    let Fixture { root, store, .. } = &Fixture::new();
    let root = root.path();
    let shape = br#"{"targets":{"t":{"opened":{},"older":true}}}"#;
    write_ordinary(&store.learned_path(root), shape).unwrap();
    assert!(store.learned(root).is_empty());
    std::fs::write(store.learned_path(root), b"torn").unwrap();
    assert!(store.learned(root).is_empty());
}

#[test]
fn a_removed_file_still_selects_without_disclosing_its_name() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path();
    for name in ["kept", "edited", "gone"] {
        std::fs::write(top.join(name), "A").unwrap();
    }
    let mut learned = opened(top, "kept");
    learned.opened.extend(opened(top, "edited").opened);
    learned.named.extend(opened(top, "gone").opened);
    std::fs::write(top.join("edited"), "BB").unwrap();
    std::fs::remove_file(top.join("gone")).unwrap();
    let moved: Vec<_> = learned.moved(top).collect();
    assert_eq!(moved, [Some("edited"), None]);
}

#[test]
fn a_changed_path_behind_a_link_is_found_by_whole_names() {
    let learned = Learned {
        destinations: vec!["docs".into()],
        ..Learned::default()
    };
    let changed = |paths: &[&str]| paths.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
    assert_eq!(learned.behind_link(&changed(&["docsite/a", "src/b"])), None);
    let found = changed(&["src/b", "docs/guide.md"]);
    assert_eq!(learned.behind_link(&found), Some("docs/guide.md"));
}

/// Settling reads every moved file once: one that still holds the recorded content takes its
/// revision now and is not named, and one whose content changed keeps its old revision, so it
/// still selects its target.
#[test]
fn settling_takes_new_revisions_only_for_the_recorded_content() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path();
    for name in ["same", "edited"] {
        std::fs::write(top.join(name), "A").unwrap();
    }
    let mut learned = opened(top, "same");
    learned.opened.extend(opened(top, "edited").opened);
    let learned = learned.with_contents(top, &Learned::default());
    assert_eq!(learned.contents.len(), 2);
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(top.join("same"), "A").unwrap();
    std::fs::write(top.join("edited"), "B").unwrap();
    assert_eq!(learned.moved(top).count(), 2);
    let (moved, fresh) = learned.settle(top);
    assert_eq!(moved, [Some("edited")]);
    let fresh = fresh.expect("one file moved with its content");
    assert_eq!(fresh.moved(top).collect::<Vec<_>>(), [Some("edited")]);
    assert_eq!(fresh.opened["edited"], learned.opened["edited"]);
    assert_eq!(
        fresh.settle(top).1,
        None,
        "a settled file is not read again"
    );
}

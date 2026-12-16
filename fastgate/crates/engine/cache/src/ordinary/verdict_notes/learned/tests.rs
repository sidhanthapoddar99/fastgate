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
fn a_file_that_moved_or_went_is_named_and_one_that_stayed_is_not() {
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
    assert_eq!(moved, ["edited", "gone"]);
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

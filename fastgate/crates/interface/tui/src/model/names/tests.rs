use super::*;

fn names(worktrees: &[(&str, &str)]) -> Names {
    let mut found = Found::default();
    for (path, project) in worktrees {
        found.worktree(path, project);
    }
    Names::from(found, Some("/home/dev"))
}

const HARBOR: &str = "harbor-3c1d2e4f5a6b";

#[test]
fn a_project_loses_its_id_and_keeps_a_name_that_only_looks_like_one() {
    let n = names(&[("/a", HARBOR), ("/b", "docs-site"), ("/c", "my-123")]);
    assert_eq!(n.project(HARBOR), "harbor");
    assert_eq!(n.project("docs-site"), "docs-site");
    assert_eq!(n.project("my-123"), "my-123");
    assert_eq!(
        n.project("new-0123456789ab"),
        "new",
        "not in the document yet"
    );
}

#[test]
fn two_projects_of_one_name_are_told_apart_by_their_folders() {
    // Three clones of fastgate, one with a slot beside it.
    let (here, cache, tmp) = (
        "fastgate-bdcdcd78a4f6",
        "fastgate-ad62f7348788",
        "fastgate-566f31220f00",
    );
    let n = names(&[
        ("/home/dev/projects/fast-gate/fastgate", here),
        (
            "/home/dev/projects/fast-gate/fastgate/.worktrees/slot-6",
            here,
        ),
        ("/home/dev/.cache/fg-merge-diag-20261219/fastgate", cache),
        ("/tmp/fg-merge-diag-20261219/fastgate", tmp),
    ]);
    assert_eq!(n.project(here), "fastgate (fast-gate)");
    assert_eq!(n.project(cache), "fastgate (.cache/fg-merge-diag-20261219)");
    assert_eq!(n.project(tmp), "fastgate (tmp/fg-merge-diag-20261219)");
    // A folder not named after its project names itself.
    let other = "harbor-9f00aa11bb22";
    let n = names(&[("/a/harbor", HARBOR), ("/a/harbor-copy", other)]);
    assert_eq!(n.project(HARBOR), "harbor (a)");
    assert_eq!(n.project(other), "harbor (harbor-copy)");
    // One was named by a person.
    let n = names(&[("/a/harbor", HARBOR), ("/b/harbor", "harbor")]);
    assert_eq!(n.project("harbor"), "harbor (b)");
    assert_eq!(n.project(HARBOR), "harbor (a)");
}

#[test]
fn a_project_whose_folder_nothing_tells_apart_shows_its_whole_id() {
    let other = "harbor-9f00aa11bb22";
    // No folder known for one of them.
    let mut found = Found::default();
    found.worktree("/a/harbor", HARBOR);
    found.project(other);
    let n = Names::from(found, None);
    assert_eq!(n.project(HARBOR), "harbor (a)");
    assert_eq!(n.project(other), other);
    // One checkout for both, as when a project took a new ID and its slots kept the old one.
    let n = names(&[
        ("/a/harbor/.worktrees/slot-1", HARBOR),
        ("/a/harbor/.worktrees/slot-2", other),
    ]);
    assert_eq!(n.project(HARBOR), HARBOR);
    assert_eq!(n.project(other), other);
}

#[test]
fn a_worktree_is_its_slot_or_main_or_its_own_folder() {
    let n = names(&[
        ("/work/harbor", HARBOR),
        ("/work/harbor/.worktrees/slot-3", HARBOR),
        ("/work/lone", "lone"),
    ]);
    assert_eq!(n.worktree("/work/harbor/.worktrees/slot-3"), "slot-3");
    assert_eq!(n.worktree("/work/harbor"), "main");
    assert_eq!(n.worktree("/work/lone/"), "main", "its only checkout");
    assert_eq!(n.worktree(r"C:\work\harbor\.worktrees\slot-1"), "slot-1");
    assert_eq!(n.worktree("/"), "");
    assert_eq!(n.path("/home/dev/x"), "~/x");
    assert_eq!(n.path("/home/dev"), "~");
    assert_eq!(n.path("/home/developer/x"), "/home/developer/x");
}

#[test]
fn the_only_checkout_of_a_project_is_not_named_after_a_run() {
    let n = names(&[
        ("/work/harbor/.worktrees/slot-3", HARBOR),
        ("/work/notes", "notes-5e6f7a8b9c0d"),
        ("/work/shop", "shop"),
        ("/work/shop-fix", "shop"),
    ]);
    assert_eq!(n.within("/work/notes/"), "");
    assert_eq!(n.within("/work/harbor/.worktrees/slot-3"), " in slot-3");
    assert_eq!(n.within("/work/harbor"), " in main", "a slot lies in it");
    // Two checkouts side by side: the one with the project's name is the main one.
    assert_eq!(n.within("/work/shop"), " in main");
    assert_eq!(n.within("/work/shop-fix"), " in shop-fix");
}

#[test]
fn two_checkouts_that_nothing_tells_apart_keep_their_names() {
    let n = names(&[("/a/one", "shop"), ("/a/two", "shop")]);
    assert_eq!(
        (n.worktree("/a/one"), n.worktree("/a/two")),
        ("one".into(), "two".into())
    );
    let n = names(&[("/a/shop", "shop"), ("/b/shop", "shop")]);
    assert_eq!(n.worktree("/a/shop"), "shop");
}

#[test]
fn the_folder_in_view_belongs_to_the_innermost_known_worktree() {
    let n = names(&[
        ("/work/harbor", HARBOR),
        ("/work/harbor/vendor/lone", "lone"),
    ]);
    let here = |folder: &str| n.here(Path::new(folder));
    assert_eq!(here("/work/harbor/apps").as_deref(), Some(HARBOR));
    assert_eq!(
        here("/work/harbor/vendor/lone/src").as_deref(),
        Some("lone")
    );
    assert_eq!(
        here("/work/harbor-2"),
        None,
        "a longer name is another folder"
    );
}

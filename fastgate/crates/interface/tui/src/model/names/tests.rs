use super::*;

fn names(worktrees: &[(&str, &str)]) -> Names {
    let mut found = Found::default();
    for (path, project) in worktrees {
        found.worktree(path, project);
    }
    Names::from(found, Some("/home/dev"))
}

const STUDIO: &str = "studio-3c1d2e4f5a6b";

#[test]
fn a_project_loses_its_id_and_keeps_a_name_that_only_looks_like_one() {
    let n = names(&[("/a", STUDIO), ("/b", "docs-site"), ("/c", "my-123")]);
    assert_eq!(n.project(STUDIO), "studio");
    assert_eq!(n.project("docs-site"), "docs-site");
    assert_eq!(n.project("my-123"), "my-123");
    assert_eq!(
        n.project("new-0123456789ab"),
        "new",
        "not in the document yet"
    );
}

#[test]
fn two_projects_of_one_name_are_told_apart() {
    let other = "studio-9f00aa11bb22";
    let n = names(&[("/a", STUDIO), ("/b", other)]);
    assert_eq!(n.project(STUDIO), "studio-3c1d");
    assert_eq!(n.project(other), "studio-9f00");
    // Their IDs begin alike: only the whole one tells them apart.
    let near = "studio-3c1d00000000";
    let n = names(&[("/a", STUDIO), ("/b", near)]);
    assert_eq!(n.project(STUDIO), STUDIO);
    assert_eq!(n.project(near), near);
    // One was named by a person.
    let n = names(&[("/a", STUDIO), ("/b", "studio")]);
    assert_eq!(n.project("studio"), "studio");
    assert_eq!(n.project(STUDIO), "studio-3c1d");
}

#[test]
fn a_worktree_is_its_slot_or_main_or_its_own_folder() {
    let n = names(&[
        ("/work/studio", STUDIO),
        ("/work/studio/.worktrees/slot-3", STUDIO),
        ("/work/lone", "lone"),
    ]);
    assert_eq!(n.worktree("/work/studio/.worktrees/slot-3"), "slot-3");
    assert_eq!(n.worktree("/work/studio"), "main");
    assert_eq!(n.worktree("/work/lone/"), "main", "its only checkout");
    assert_eq!(n.worktree(r"C:\work\studio\.worktrees\slot-1"), "slot-1");
    assert_eq!(n.worktree("/"), "");
    assert_eq!(n.path("/home/dev/x"), "~/x");
    assert_eq!(n.path("/home/dev"), "~");
    assert_eq!(n.path("/home/developer/x"), "/home/developer/x");
}

#[test]
fn the_only_checkout_of_a_project_is_not_named_after_a_run() {
    let n = names(&[
        ("/work/studio/.worktrees/slot-3", STUDIO),
        ("/work/notes", "notes-5e6f7a8b9c0d"),
        ("/work/shop", "shop"),
        ("/work/shop-fix", "shop"),
    ]);
    assert_eq!(n.within("/work/notes/"), "");
    assert_eq!(n.within("/work/studio/.worktrees/slot-3"), " in slot-3");
    assert_eq!(n.within("/work/studio"), " in main", "a slot lies in it");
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
        ("/work/studio", STUDIO),
        ("/work/studio/vendor/lone", "lone"),
    ]);
    let here = |folder: &str| n.here(Path::new(folder));
    assert_eq!(here("/work/studio/apps").as_deref(), Some(STUDIO));
    assert_eq!(
        here("/work/studio/vendor/lone/src").as_deref(),
        Some("lone")
    );
    assert_eq!(
        here("/work/studio-2"),
        None,
        "a longer name is another folder"
    );
}

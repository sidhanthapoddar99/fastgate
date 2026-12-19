use super::*;
use std::os::unix::fs::symlink;

const ROOT: &str = "packages/workspace";

fn linked(cache: &str) -> Fixture {
    let fixture = fixture(
        "[[rule]]\npaths = ['consumer/**']\nowner = 't'\n\n[[rule]]\npaths = ['packages/**']\nowner = 'unit'",
        cache,
    );
    let root = &fixture.project.root;
    fs::write(
        root.join(".gitignore"),
        "/consumer/node_modules/\n/packages/workspace/generated/\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(ROOT).join("generated")).unwrap();
    fs::create_dir_all(root.join("consumer/node_modules")).unwrap();
    fs::write(root.join(ROOT).join("generated/build.js"), "built").unwrap();
    // A broken link, or one that leaves the checkout, leads to no input.
    for (target, name) in [
        ("../../packages/workspace", "workspace"),
        ("missing", "broken"),
        ("/usr", "outside"),
    ] {
        symlink(target, root.join("consumer/node_modules").join(name)).unwrap();
    }
    fixture
}

#[test]
fn check_lists_ignored_output_reachable_only_through_a_workspace_link() {
    let hints = |cache| {
        let mut hints =
            super::super::super::ignored_hints(&linked(cache).project, |_| true).unwrap();
        hints.retain(|hint| !hint.starts_with("declared input globs"));
        hints
    };
    assert_eq!(
        hints(""),
        ["linked workspace inputs skip Git-ignored \"packages/workspace/generated/\""]
    );
    let included = hints("[cache]\ninclude-ignored = ['packages/workspace/generated']");
    assert!(included.is_empty(), "{included:?}");
}

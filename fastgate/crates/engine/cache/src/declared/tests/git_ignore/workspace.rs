use super::*;
use std::os::unix::fs::symlink;

const ROOT: &str = "packages/workspace";

fn linked(rules: &str) -> Fixture {
    let mut fixture = fixture(
        "[[rule]]\npaths = ['consumer/**']\nowner = 't'\n\n[[rule]]\npaths = ['packages/**']\nowner = 'unit'",
        "",
    );
    ignore(&mut fixture, ".fastignore", rules);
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
    let hints = |rules| {
        let mut hints =
            super::super::super::ignored_hints(&linked(rules).project, |_| true).unwrap();
        hints.retain(|hint| !hint.starts_with("declared input globs"));
        hints
    };
    let skipped = hints("");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    let hint = &skipped[0];
    assert!(
        hint.starts_with(
            "linked workspace inputs skip Git-ignored \"packages/workspace/generated/\""
        ),
        "{hint}"
    );
    assert!(hint.contains("`/packages/workspace/generated`"), "{hint}");
    assert!(hint.contains("`!/packages/workspace/generated`"), "{hint}");
    assert!(hints("/packages/workspace/generated/").is_empty());
    let included = hints("!/packages/workspace/generated/");
    assert!(included.is_empty(), "{included:?}");
}

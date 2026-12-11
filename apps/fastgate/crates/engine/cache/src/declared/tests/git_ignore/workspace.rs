use super::*;
use std::os::unix::fs::symlink;

const ROOT: &str = "packages/workspace";
const SOURCE: &str = "packages/workspace/index.js";
const UNTRACKED: &str = "packages/workspace/local.js";
const OUTPUT: &str = "packages/workspace/generated/build.js";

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
    fs::write(root.join("bun.lock"), "locked").unwrap();
    fs::create_dir_all(root.join(ROOT).join("generated")).unwrap();
    fs::create_dir_all(root.join("consumer/node_modules")).unwrap();
    symlink(
        "../../packages/workspace",
        root.join("consumer/node_modules/workspace"),
    )
    .unwrap();
    for file in [SOURCE, UNTRACKED, OUTPUT] {
        fs::write(root.join(file), "before").unwrap();
    }
    git(root, &["add", "--", SOURCE]);
    fixture
}

#[cfg(target_os = "linux")]
fn edit(fixture: &Fixture, path: &str) -> Lookup {
    fs::write(fixture.project.root.join(path), "after").unwrap();
    fixture.lookup_inputs(&fixture.run_inputs().unwrap())
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn a_workspace_link_hits_until_its_tracked_or_untracked_source_changes() {
    for file in [SOURCE, UNTRACKED] {
        let fixture = linked("");
        prime_run(&fixture);
        assert!(matches!(edit(&fixture, file), Lookup::Miss(_)), "{file}");
    }
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn a_workspace_link_skips_ignored_output() {
    let fixture = linked("");
    prime_run(&fixture);
    assert!(matches!(edit(&fixture, OUTPUT), Lookup::Hit(_)));
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn a_workspace_link_honors_include_ignored_and_the_disable_flag() {
    for cache in [
        "[cache]\ninclude-ignored = ['packages/workspace/generated']",
        "[cache]\ngit-ignore = false",
    ] {
        let fixture = linked(cache);
        prime_run(&fixture);
        assert!(matches!(edit(&fixture, OUTPUT), Lookup::Miss(_)));
    }
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn an_include_prefix_does_not_include_a_direct_link_to_a_file() {
    let fixture =
        linked("[cache]\ninclude-ignored = ['packages/workspace/generated/build.js/child']");
    let link = fixture.project.root.join("consumer/node_modules/workspace");
    fs::remove_file(&link).unwrap();
    symlink("../../packages/workspace/generated/build.js", link).unwrap();
    let inputs = fixture.run_inputs().unwrap();
    assert!(!has(&inputs, OUTPUT));
}

#[test]
fn check_lists_ignored_output_reachable_only_through_a_workspace_link() {
    let fixture = linked("");
    let hints = super::super::super::ignored_hints(&fixture.project).unwrap();
    assert!(
        hints
            .iter()
            .any(|line| line.contains("packages/workspace/generated/")),
        "{hints:?}"
    );

    let included = linked("[cache]\ninclude-ignored = ['packages/workspace/generated']");
    let hints = super::super::super::ignored_hints(&included.project).unwrap();
    assert!(
        !hints
            .iter()
            .any(|line| line.contains("packages/workspace/generated/")),
        "{hints:?}"
    );
}

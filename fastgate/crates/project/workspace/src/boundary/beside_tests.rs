//! The boundaries whose ignored files count for a target of another boundary.

use super::Tracking::Untracked;
use super::{Scope, includes};
use crate::config::{Find, LoadOptions, Loaded, load};
use crate::select::Pattern;

/// `big` covers `small`, which covers `tiny`, and `far` reaches `big`. `whole` runs `t` and `u`.
const CONFIG: &str = "
[boundary.big_files]
paths = ['big/**']
[boundary.small_files]
paths = ['small/**']
ignore = ['small/left/**']
include = ['small/left/in', 'small/gen/in']
[boundary.tiny_files]
paths = ['tiny/**']
uses = ['used_files']
[boundary.used_files]
paths = ['used/**']
[boundary.far_files]
paths = ['far/**']
[boundary.whole_files]
paths = ['whole/**']
[boundary.free_files]
paths = ['free/**']
[target.big]
boundary = 'big_files'
runner = 'command'
command = ['true']
[target.small]
boundary = 'small_files'
runner = 'command'
command = ['true']
covered-by = ['big']
[target.tiny]
boundary = 'tiny_files'
runner = 'command'
command = ['true']
covered-by = ['small']
[target.far]
boundary = 'far_files'
runner = 'command'
command = ['true']
reaches = ['big']
[target.t]
boundary = 'free_files'
runner = 'command'
command = ['true']
selection = 'opt-in'
[target.u]
boundary = 'whole_files'
runner = 'command'
command = ['true']
selection = 'opt-in'
[target.v]
boundary = 'free_files'
runner = 'command'
command = ['true']
selection = 'opt-in'
[target.whole]
boundary = 'whole_files'
runner = 'parts'
parts = ['t', 'u']
[target.other]
boundary = 'far_files'
runner = 'parts'
parts = ['v']
";

fn loaded() -> Loaded {
    let dir = tempfile::tempdir().expect("a folder");
    let file = dir.path().join("fastgate.toml");
    crate::config::migrate::write_test_project(&file, CONFIG).expect("written");
    load(&LoadOptions::files_only(Find::File(file))).expect("the config loads")
}

#[test]
fn an_ignored_file_counts_wherever_its_boundary_leads_to_the_target() {
    let loaded = loaded();
    let config = (&loaded.project, &loaded.compiled);
    let folders = ["big", "small", "tiny", "used", "far", "whole", "free"];
    let counted = |target: &str| {
        let scope = Scope::counted(config, target, &[]).expect("a scope");
        let holds = |folder: &&str| scope.matches(&format!("{folder}/x"), Untracked);
        folders.into_iter().filter(holds).collect::<Vec<_>>()
    };
    assert_eq!(counted("big"), ["big", "small", "tiny", "used", "far"]);
    assert_eq!(counted("small"), ["small", "tiny", "used"]);
    assert_eq!(counted("tiny"), ["tiny", "used"]);
    assert_eq!(counted("far"), ["far"]);
    // What leads to a part counts for that part alone, and the rest for each part.
    assert_eq!(counted("t"), ["free"]);
    assert_eq!(counted("u"), ["whole"]);
    assert_eq!(counted("v"), ["far", "free"]);
}

/// The other boundary leaves out for this target what it leaves out for its own, and what those
/// make there even where an `include` names it.
#[test]
fn another_boundary_counts_as_it_does_for_its_own_units() {
    let loaded = loaded();
    let config = (&loaded.project, &loaded.compiled);
    let made = ["small/gen", "big/gen", "../gen", "/gen"]
        .map(|glob| Pattern::in_file(glob.into(), "x".as_ref()));
    let scope = Scope::counted(config, "big", &made).expect("a scope");
    let counts = |path: &str| scope.matches(path, Untracked);
    for path in ["small/left/in", "big/gen/x"] {
        assert!(counts(path), "{path}");
    }
    for path in ["small/left/x", "small/gen/in", "small/gen/deep/x"] {
        assert!(!counts(path), "{path}");
    }
    // The folder itself is no file of that boundary either, so that it appears says nothing.
    for (folder, holds) in [
        ("small", true),
        ("small/gen", false),
        ("small/gen/deep", false),
        ("small/general", true),
    ] {
        assert_eq!(scope.may_contain(folder), holds, "{folder}");
        assert_eq!(scope.may_include(folder), folder == "small", "{folder}");
    }
    let named = includes(config.0, config.1, "big");
    assert_eq!(named, ["small/left/in", "small/gen/in"]);
    assert!(includes(config.0, config.1, "tiny").is_empty());
}

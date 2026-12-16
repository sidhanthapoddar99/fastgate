//! A root that the target's tool names before its first build: what the build leaves there counts
//! for nothing, whether Git ignores the root or would add its files.

use super::*;
use crate::declared::Outputs as Publishing;

/// What a build leaves in Cargo's folder `root`: programs, a program hard-linked under a second
/// name, and Cargo's own marker.
fn build(root: &Path) {
    let debug = root.join("debug");
    fs::create_dir_all(debug.join("deps")).unwrap();
    fs::write(debug.join("deps/app-0a1b"), "program").unwrap();
    fs::hard_link(debug.join("deps/app-0a1b"), debug.join("app")).unwrap();
    fs::write(root.join(".rustc_info.json"), "{}").unwrap();
}

/// The inputs at the look `at` and what they leave out, for a target whose tool named `roots`.
fn inputs(request: &Request<'_>, at: &Listing<'_>) -> (RunInputs, Vec<String>) {
    let mut inputs = collect_shared_verdict(request, &Derived::default(), at, deadline()).unwrap();
    let outputs = at.outputs(request).unwrap();
    let omitted = inputs.scope_to_boundary(request, "t", &outputs).unwrap();
    (inputs, omitted)
}

/// What two looks around a build show.
struct Across {
    /// What each look leaves out and watches.
    omitted: [Vec<String>; 2],
    /// Why the later look holds no pass of the earlier one, if it holds none.
    refused: Option<String>,
}

/// Builds into the lane's folder `front/objects`, a name that no list knows, between two looks,
/// with `ignore` as the checkout's `.gitignore`, and with the folder as the tool's root when `named`.
fn across_a_build(ignore: &str, named: bool) -> Across {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), ignore).unwrap();
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Over::Whole(Sees::Everything);
    let roots = [project.root.join("front/objects")];
    if named {
        request.around.outputs = &roots;
    }
    let at = boundary_look(&request).unwrap();
    let (before, omitted) = inputs(&request, &at);
    assert!(!roots[0].exists());
    build(&roots[0]);
    let (after, again) = inputs(&request, &at.next(deadline()).unwrap());
    let publishing = before.verify_verdict_unchanged(&after, Some(&mut Publishing::default()));
    let strict = || before.verify_verdict_unchanged(&after, None);
    let refused = publishing.and_then(|()| strict()).err().map(|why| why.0);
    if named && refused.is_none() {
        for whole in [&before, &after].map(|inputs| inputs.whole().unwrap()) {
            assert!(whole.uncovered().is_empty(), "{:?}", whole.uncovered());
            assert!(whole.unwatched().is_empty(), "{:?}", whole.unwatched());
        }
        assert!(!after.lists(&roots[0].join("debug/app")));
        let parts = [&before, &after].map(|inputs| inputs.whole().unwrap().parts());
        assert_eq!(parts[0], parts[1]);
    }
    Across {
        omitted: [omitted, again],
        refused,
    }
}

#[test]
fn a_tool_s_root_counts_for_nothing_from_before_it_exists_whether_git_ignores_it_or_not() {
    for ignore in ["front/objects/\n", ""] {
        let across = across_a_build(ignore, true);
        assert_eq!(across.refused, None, "{ignore:?}");
        let [before, after] = &across.omitted;
        assert_eq!(before, after, "{ignore:?}");
        assert!(
            !after.iter().any(|path| path.contains("objects")),
            "{after:?}"
        );
    }
}

/// With no tool fact, a build into a folder that no list knows keeps the pass from being stored,
/// whether Git ignores the folder or would add its files, as before tools named their roots.
#[test]
fn the_same_folder_with_no_tool_fact_keeps_its_old_answer() {
    for ignore in ["front/objects/\n", ""] {
        let why = across_a_build(ignore, false).refused.unwrap_or_default();
        assert!(why.contains("`front/objects/"), "{ignore:?}: {why}");
    }
}

/// A file that Git would add in a source folder named like a cache counts: `.claude` lies in the
/// lane and changes the key, and `coverage`, which the boundary leaves out by name, is watched.
/// The same folders that Git ignores still count for nothing.
#[test]
fn a_name_on_the_list_of_caches_takes_out_only_what_git_ignores() {
    let ignored = "front/.claude/\nfront/coverage/\n";
    for (ignore, counts) in [("", true), (ignored, false)] {
        let repo = fixture();
        let root = repo.path();
        fs::write(root.join(".gitignore"), ignore).unwrap();
        let project = project(root);
        let mut request = request_for_project(&project, &project.root, &[]);
        request.over = Over::Whole(Sees::Everything);
        let at = boundary_look(&request).unwrap();
        let (before, _) = inputs(&request, &at);
        for file in ["front/.claude/settings.json", "front/coverage/b.txt"] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), "new").unwrap();
        }
        let (after, omitted) = inputs(&request, &at.next(deadline()).unwrap());
        let file = project.root.join("front/.claude/settings.json");
        assert_eq!(after.lists(&file), counts, "{ignore:?}");
        let watched = omitted.contains(&"front/coverage/b.txt".to_owned());
        assert_eq!(watched, counts, "{ignore:?}: {omitted:?}");
        let changed = before.verify_verdict_unchanged(&after, None).is_err();
        assert_eq!(changed, counts, "{ignore:?}");
    }
}

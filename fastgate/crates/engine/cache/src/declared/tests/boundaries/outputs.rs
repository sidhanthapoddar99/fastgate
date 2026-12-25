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

/// The inputs at the look `at`, for a target whose tool named `roots`.
fn inputs(request: &Request<'_>, at: &Listing<'_>) -> RunInputs {
    let mut inputs = collect_shared_verdict(request, &Derived::default(), at, deadline()).unwrap();
    let outputs = at.outputs(request).unwrap();
    inputs
        .scope_to_boundary(request, asked(request), &outputs)
        .unwrap();
    inputs
}

/// What two looks around a build show: why the later look holds no pass of the earlier one, if
/// it holds none.
struct Across {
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
    request.over = Sees::Everything;
    let roots = [project.root.join("front/objects")];
    if named {
        request.around.outputs = &roots;
    }
    let at = boundary_look(&request).unwrap();
    let before = inputs(&request, &at);
    assert!(!roots[0].exists());
    build(&roots[0]);
    let after = inputs(&request, &at.next(deadline()).unwrap());
    let publishing = before.verify_verdict_unchanged(&after, Some(&mut Publishing::default()));
    let strict = || before.verify_verdict_unchanged(&after, None);
    let refused = publishing.and_then(|()| strict()).err().map(|why| why.0);
    if named && refused.is_none() {
        for whole in [&before, &after].map(|inputs| inputs.whole()) {
            assert!(whole.uncovered().is_empty(), "{:?}", whole.uncovered());
            assert!(whole.unwatched().is_empty(), "{:?}", whole.unwatched());
        }
        assert!(!after.lists(&roots[0].join("debug/app")));
        let parts = [&before, &after].map(|inputs| inputs.whole().parts());
        assert_eq!(parts[0], parts[1]);
    }
    Across { refused }
}

#[test]
fn a_tool_s_root_counts_for_nothing_from_before_it_exists_whether_git_ignores_it_or_not() {
    for ignore in ["front/objects/\n", ""] {
        // With no refusal, the build left nothing in the key, the ignored entries or the
        // unwatched ones, as `across_a_build` checks.
        let across = across_a_build(ignore, true);
        assert_eq!(across.refused, None, "{ignore:?}");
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
/// lane and changes the key, and `coverage`, which the boundary leaves out by name, is no output.
/// The same folders that Git ignores still count for nothing and are outputs.
#[test]
fn a_name_on_the_list_of_caches_takes_out_only_what_git_ignores() {
    let ignored = "front/.claude/\nfront/coverage/\n";
    for (ignore, counts) in [("", true), (ignored, false)] {
        let repo = fixture();
        let root = repo.path();
        fs::write(root.join(".gitignore"), ignore).unwrap();
        let project = project(root);
        let mut request = request_for_project(&project, &project.root, &[]);
        request.over = Sees::Everything;
        let at = boundary_look(&request).unwrap();
        let before = inputs(&request, &at);
        for file in ["front/.claude/settings.json", "front/coverage/b.txt"] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), "new").unwrap();
        }
        let later = at.next(deadline()).unwrap();
        let after = inputs(&request, &later);
        let file = project.root.join("front/.claude/settings.json");
        assert_eq!(after.lists(&file), counts, "{ignore:?}");
        let outputs = later.outputs(&request).unwrap();
        let coverage = Path::new("front/coverage/b.txt");
        let output = match counts {
            true => outputs.untracked(coverage),
            false => outputs.ignored(coverage),
        };
        assert_eq!(output.is_none(), counts, "{ignore:?}: {output:?}");
        let changed = before.verify_verdict_unchanged(&after, None).is_err();
        assert_eq!(changed, counts, "{ignore:?}");
    }
}

/// A build can make very many files beside one that Git lists. Their folder stands for them, and a
/// file that is an output on its own stands for itself.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_of_which_a_step_makes_everything_stands_for_its_files() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "/front/gen/*\n!.gitkeep\n*.map\n").unwrap();
    fs::create_dir_all(root.join("front/gen/sub")).unwrap();
    for name in [".gitkeep", "a.js", "b.js", "c.js", "sub/d.js"] {
        fs::write(root.join("front/gen").join(name), "").unwrap();
    }
    fs::write(root.join("front/one.map"), "").unwrap();
    let project = project(root);
    for spelling in ["front/gen", "front/gen/**", "front/ge*"] {
        let globs = [spelling, "front/*.map"];
        let made = globs.map(|glob| Pattern::in_file(glob.to_owned(), &project.root));
        let mut request = request_for_project(&project, &project.root, &[]);
        request.over = Sees::Everything;
        request.around.made = &made;
        let inputs = inputs(&request, &boundary_look(&request).unwrap());
        let left = ["front/gen", "front/one.map"].map(PathBuf::from);
        assert_eq!(inputs.whole().uncovered(), left, "{spelling}");
    }
}

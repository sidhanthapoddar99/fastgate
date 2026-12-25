//! What leads to a check from outside its own files, at the level of its key: the reads of a recipe
//! that it waits for, the links that Git tracks, and the checks that share its look, which lead
//! nothing to it.

use super::*;

/// A project of its files, each with its path as its text, with Git's index over them.
pub(super) fn repo(config: &[(&str, &str)], files: &[&str]) -> tempfile::TempDir {
    let repo = crate::test_temp::tempdir();
    let root = repo.path();
    git(root, &["init", "-q"]);
    test_project::write(root, config);
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file).unwrap();
    }
    git(root, &["add", "--", "."]);
    repo
}

pub(super) fn loaded(repo: &tempfile::TempDir) -> fastgate_workspace::config::Loaded {
    load(&LoadOptions::files_only(Find::Upward(repo.path().into()))).unwrap()
}

/// The key of `own.t` in a look for the checks `names`, or for the whole checkout with none, when a
/// recipe of it reads `inputs`.
fn beside(repo: &tempfile::TempDir, names: &[&str], inputs: &[&str]) -> RunInputs {
    let project = loaded(repo);
    let reads: Vec<_> = inputs
        .iter()
        .map(|input| fastgate_workspace::select::Pattern::in_file((*input).into(), Path::new("")))
        .collect();
    let mut request = request_for_project(&project, &project.root, &[]);
    request.around.reads = &reads;
    request.around.own = true;
    request.over = Sees::Folders;
    let place = Arc::new(place(&request));
    let listing = match names {
        [] => Listing::look(place, deadline(), false),
        names => {
            let names = names.iter().copied();
            Listing::look_scoped(place, deadline(), request.project, names, false)
        }
    }
    .unwrap();
    let inputs = collect_shared_verdict(&request, &Derived::default(), &listing, deadline());
    let mut inputs = inputs.unwrap();
    let outputs = listing.outputs(&request).unwrap();
    inputs
        .scope_to_boundary(&request, asked(&request), &outputs)
        .unwrap();
    inputs
}

const PEERS: [(&str, &str); 2] = [
    (
        "boundaries/other.yaml",
        "paths: ['other/**', 'tools/**']\ncustom:\n  \
         u: { type: test, run: ['true'], reads: ['protos/**', far.txt] }\n",
    ),
    (
        "boundaries/own.yaml",
        "paths: ['own/**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n",
    ),
];

/// A run for one check and a run for all of them count the same for each. A look for more checks
/// holds more files, and which of them a recipe of `own.t` names does not depend on that.
#[test]
fn a_key_is_the_same_whichever_checks_share_its_look() {
    let files = [
        "own/a.txt",
        "other/a.txt",
        "tools/gen.sh",
        "protos/a.proto",
        "far.txt",
        "made/a.txt",
    ];
    let repo = repo(&PEERS, &files);
    fs::write(repo.path().join(".gitignore"), "/loose/\n").unwrap();
    fs::create_dir(repo.path().join("loose")).unwrap();
    fs::write(repo.path().join("loose/a.txt"), "one").unwrap();
    for inputs in [
        &[][..],
        &["tools/gen.sh"],
        &["tools/gen.sh", "protos/**"],
        &["far.txt", "tools"],
        &["own/a.txt", "other/*.txt"],
    ] {
        let alone = beside(&repo, &["own.t"], inputs);
        for names in [&["own.t", "other.u"][..], &[]] {
            let shared = beside(&repo, names, inputs);
            assert!(same_key(&alone, &shared), "{inputs:?} beside {names:?}");
        }
    }
}

/// The checks that `unowned` finds for a change of the file at `changed`.
pub(super) fn selected(repo: &tempfile::TempDir, changed: &str) -> Vec<String> {
    let project = loaded(repo);
    let git = fastgate_workspace::git::Repo::open(repo.path()).unwrap();
    let links = git.tracked_links().unwrap();
    let changed = [changed.to_owned()];
    let found = unowned(&project, &git, &links, &changed, |_| false, |_| false);
    found.into_keys().collect()
}

/// A link that Git tracks leads its check to a changed file through other links, through a linked
/// folder and to an end that is gone. A loop leads nowhere.
#[cfg(unix)]
#[test]
fn a_change_behind_a_tracked_link_selects_the_check_that_follows_it() {
    let files = [
        "own/a.txt",
        "other/a.txt",
        "far/file.txt",
        "far/folder/deep/a.txt",
        "far/last.txt",
        "far/gone.txt",
        "far/unlinked.txt",
    ];
    let links = [
        ("own/file", "../far/file.txt"),
        ("own/folder", "../far/folder"),
        ("own/first", "../second"),
        ("second", "far/last.txt"),
        ("own/gone", "folder/../gone.txt"),
        ("own/loop", "../loop"),
        ("loop", "own/loop"),
        ("own/outside", "/usr"),
    ];
    let repo = repo(&PEERS, &files);
    for (link, to) in links {
        std::os::unix::fs::symlink(to, repo.path().join(link)).unwrap();
    }
    git(repo.path(), &["add", "--", "."]);
    fs::remove_file(repo.path().join("far/gone.txt")).unwrap();
    for changed in [
        "far/file.txt",
        "far/folder/deep/a.txt",
        "far/last.txt",
        "far/gone.txt",
    ] {
        assert_eq!(selected(&repo, changed), ["own.t"], "{changed}");
    }
    assert!(selected(&repo, "far/unlinked.txt").is_empty());
    fs::remove_dir_all(repo.path().join("far")).unwrap();
    assert_eq!(selected(&repo, "far/folder/deep/a.txt"), ["own.t"]);
}

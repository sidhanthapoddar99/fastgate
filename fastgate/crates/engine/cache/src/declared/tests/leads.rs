//! What leads to a target from outside its own declarations, at the level of its key: a unit that
//! it covers, a `parts` target that runs it, and the targets that share its look, which lead
//! nothing to it.

use super::*;

/// A project of its files, each with its path as its text, with Git's index over them.
fn repo(config: &str, files: &[&str]) -> tempfile::TempDir {
    let repo = crate::test_temp::tempdir();
    let root = repo.path();
    git(root, &["init", "-q"]);
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file).unwrap();
    }
    git(root, &["add", "--", "."]);
    repo
}

fn loaded(repo: &tempfile::TempDir) -> fastgate_workspace::config::Loaded {
    load(&LoadOptions::files_only(Find::Upward(repo.path().into()))).unwrap()
}

/// The key of `t` in a look for the targets `asked`, or for the whole checkout with none, when a
/// step of `t` reads `inputs`.
fn beside(repo: &tempfile::TempDir, asked: &[&str], inputs: &[&str]) -> RunInputs {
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
    let listing = match asked {
        [] => Listing::look(place, deadline(), false),
        asked => {
            let asked = asked.iter().copied();
            Listing::look_scoped(place, deadline(), request.project, asked, false)
        }
    }
    .unwrap();
    let inputs = collect_shared_verdict(&request, &Derived::default(), &listing, deadline());
    let mut inputs = inputs.unwrap();
    let outputs = listing.outputs(&request).unwrap();
    inputs.scope_to_boundary(&request, "t", &outputs).unwrap();
    inputs
}

const PEERS: &str = "
[boundary.own]
paths = ['own/**']
[target.t]
boundary = 'own'
runner = 'command'
command = ['true']
[boundary.other]
paths = ['other/**', 'tools/**']
[target.u]
boundary = 'other'
runner = 'command'
command = ['true']
reads = ['protos/**', 'far.txt']
";

/// A run for one target and a run for all of them count the same for each. A look for more targets
/// holds more files, and which of them a step of `t` names does not depend on that.
#[test]
fn a_key_is_the_same_whichever_targets_share_its_look() {
    let files = [
        "own/a.txt",
        "other/a.txt",
        "tools/gen.sh",
        "protos/a.proto",
        "far.txt",
        "made/a.txt",
    ];
    let repo = repo(PEERS, &files);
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
        let alone = beside(&repo, &["t"], inputs);
        for asked in [&["t", "u"][..], &[]] {
            let shared = beside(&repo, asked, inputs);
            assert!(same_key(&alone, &shared), "{inputs:?} beside {asked:?}");
        }
    }
}

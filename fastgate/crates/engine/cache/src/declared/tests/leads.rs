//! What leads to a target from outside its own declarations, at the level of its key: a unit that
//! it covers, a `parts` target that runs it, and the targets that share its look, which lead
//! nothing to it.

use super::*;

/// A project of its files, each with its path as its text, with Git's index over them.
pub(super) fn repo(config: &str, files: &[&str]) -> tempfile::TempDir {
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

pub(super) fn loaded(repo: &tempfile::TempDir) -> fastgate_workspace::config::Loaded {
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

/// Whether each of `edits` changes the key of `t`.
fn moved(repo: &tempfile::TempDir, edits: &[&str]) -> Vec<bool> {
    let moves = |edit: &&str| {
        let before = beside(repo, &["t"], &[]);
        fs::write(repo.path().join(edit), "two").unwrap();
        !same_key(&before, &beside(repo, &["t"], &[]))
    };
    edits.iter().map(moves).collect()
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

/// The pass of a target that does the work of another holds the files that build the other's
/// database, because only the wider target runs.
#[test]
fn a_target_counts_the_database_of_a_unit_it_covers() {
    let config = "
[boundary.own]
paths = ['own/**']
[target.t]
boundary = 'own'
runner = 'command'
command = ['true']
[boundary.small-files]
paths = ['small/**']
[target.small]
boundary = 'small-files'
runner = 'command'
command = ['true']
database = 'main'
covered-by = ['t']
[database.main]
image = 'postgres:18'
schemas = ['seed']
inputs = ['migrations/*.sql']
build-template = ['sh', 'scripts/build.sh']
";
    let files = [
        "own/a.txt",
        "small/a.txt",
        "migrations/1.sql",
        "scripts/build.sh",
        "scripts/other.sh",
    ];
    let repo = repo(config, &files);
    let edits = ["migrations/1.sql", "scripts/build.sh", "scripts/other.sh"];
    assert_eq!(moved(&repo, &edits), [true, true, false]);
}

/// The parts lie in the area of the `parts` target, and name each file that it names.
fn parts(suite: &str) -> String {
    format!(
        "
[boundary.area]
paths = ['area/**']
[target.t]
boundary = 'area'
runner = 'command'
command = ['true']
selection = 'opt-in'
reads = ['shared/t.txt']
[target.u]
boundary = 'area'
runner = 'command'
command = ['true']
selection = 'opt-in'
reads = ['shared/u.txt', 'shared/both/**']
{suite}"
    )
}

/// A file that only the `parts` target names counts for each part, and one that a part names counts
/// for that part alone. Where the parts name everything, the `parts` target changes no key.
#[test]
fn a_part_counts_what_no_part_names_and_nothing_that_another_part_names() {
    let suite = |reads: &str| {
        let suite = "[target.suite]\nboundary = 'area'\nrunner = 'parts'\nparts = ['t', 'u']\n";
        parts(&format!("{suite}reads = [{reads}]\n"))
    };
    let named = "'shared/t.txt', 'shared/u.txt', 'shared/both/**'";
    let files = [
        "area/a.txt",
        "shared/t.txt",
        "shared/u.txt",
        "shared/both/a.txt",
        "shared/left.txt",
    ];
    let wide = suite(&format!("{named}, 'shared/left.txt', 'shared/both/a.txt'"));
    let edits = ["area/a.txt", "shared/t.txt", "shared/u.txt"];
    let more = ["shared/both/a.txt", "shared/left.txt"];
    let repo = repo(&wide, &files);
    assert_eq!(moved(&repo, &edits), [true, true, false]);
    assert_eq!(moved(&repo, &more), [false, true]);

    let key = |config: &str| {
        let repo = self::repo(config, &files);
        beside(&repo, &["t"], &[]).whole().parts()
    };
    let (alone, run) = (key(&parts("")), key(&suite(named)));
    assert_eq!(alone, run);
    assert_ne!(alone, key(&wide));
}

/// Two targets of one boundary count the same files there, and a rule can lead to one of them only.
#[test]
fn targets_of_one_boundary_count_their_own_rules_in_one_look() {
    let config = "
[boundary.own]
paths = ['own/**']
[target.t]
boundary = 'own'
runner = 'command'
command = ['true']
[target.u]
boundary = 'own'
runner = 'command'
command = ['true']
[[rule]]
paths = ['ruled/**']
owner = 'u'
";
    let repo = repo(config, &["own/a.txt", "ruled/a.txt"]);
    let project = loaded(&repo);
    let counts = |order: [&'static str; 2]| {
        let whole = request_for_project(&project, &project.root, &[]);
        let place = Arc::new(place(&whole));
        let listing = Listing::look_scoped(place, deadline(), whole.project, order, false).unwrap();
        order.map(|target| {
            let mut request = request_for_project(&project, &project.root, &[]);
            request.targets = BTreeSet::from([target]);
            let inputs =
                collect_shared_verdict(&request, &Derived::default(), &listing, deadline())
                    .unwrap();
            let outputs = listing.outputs(&request).unwrap();
            let sources = Some(BTreeSet::new());
            let inputs =
                listing.project_inputs(inputs, &request, target, &outputs, sources.as_ref());
            let inputs = inputs.unwrap();
            inputs.lists(&project.root.join("ruled/a.txt"))
        })
    };
    assert_eq!(counts(["t", "u"]), [false, true]);
    assert_eq!(counts(["u", "t"]), [true, false]);
}

/// The targets that `unowned` finds for a change of the file at `changed`.
pub(super) fn selected(repo: &tempfile::TempDir, changed: &str) -> Vec<String> {
    let project = loaded(repo);
    let git = fastgate_workspace::git::Repo::open(repo.path()).unwrap();
    let links = git.tracked_links().unwrap();
    let changed = [changed.to_owned()];
    let found = unowned(&project, &git, &links, &changed, |_| false, |_| false);
    found.into_keys().collect()
}

/// A link that Git tracks leads its target to a changed file through other links, through a linked
/// folder and to an end that is gone. A loop leads nowhere.
#[cfg(unix)]
#[test]
fn a_change_behind_a_tracked_link_selects_the_target_that_follows_it() {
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
    let repo = repo(PEERS, &files);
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
        assert_eq!(selected(&repo, changed), ["t"], "{changed}");
    }
    assert!(selected(&repo, "far/unlinked.txt").is_empty());
    fs::remove_dir_all(repo.path().join("far")).unwrap();
    assert_eq!(selected(&repo, "far/folder/deep/a.txt"), ["t"]);
}

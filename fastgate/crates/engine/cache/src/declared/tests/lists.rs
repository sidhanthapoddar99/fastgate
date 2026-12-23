//! Whoever asks what a target reads asks one list: the look at a computed target, the link that
//! leads to a folder, a rule that says that nobody reads a file, and the change of a file that
//! every key holds.

use super::leads::{loaded, repo, selected};
use super::*;

/// The key of `target`, or of a `computed` one, whose tools write into `made/`.
fn key(repo: &tempfile::TempDir, target: &str, computed: bool) -> Arc<RunInputs> {
    let project = loaded(repo);
    let made = [project.root.join("made")];
    let mut request = request_for_project(&project, &project.root, &[]);
    request.targets = BTreeSet::from([target]);
    request.around.outputs = &made;
    request.around.own = !computed;
    let place = Arc::new(place(&request));
    let listing = match computed {
        true => Listing::look(place, deadline(), false),
        false => Listing::look_scoped(place, deadline(), request.project, [target], false),
    };
    let listing = listing.unwrap();
    let inputs = collect_shared_verdict(&request, &Derived::default(), &listing, deadline());
    let outputs = listing.outputs(&request).unwrap();
    let sources = (!computed).then(BTreeSet::new);
    let inputs = inputs.unwrap();
    let inputs = listing.project_inputs(inputs, &request, target, &outputs, sources.as_ref());
    inputs.unwrap()
}

/// Those of `targets` whose keys an edit of `path` changes.
fn moved<'t>(
    repo: &tempfile::TempDir,
    computed: bool,
    targets: &[&'t str],
    path: &str,
) -> Vec<&'t str> {
    let keys = || {
        targets
            .iter()
            .map(|target| key(repo, target, computed))
            .collect::<Vec<_>>()
    };
    let before = keys();
    let file = repo.path().join(path);
    fs::write(
        &file,
        format!("{} again", fs::read_to_string(&file).unwrap()),
    )
    .unwrap();
    let after = keys();
    let pairs = targets.iter().zip(before.iter().zip(&after));
    pairs
        .filter(|(_, (was, now))| !same_key(was, now))
        .map(|(target, _)| *target)
        .collect()
}

/// Two parts with folders of their own, and what the lines say of them.
fn parts(one: &str, other: &str, suite: &str) -> String {
    let part = |name: &str, more: &str| {
        format!(
            "[boundary.of-{name}]\npaths = ['{name}/**']\n[target.{name}]\n\
             boundary = 'of-{name}'\nselection = 'opt-in'\nrunner = 'command'\n\
             command = ['true']\n{more}\n"
        )
    };
    let suite = format!(
        "[boundary.of-suite]\npaths = ['suite/**']\n[target.suite]\nboundary = 'of-suite'\nrunner = 'parts'\nparts = ['t', 'u']\n{suite}\n"
    );
    [part("t", one), part("u", other), suite].concat()
}

/// One part names a file behind a link to a folder. The others still go through that link.
#[cfg(unix)]
#[test]
fn a_part_that_names_one_file_leaves_the_folder_to_the_others() {
    let rule = "[[rule]]\npaths = ['shared/**']\nowner = 'suite'";
    for suite in ["reads = ['shared/**']", rule] {
        let config = parts("reads = ['shared/one.txt']", "", suite);
        let repo = repo(
            &config,
            &["t/a.txt", "u/a.txt", "real/one.txt", "real/two.txt"],
        );
        std::os::unix::fs::symlink("real", repo.path().join("shared")).unwrap();
        git(repo.path(), &["add", "--", "."]);
        assert_eq!(
            moved(&repo, false, &["t", "u"], "real/two.txt"),
            ["t", "u"],
            "{suite}"
        );
    }
}

/// A database counts the files that Git lists. So one that Git ignores is still left to every part.
#[test]
fn the_database_of_a_part_takes_no_ignored_file_from_the_others() {
    let covered = "[boundary.of-small]\npaths = ['small/**']\n[target.small]\nboundary = 'of-small'\n\
                   runner = 'command'\ncommand = ['true']\ndatabase = 'main'\ncovered-by = ['t']\n\
                   [database.main]\nimage = 'postgres:18'\nschemas = ['seed']\n\
                   inputs = ['db/**']\nbuild-template = ['true']";
    let config = parts("", "", &format!("reads = ['db/**']\n{covered}"));
    let files = ["t/a.txt", "u/a.txt", "small/a.txt", "db/1.sql"];
    let repo = repo(&config, &files);
    fs::write(repo.path().join(".gitignore"), "/db/local.sql\n").unwrap();
    fs::write(repo.path().join("db/local.sql"), "one").unwrap();
    assert_eq!(moved(&repo, false, &["t", "u"], "db/local.sql"), ["t", "u"]);
    assert_eq!(moved(&repo, false, &["t", "u"], "db/1.sql"), ["t"]);
}

/// An output of a tool that nothing names is no input, also where Git would add it. What a `parts`
/// target reads is named for each of its parts, whether one counts its boundary or, as a computed
/// one, the whole checkout.
#[test]
fn a_part_counts_the_output_that_its_suite_reads() {
    let own = "rewrites = ['made/out.txt']";
    for config in [
        parts("", "", "reads = ['made/out.txt']"),
        parts(own, own, ""),
    ] {
        let repo = repo(&config, &["t/a.txt", "u/a.txt"]);
        fs::create_dir(repo.path().join("made")).unwrap();
        for file in ["out.txt", "other.txt"] {
            fs::write(repo.path().join("made").join(file), "one").unwrap();
        }
        for computed in [true, false] {
            let moved = |path| moved(&repo, computed, &["t", "u"], path);
            assert!(moved("made/other.txt").is_empty(), "{computed} {config}");
            assert_eq!(moved("made/out.txt"), ["t", "u"], "{computed} {config}");
        }
    }
}

/// A rule or a line of `.fastignore` that says that nobody reads a file stands behind a boundary
/// that holds it and a database that is made from it, for the key as for the selection.
#[test]
fn a_boundary_comes_before_an_ignore_rule_in_the_key_of_a_computed_target() {
    let config = "
[[rule]]
paths = ['own/gen/**', 'docs/**', 'db/**']
ignore = true
[boundary.own]
paths = ['own/**']
include = ['own/kept.txt']
[target.t]
boundary = 'own'
runner = 'command'
command = ['true']
[boundary.of-small]
paths = ['small/**']
[target.small]
boundary = 'of-small'
runner = 'command'
command = ['true']
database = 'main'
covered-by = ['t']
[database.main]
image = 'postgres:18'
schemas = ['seed']
inputs = ['db/**']
build-template = ['true']
";
    let counted = ["own/gen/a.txt", "db/1.sql", "own/kept.txt"];
    let unread = ["docs/a.txt", "own/left.txt"];
    let repo = repo(config, &[&counted[..], &unread, &["small/a.txt"]].concat());
    fs::write(
        repo.path().join(".fastignore"),
        "/own/kept.txt\n/own/left.txt\n",
    )
    .unwrap();
    for (path, count) in counted
        .map(|path| (path, 1))
        .into_iter()
        .chain(unread.map(|path| (path, 0)))
    {
        assert_eq!(moved(&repo, true, &["t"], path).len(), count, "{path}");
    }
}

/// Two computed targets that ask the same of a look differ in what their databases name.
#[test]
fn computed_targets_of_one_look_count_their_own_databases() {
    let small = "[boundary.of-small]\npaths = ['small/**']\n[target.small]\n\
                 boundary = 'of-small'\nrunner = 'command'\ncommand = ['true']\n\
                 database = 'main'\ncovered-by = ['t']\n[database.main]\n\
                 image = 'postgres:18'\nschemas = ['seed']\ninputs = ['made/*.sql']\n\
                 build-template = ['true']";
    let repo = repo(
        &parts("", "", small),
        &["t/a.txt", "u/a.txt", "small/a.txt"],
    );
    fs::create_dir(repo.path().join("made")).unwrap();
    fs::write(repo.path().join("made/1.sql"), "one").unwrap();
    let keys = |order: [&str; 2]| {
        let project = loaded(&repo);
        let made = [project.root.join("made")];
        let whole = request_for_project(&project, &project.root, &[]);
        let listing = Listing::look(Arc::new(place(&whole)), deadline(), false).unwrap();
        order.map(|target| {
            let mut request = request_for_project(&project, &project.root, &[]);
            request.targets = BTreeSet::from([target]);
            request.around.outputs = &made;
            request.around.own = false;
            let inputs =
                collect_shared_verdict(&request, &Derived::default(), &listing, deadline());
            let outputs = listing.outputs(&request).unwrap();
            let inputs = listing.project_inputs(inputs.unwrap(), &request, target, &outputs, None);
            inputs.unwrap().lists(&project.root.join("made/1.sql"))
        })
    };
    assert_eq!(keys(["t", "u"]), [true, false]);
    assert_eq!(keys(["u", "t"]), [false, true]);
}

/// Every key holds the file that says what Git ignores. So a change of it selects every target,
/// also where a boundary owns it, and none where the config says that nobody reads it.
#[test]
fn a_file_of_every_key_selects_every_target_also_when_a_boundary_owns_it() {
    let lines = "[boundary.root]\npaths = ['*']\n[target.r]\nboundary = 'root'\n\
                 runner = 'command'\ncommand = ['true']\n[boundary.own]\npaths = ['own/**']\n\
                 [target.t]\nboundary = 'own'\nrunner = 'command'\ncommand = ['true']\n";
    let ignored = format!("{lines}[[rule]]\npaths = ['far/.gitignore']\nignore = true\n");
    let files = [
        ".gitignore",
        "own/.gitignore",
        "far/.gitignore",
        "Cargo.lock",
    ];
    for path in files {
        for config in [lines, &ignored] {
            let repo = repo(config, &["own/a.txt", "far/a.txt"]);
            for file in files {
                fs::write(repo.path().join(file), "# one\n").unwrap();
            }
            git(repo.path(), &["add", "--", "."]);
            let all: &[&str] = match config == ignored && path == "far/.gitignore" {
                true => &[],
                false => &["r", "t"],
            };
            assert_eq!(selected(&repo, path), all, "{path}");
            let file = repo.path().join(path);
            let before = ["r", "t"].map(|target| key(&repo, target, false));
            fs::write(file, "# two\n").unwrap();
            let after = ["r", "t"].map(|target| key(&repo, target, false));
            let moves = before
                .iter()
                .zip(&after)
                .filter(|(was, now)| !same_key(was, now))
                .count();
            assert_eq!(moves, all.len(), "{path}");
        }
    }
}

/// A rule leads from a link to the `parts` target. So a change of the file behind it selects each
/// part, whose key follows the link.
#[cfg(unix)]
#[test]
fn a_change_behind_a_link_of_a_suite_selects_its_parts() {
    let config = parts("", "", "[[rule]]\npaths = ['shared/**']\nowner = 'suite'");
    let repo = repo(
        &config,
        &["t/a.txt", "u/a.txt", "far/data.txt", "shared/a.txt"],
    );
    std::os::unix::fs::symlink("../far/data.txt", repo.path().join("shared/link")).unwrap();
    git(repo.path(), &["add", "--", "."]);
    assert_eq!(moved(&repo, false, &["t", "u"], "far/data.txt"), ["t", "u"]);
    let found = selected(&repo, "far/data.txt");
    assert!(
        ["t", "u"]
            .iter()
            .all(|part| found.iter().any(|name| name == part)),
        "{found:?}"
    );
}

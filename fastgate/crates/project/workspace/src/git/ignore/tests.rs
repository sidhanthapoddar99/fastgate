use crate::git::Repo;
use crate::git::run::git;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A repository with one commit of `files`.
fn checkout(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    run(&root, &["init", "-q", "-b", "main"]);
    run(&root, &["config", "user.name", "a"]);
    run(&root, &["config", "user.email", "a@example.com"]);
    for (name, text) in files {
        write(&root, name, text);
    }
    run(&root, &["add", "-A"]);
    run(&root, &["commit", "-q", "--allow-empty", "-m", "first"]);
    (dir, root)
}

fn run(root: &Path, words: &[&str]) -> Vec<u8> {
    git(root, words, &[1]).unwrap().stdout
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Each place an ignore rule can stand in names an untracked config, and no rule names a config
/// that Git tracks, with the index's own answer beside it.
#[test]
fn the_rules_that_ignore_a_config_are_asked_before_the_index() {
    let configs = [
        "free.toml",
        "by-root.toml",
        "forced.toml",
        "deep/by-nested.toml",
        "deep/let-in.toml",
        "by-exclude.toml",
        "whole/inside.toml",
        "whole/forced.toml",
        "not-there.toml",
    ];
    let (_dir, root) = checkout(&[
        (
            ".gitignore",
            "/by-root.toml\n/forced.toml\n/whole/\nlet-in.toml\nnot-there.toml\n",
        ),
        ("deep/.gitignore", "by-nested.toml\n!let-in.toml\n"),
    ]);
    write(&root, ".git/info/exclude", "by-exclude.toml\n");
    for config in &configs[..8] {
        write(&root, config, "");
    }
    run(&root, &["add", "-f", "forced.toml", "whole/forced.toml"]);

    let paths = BTreeSet::from(configs.map(str::to_owned));
    let hidden = Repo::open(&root).unwrap().ignored_config(&paths).unwrap();
    assert_eq!(
        BTreeSet::from_iter(hidden),
        BTreeSet::from(
            [
                "by-root.toml",
                "deep/by-nested.toml",
                "by-exclude.toml",
                "whole/inside.toml",
                "not-there.toml",
            ]
            .map(str::to_owned)
        )
    );
    // What Git itself says of the same paths when it reads the index from the start.
    let mut whole: Vec<&str> = vec!["check-ignore", "--"];
    whole.extend(configs);
    assert_eq!(
        String::from_utf8(run(&root, &whole))
            .unwrap()
            .lines()
            .count(),
        5
    );
}

/// The rule files of the project at `folder` and the one whose removal withholds a pass, as Git
/// names them now.
fn rules(root: &Path, folder: &str) -> (Vec<String>, Option<String>) {
    let listed = Repo::open(&root.join(folder))
        .unwrap()
        .rule_files()
        .unwrap();
    (listed.files, listed.removed)
}

fn named(files: &[&str], removed: Option<&str>) -> (Vec<String>, Option<String>) {
    let files = files.iter().map(|&file| file.to_owned()).collect();
    (files, removed.map(str::to_owned))
}

/// A rule file counts from the moment Git tracks it: a new one on disk does not, also not in a new
/// folder, and `git add` or a switch of branches brings it at once.
#[test]
fn a_rule_file_counts_as_soon_as_the_index_names_it() {
    let (_dir, root) = checkout(&[
        (".fastignore", ""),
        ("a/.fastignore", ""),
        ("a/b.fastignore", ""),
    ]);
    assert_eq!(
        rules(&root, ""),
        named(&[".fastignore", "a/.fastignore"], None)
    );

    write(&root, "b/.fastignore", "");
    write(&root, "a/new/deep/.fastignore", "");
    assert_eq!(
        rules(&root, ""),
        named(&[".fastignore", "a/.fastignore"], None)
    );
    run(&root, &["add", "a/new"]);
    let with_new = [".fastignore", "a/.fastignore", "a/new/deep/.fastignore"];
    assert_eq!(rules(&root, ""), named(&with_new, None));
    run(&root, &["add", "-N", "b"]);
    let with_both = [&with_new[..], &["b/.fastignore"]].concat();
    assert_eq!(rules(&root, ""), named(&with_both, None), "announced alone");

    run(&root, &["switch", "-q", "-c", "other"]);
    run(&root, &["add", "-A"]);
    run(&root, &["commit", "-q", "-m", "two rule files"]);
    run(&root, &["switch", "-q", "main"]);
    assert_eq!(rules(&root, ""), named(&with_both[..2], None));
    run(&root, &["switch", "-q", "other"]);
    assert_eq!(rules(&root, ""), named(&with_both, None));
}

/// A removal that is only staged withholds a pass, whether the file is still on disk or not, and
/// so does a conflict. A commit of the removal ends it, and a project sees only its own folder.
#[test]
fn a_staged_removal_and_a_conflict_withhold_a_pass() {
    let files = [
        ("p/a/.fastignore", "one\n"),
        ("p/b/.fastignore", "one\n"),
        ("c/.fastignore", ""),
    ];
    let (_dir, root) = checkout(&files);
    run(&root, &["rm", "-q", "c/.fastignore"]);
    assert_eq!(
        rules(&root, "p"),
        named(&["a/.fastignore", "b/.fastignore"], None)
    );
    run(&root, &["rm", "-q", "--cached", "p/a/.fastignore"]);
    assert_eq!(
        rules(&root, "p"),
        named(&["b/.fastignore"], Some("a/.fastignore"))
    );
    assert_eq!(rules(&root, "p/b"), named(&[".fastignore"], None));
    run(&root, &["add", "-N", "p/a/.fastignore"]);
    assert_eq!(
        rules(&root, "p"),
        named(&["a/.fastignore", "b/.fastignore"], None)
    );
    run(&root, &["rm", "-q", "--cached", "p/a/.fastignore"]);
    run(&root, &["commit", "-q", "-m", "removed"]);
    assert_eq!(rules(&root, "p"), named(&["b/.fastignore"], None));

    // A rename is a removal too, and the new name counts beside it.
    run(&root, &["mv", "p/b/.fastignore", "p/.fastignore"]);
    assert_eq!(
        rules(&root, "p"),
        named(&[".fastignore"], Some("b/.fastignore"))
    );
    run(&root, &["reset", "-q", "--hard"]);

    run(&root, &["switch", "-q", "-c", "other"]);
    write(&root, "p/b/.fastignore", "two\n");
    run(&root, &["commit", "-q", "-am", "two"]);
    run(&root, &["switch", "-q", "main"]);
    write(&root, "p/b/.fastignore", "three\n");
    run(&root, &["commit", "-q", "-am", "three"]);
    run(&root, &["merge", "-q", "other"]);
    assert_eq!(rules(&root, "p"), named(&[], Some("b/.fastignore")));
}

/// Before the first commit, the index alone names the rule files.
#[test]
fn a_checkout_without_a_commit_has_the_rule_files_of_its_index() {
    let (_dir, root) = checkout(&[]);
    run(&root, &["switch", "-q", "--orphan", "unborn"]);
    write(&root, "a/.fastignore", "");
    assert_eq!(rules(&root, ""), named(&[], None));
    run(&root, &["add", "-A"]);
    assert_eq!(rules(&root, ""), named(&["a/.fastignore"], None));
}

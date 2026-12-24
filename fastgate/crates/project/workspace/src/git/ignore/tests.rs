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

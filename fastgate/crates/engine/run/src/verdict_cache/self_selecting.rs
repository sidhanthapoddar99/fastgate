//! Commands that choose their own tests from Git's history or an earlier run. Such a command can
//! pass because it ran nothing, and the next one over the same files can choose other tests, so a
//! pass of it answers for no files.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

/// Options that make a test tool choose by change or by its last run, whichever tool it is.
const OPTIONS: [&str; 20] = [
    "--affected",
    "--changed",
    "--changed-since",
    "--changedSince",
    "--failed",
    "--last-failed",
    "--last-run",
    "--lastCommit",
    "--lf",
    "--next-failure",
    "--only-changed",
    "--only-failures",
    "--onlyChanged",
    "--onlyFailures",
    "--picked",
    "--rerun-failed",
    "--since",
    "--stepwise",
    "--sw",
    "--testmon",
];

/// Git commands whose answer follows a commit, a branch or the index instead of the files.
const HISTORY: [&str; 10] = [
    "describe",
    "diff",
    "diff-index",
    "diff-tree",
    "log",
    "merge-base",
    "rev-list",
    "show",
    "status",
    "whatchanged",
];

/// Programs that run the scripts of a `package.json`.
const SCRIPT_RUNNERS: [&str; 4] = ["bun", "npm", "pnpm", "yarn"];

/// The words that make the command `argv`, run in `cwd`, choose its own tests, or `None`. The
/// scripts of `cwd`'s `package.json` that it names are read too.
pub(super) fn choice(cwd: &Path, argv: &[String]) -> Option<String> {
    let mut seen = BTreeSet::new();
    let mut waiting = vec![argv.to_vec()];
    while let Some(argv) = waiting.pop() {
        let words: Vec<&str> = argv.iter().flat_map(|word| split(word)).collect();
        if let Some(found) = chosen(&words) {
            return Some(found);
        }
        if words
            .iter()
            .any(|word| SCRIPT_RUNNERS.contains(&base(word)))
        {
            for (name, text) in scripts(cwd) {
                let named = words
                    .iter()
                    .any(|word| *word == name || (name == "test" && *word == "t"));
                if named && seen.insert(name) {
                    waiting.push(vec![text]);
                }
            }
        }
    }
    None
}

/// A word that is a shell line counts as each of its words.
fn split(word: &str) -> impl Iterator<Item = &str> {
    word.split(|c: char| c.is_whitespace() || "\"'`;|&()$".contains(c))
        .filter(|word| !word.is_empty())
}

fn chosen(words: &[&str]) -> Option<String> {
    let option = |word: &&&str| {
        let name = word.split_once('=').map_or(**word, |(name, _)| name);
        OPTIONS.contains(&name)
    };
    if let Some(word) = words.iter().find(option) {
        return Some((*word).to_owned());
    }
    let runs = |tool: &str| words.iter().any(|word| base(word) == tool);
    if runs("jest") && words.contains(&"-o") {
        return Some("jest -o".into());
    }
    if runs("nx") && words.iter().any(|word| word.starts_with("affected")) {
        return Some("nx affected".into());
    }
    let filters = words
        .iter()
        .any(|word| word.starts_with("--filter") || *word == "-F");
    if let Some(word) = words.iter().find(|word| filters && word.contains('[')) {
        return Some((*word).to_owned());
    }
    reads_history(words).map(|command| format!("git {command}"))
}

/// The Git command among `words` that reads history. Only a few words after `git` are looked at,
/// because its own options and their values come first.
fn reads_history<'w>(words: &[&'w str]) -> Option<&'w str> {
    let starts = words
        .iter()
        .enumerate()
        .filter(|(_, word)| base(word) == "git");
    starts
        .flat_map(|(at, _)| words[at + 1..].iter().take(4))
        .copied()
        .find(|word| HISTORY.contains(word))
}

/// A program's own name, without its folder.
fn base(word: &str) -> &str {
    word.rsplit(['/', '\\']).next().unwrap_or(word)
}

/// The scripts of the `package.json` in `cwd`. One that cannot be read has none, and the command
/// that names it then fails by itself.
fn scripts(cwd: &Path) -> Vec<(String, String)> {
    let read = std::fs::read(cwd.join("package.json")).ok();
    let parsed = read.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let scripts = parsed.as_ref().and_then(|file| file["scripts"].as_object());
    scripts
        .into_iter()
        .flatten()
        .filter_map(|(name, text)| Some((name.clone(), text.as_str()?.to_owned())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::choice;
    use std::path::Path;

    fn choose(cwd: &Path, words: &[&str]) -> Option<String> {
        let argv: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        choice(cwd, &argv)
    }

    #[test]
    fn a_command_that_chooses_its_own_tests_is_named() {
        for (argv, want) in [
            (&["vitest", "run", "--changed"][..], "--changed"),
            (&["vitest", "--changed=HEAD~1"], "--changed=HEAD~1"),
            (&["pytest", "--lf"], "--lf"),
            (&["node_modules/.bin/jest", "-o"], "jest -o"),
            (&["npx", "nx", "affected", "-t", "test"], "nx affected"),
            (&["turbo", "test", "--filter=[main]"], "--filter=[main]"),
            (
                &["pnpm", "--filter", "...[origin/main]", "test"],
                "...[origin/main]",
            ),
            (
                &["sh", "-c", "pytest $(git -C . diff --name-only main)"],
                "git diff",
            ),
        ] {
            assert_eq!(choose(Path::new("/none"), argv).as_deref(), Some(want));
        }
    }

    #[test]
    fn a_command_over_fixed_tests_is_not() {
        for argv in [
            &["pytest", "-k", "a[1]"][..],
            &["cc", "-o", "out"],
            &[
                "sh",
                "-c",
                "cd $(git rev-parse --show-toplevel) && make test",
            ],
            &["pnpm", "--filter", "web", "test"],
            &["./affected"],
        ] {
            assert_eq!(choose(Path::new("/none"), argv), None, "{argv:?}");
        }
    }

    #[test]
    fn a_package_script_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let file =
            r#"{"scripts": {"test": "npm run unit", "unit": "jest --onlyChanged", "all": "jest"}}"#;
        std::fs::write(dir.path().join("package.json"), file).unwrap();
        for argv in [&["npm", "test"][..], &["npm", "t"], &["yarn", "unit"]] {
            assert_eq!(choose(dir.path(), argv).as_deref(), Some("--onlyChanged"));
        }
        assert_eq!(choose(dir.path(), &["npm", "run", "all"]), None);
        assert_eq!(choose(dir.path(), &["make", "test"]), None);
    }
}

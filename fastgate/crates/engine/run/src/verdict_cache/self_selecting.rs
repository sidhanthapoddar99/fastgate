//! Commands that choose their own tests from Git's history or an earlier run. Such a command can
//! pass because it ran nothing, and the next one over the same files can choose other tests, so a
//! pass of it answers for no files.

/// Options that make a test tool choose by change or by its last run, whichever tool it is.
const OPTIONS: [&str; 23] = [
    "--affected",
    "--changed",
    "--changed-since",
    "--changedSince",
    "--failed",
    "--failed-first",
    "--ff",
    "--lastfailed",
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

/// Words that make a Git command print which files changed, which a script then tests.
const NAMES: [&str; 3] = ["--name-only", "--name-status", "merge-base"];

/// The words among `words` that choose tests. `own` says that they are the config's, so
/// the command runs them for certain. A script holds much that a test never reaches, so there only
/// a Git command that lists changed files counts.
pub(super) fn choices(words: &[&str], own: bool) -> Vec<String> {
    let option = |word: &&&str| {
        let name = word.split_once('=').map_or(**word, |(name, _)| name);
        OPTIONS.contains(&name)
    };
    let mut choices: Vec<_> = words
        .iter()
        .filter(option)
        .map(|word| (*word).to_owned())
        .collect();
    let runs = |tool: &str| words.iter().any(|word| base(word) == tool);
    if runs("jest") && words.contains(&"-o") {
        choices.push("jest -o".into());
    }
    if runs("nx") && words.iter().any(|word| word.starts_with("affected")) {
        choices.push("nx affected".into());
    }
    let staged = runs("pre-commit") && !words.iter().any(|w| matches!(*w, "--all-files" | "-a"));
    if let Some(tool) = staged
        .then_some("pre-commit")
        .or(runs("lint-staged").then_some("lint-staged"))
    {
        choices.push(tool.into());
    }
    // In a script a bracket is most often an index or a list.
    let filters = own
        && words
            .iter()
            .any(|word| word.starts_with("--filter") || *word == "-F");
    if let Some(word) = words.iter().find(|word| filters && word.contains('[')) {
        choices.push((*word).to_owned());
    }
    if !own && !words.iter().any(|word| NAMES.contains(word)) {
        return choices;
    }
    choices.extend(reads_history(words).map(|command| format!("git {command}")));
    choices
}

/// A caller can declare its argument array before the program. In that
/// case a comparison and a name selector still count in either order.
pub(super) fn possible_comparison(words: &[&str]) -> Option<String> {
    if !words.first().is_some_and(|w| w.is_empty()) && !words.iter().any(|w| base(w) == "git") {
        return None;
    }
    let selector = words.iter().find(|w| NAMES.contains(w))?;
    let command = words.iter().find(|w| HISTORY.contains(w));
    Some(command.map_or_else(
        || (*selector).to_string(),
        |command| format!("git {command}"),
    ))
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
pub(super) fn base(word: &str) -> &str {
    word.rsplit(['/', '\\', '=']).next().unwrap_or(word)
}

#[cfg(test)]
mod tests {
    fn choice(words: &[&str], own: bool) -> Option<String> {
        super::choices(words, own).into_iter().next()
    }

    #[test]
    fn a_command_that_chooses_its_own_tests_is_named() {
        for (words, want) in [
            (&["vitest", "run", "--changed"][..], "--changed"),
            (&["vitest", "--changed=HEAD~1"], "--changed=HEAD~1"),
            (&["pytest", "--lf"], "--lf"),
            (&["pytest", "--ff"], "--ff"),
            (&["pytest", "--failed-first"], "--failed-first"),
            (&["pytest", "--lastfailed"], "--lastfailed"),
            (&["node_modules/.bin/jest", "-o"], "jest -o"),
            (&["npx", "nx", "affected", "-t", "test"], "nx affected"),
            (&["pre-commit", "run"], "pre-commit"),
            (&["turbo", "test", "--filter=[main]"], "--filter=[main]"),
            (
                &["pnpm", "--filter", "...[origin/main]", "test"],
                "...[origin/main]",
            ),
            (
                &["pytest", "git", "-C", ".", "diff", "--name-only", "main"],
                "git diff",
            ),
        ] {
            assert_eq!(choice(words, true).as_deref(), Some(want));
        }
    }

    #[test]
    fn a_command_over_fixed_tests_is_not() {
        for words in [
            &["pytest", "-k", "a[1]"][..],
            &["cc", "-o", "out"],
            &["cd", "git", "rev-parse", "--show-toplevel", "make", "test"],
            &["pnpm", "--filter", "web", "test"],
            &["pre-commit", "run", "--all-files"],
            &["./affected"],
        ] {
            assert_eq!(choice(words, true), None, "{words:?}");
        }
    }

    #[test]
    fn a_script_chooses_only_by_the_files_that_git_lists_as_changed() {
        let version = ["git", "describe", "--tags", "git", "diff", "--exit-code"];
        assert_eq!(choice(&version, true).as_deref(), Some("git describe"));
        assert_eq!(choice(&version, false), None);
        let changed = ["git", "diff", "--name-only", "main"];
        assert_eq!(choice(&changed, false).as_deref(), Some("git diff"));
    }
}

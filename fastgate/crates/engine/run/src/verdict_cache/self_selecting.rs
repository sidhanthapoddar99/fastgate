//! Which commands choose work by Git's local state and which need answers no checkout can give.

/// Options that make a test tool choose by change, whichever tool it is.
const CHANGE: [&str; 9] = [
    "--affected",
    "--changed",
    "--changed-since",
    "--changedSince",
    "--lastCommit",
    "--only-changed",
    "--onlyChanged",
    "--picked",
    "--since",
];

/// Options that make one choose by its last run.
const LAST_RUN: [&str; 14] = [
    "--failed",
    "--failed-first",
    "--ff",
    "--lastfailed",
    "--last-failed",
    "--last-run",
    "--lf",
    "--next-failure",
    "--only-failures",
    "--onlyFailures",
    "--rerun-failed",
    "--stepwise",
    "--sw",
    "--testmon",
];

/// Git commands whose answer follows a commit, a branch or the index instead of the files.
const HISTORY: [&str; 12] = [
    "describe",
    "diff",
    "diff-index",
    "diff-tree",
    "for-each-ref",
    "show-ref",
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
    let option = |word: &&&str| CHANGE.contains(&name(word)) || LAST_RUN.contains(&name(word));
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

/// Whether `choice`, one of the [`choices`] of `words`, follows an earlier run, which nothing in the
/// checkout or in Git shows. `fastgate last --failed` does not: it shows the last failure and starts
/// no test. `words` can hold more than one command, so each place of the option counts.
pub(super) fn follows_last_run(choice: &str, words: &[&str]) -> bool {
    let shown = |at: usize| {
        let before = words[..at].iter().rposition(|word| !word.starts_with('-'));
        before.is_some_and(|last| {
            words[last] == "last" && last > 0 && base(words[last - 1]) == "fastgate"
        })
    };
    let mut places = (0..words.len()).filter(|&at| words[at] == choice);
    LAST_RUN.contains(&name(choice)) && !(choice == "--failed" && places.all(shown))
}

/// An option without its value.
fn name(word: &str) -> &str {
    word.split_once('=').map_or(word, |(name, _)| name)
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
    if words.first().is_some_and(|w| base(w) == "git") {
        return command(&words[1..]).filter(|w| HISTORY.contains(w));
    }
    let starts = words
        .iter()
        .enumerate()
        .filter(|(_, word)| base(word) == "git");
    starts
        .flat_map(|(at, _)| words[at + 1..].iter().take(4))
        .copied()
        .find(|word| HISTORY.contains(word))
}

/// The part of a Git invocation after the global options, which can take arguments.
fn command<'a>(mut args: &[&'a str]) -> Option<&'a str> {
    while let Some((first, rest)) = args.split_first() {
        if !first.starts_with('-') {
            return Some(first);
        }
        args = match *first {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env" => {
                rest.get(1..)?
            }
            _ => rest,
        };
    }
    None
}

/// Remote and time-dependent answers, and Git records that can move independently of refs.
pub(super) fn outside(args: &[&str]) -> Option<String> {
    let cmd = command(args)?;
    if matches!(
        cmd,
        "pull" | "fetch" | "ls-remote" | "clone" | "push" | "reflog"
    ) {
        return Some(format!("git {cmd}"));
    }
    if HISTORY.contains(&cmd) || matches!(cmd, "rev-parse" | "for-each-ref" | "branch") {
        let before_paths = args.iter().take_while(|arg| **arg != "--");
        if let Some(arg) = before_paths.into_iter().find(|arg| unstable(arg)) {
            return Some(format!("git {cmd} {arg}"));
        }
    }
    None
}

fn unstable(word: &str) -> bool {
    matches!(
        name(word),
        "--since"
            | "--since-as-filter"
            | "--after"
            | "--before"
            | "--until"
            | "--max-age"
            | "--min-age"
            | "--relative-date"
            | "--walk-reflogs"
            | "-g"
            | "--reflog"
            | "--is-shallow-repository"
    ) || matches!(
        word,
        "--date=relative" | "--date=human" | "--date=local" | "--date=auto"
    ) || [
        "%ar",
        "%cr",
        "@{",
        "FETCH_HEAD",
        "ORIG_HEAD",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
    ]
    .iter()
    .any(|s| word.contains(s))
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
    fn only_a_choice_by_the_last_run_follows_it() {
        for (words, follows) in [
            (&["pytest", "--lf"][..], true),
            (&["cargo", "nextest", "run", "--rerun-failed=yes"], true),
            (&["fastgate", "run", "--failed"], true),
            (&["fastgate", "last", "pytest", "--lf"], true),
            (
                &["row", "fastgate", "last", "--json", "--failed", "again"],
                false,
            ),
            (&["fastgate", "last", "--failed", "ctest", "--failed"], true),
            (&["last", "--failed"], true),
            (&["fastgate", "last", "--lf"], true),
            (&["vitest", "--changed"], false),
            (&["git", "status"], false),
        ] {
            let choice = choice(words, true).unwrap();
            assert_eq!(
                super::follows_last_run(&choice, words),
                follows,
                "{words:?}"
            );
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

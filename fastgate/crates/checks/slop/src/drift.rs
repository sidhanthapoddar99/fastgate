//! Read-only checks on the selected Git checkout: tests weakened since a base, and folders that
//! recent fix and revert commits keep growing.

use fastgate_diag::{
    Diagnostic, Location,
    codes::{
        cli::{PATCH_CHURN, WEAKENED_TEST},
        git::GIT_FAILED,
    },
};
use fastgate_workspace::git::Repo;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub fn inspect(root: &Path, base: &str) -> fastgate_diag::Result<Vec<Diagnostic>> {
    let repo = Repo::open(root)?;
    let mut findings = weakening(&patch_since(&repo, base)?);
    findings.extend(churn(&recent_fixes(&repo)?));
    Ok(findings)
}

/// A read-only, zero-context patch against the merge base, including tracked local edits.
fn patch_since(repo: &Repo, reference: &str) -> fastgate_diag::Result<String> {
    let base = repo.merge_base(reference)?;
    evidence(
        repo,
        &[
            "--no-optional-locks",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &base,
            "--",
            &scope(repo),
        ],
    )
}

/// Recent fix and revert commits, with NUL-delimited text line counts.
fn recent_fixes(repo: &Repo) -> fastgate_diag::Result<String> {
    evidence(
        repo,
        &[
            "--no-optional-locks",
            "log",
            "--since-as-filter=24 hours ago",
            "--until=now",
            "--full-history",
            "--no-merges",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--regexp-ignore-case",
            "--extended-regexp",
            "--grep=^(fix|revert)([(: ]|$)",
            "--format=%x00%s",
            "--numstat",
            "-z",
            "HEAD",
            "--",
            &scope(repo),
        ],
    )
}

/// The project root as a literal Git pathspec.
fn scope(repo: &Repo) -> String {
    format!(":(literal){}", repo.prefix.strip_suffix('/').unwrap_or("."))
}

fn evidence(repo: &Repo, args: &[&str]) -> fastgate_diag::Result<String> {
    String::from_utf8(repo.read(args)?).map_err(|why| {
        Diagnostic::error(
            &GIT_FAILED,
            format!("Git drift evidence is not UTF-8: {why}"),
        )
        .boxed()
    })
}

fn churn(history: &str) -> Vec<Diagnostic> {
    let mut folders = BTreeMap::<_, (usize, i128)>::new();
    for commit in history.split("\0\0") {
        let Some((subject, files)) = commit.trim_start_matches('\0').split_once('\0') else {
            continue;
        };
        let action = subject.split(['(', ':', ' ']).next().unwrap_or_default();
        if !action.eq_ignore_ascii_case("fix") && !action.eq_ignore_ascii_case("revert") {
            continue;
        }
        let mut touched = BTreeSet::new();
        for row in files.trim_start_matches('\n').split('\0') {
            let mut columns = row.splitn(3, '\t');
            let (Some(added), Some(removed), Some(path)) =
                (columns.next(), columns.next(), columns.next())
            else {
                continue;
            };
            let (Ok(added), Ok(removed)) = (added.parse::<i128>(), removed.parse::<i128>()) else {
                continue;
            };
            let folder = Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let (fixes, lines) = folders.entry(folder).or_default();
            *fixes += usize::from(touched.insert(folder));
            *lines += added - removed;
        }
    }
    folders
        .into_iter()
        .filter(|(_, (fixes, lines))| *fixes >= 5 && *lines >= 0)
        .map(|(folder, (fixes, lines))| {
            Diagnostic::error(
                &PATCH_CHURN,
                format!("{fixes} fix or revert commits in 24 hours, {lines:+} text lines"),
            )
            .at(Location::file(folder))
        })
        .collect()
}

fn weakening(patch: &str) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let mut removed = BTreeMap::new();
    let mut file = "";
    let mut number = 0u32;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            number = 0;
        } else if number == 0
            && let Some(name) = line.strip_prefix("+++ ")
        {
            file = name.trim_end_matches('\t').trim_start_matches("b/");
        } else if line.starts_with("@@ ") {
            removed.clear();
            number = line
                .split_whitespace()
                .nth(2)
                .and_then(|range| range.strip_prefix('+')?.split(',').next()?.parse().ok())
                .unwrap_or(0);
        } else if number != 0
            && let Some(old) = line.strip_prefix('-')
        {
            removed.extend(limit(old));
        } else if number != 0
            && let Some(added) = line.strip_prefix('+')
        {
            if let Some(why) = weakened(file, added, &removed) {
                findings.push(
                    Diagnostic::error(&WEAKENED_TEST, why).at(Location::file(file).at(number, 1)),
                );
            }
            number += 1;
        }
    }
    findings
}

fn weakened(file: &str, added: &str, removed: &BTreeMap<&str, (i128, &str)>) -> Option<String> {
    let added = added.trim();
    if !["//", "# ", "--"]
        .into_iter()
        .any(|comment| added.starts_with(comment))
        && let Some(marker) = ["#[ignore]", "#[ignore =", ".skip", "xfail"]
            .into_iter()
            .filter(|marker| *marker != ".skip" || !file.ends_with(".rs"))
            .find(|marker| {
                added.match_indices(marker).any(|(at, token)| {
                    !added[at + token.len()..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })
            })
    {
        return Some(format!("adds `{marker}`"));
    }
    let (name, (after, unit)) = limit(added)?;
    let &(before, old_unit) = removed.get(name)?;
    let relaxes = if name.starts_with("max") {
        after > before
    } else {
        after < before
    };
    (relaxes && unit == old_unit)
        .then(|| format!("relaxes `{name}` from {before}{unit} to {after}{unit}"))
}

fn limit(line: &str) -> Option<(&str, (i128, &str))> {
    let (name, value) = line.split_once(['=', ':'])?;
    let name = name.trim().trim_matches(['"', '\'']);
    let (kind, rest) = name.split_at_checked(3)?;
    if !matches!(kind, "max" | "min")
        || (!matches!(name, "minimum" | "maximum")
            && rest
                .chars()
                .next()
                .is_some_and(|c| !matches!(c, '-' | '_') && !c.is_ascii_uppercase()))
    {
        return None;
    }
    let value = value
        .trim_start()
        .split([' ', '\t', ',', '#'])
        .next()?
        .trim_matches(['"', '\'']);
    let numeric = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    Some((name, (numeric.parse().ok()?, &value[numeric.len()..])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_iterators_skip_items_without_skipping_tests() {
        let patch = "+++ b/lib.rs\n@@ -0,0 +1,2 @@\n+let tail = iter.skip(1);\n+#[ignore]\n\
                     diff --git a/a.test.ts b/a.test.ts\n+++ b/a.test.ts\n@@ -0,0 +1 @@\n+test.skip()\n";
        let got = weakening(patch);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].cause.contains("#[ignore]"));
        assert!(got[1].cause.contains(".skip"));
    }

    #[test]
    fn exclusions_and_relaxed_bounds_are_reported_at_the_added_lines() {
        let patch = "+++ b/checks.toml\n@@ -4,3 +4,8 @@\n-max-lines = 10\n-minimum = 3\n-minCoverage = 90\n+max-lines = 20\n+minimum = 2\n+minCoverage = 80\n+#[ignore]\n+test.skip()\n+pytest.mark.xfail\n+// test.skip()\n+minOther = 4\n";
        let lines: Vec<_> = weakening(patch)
            .into_iter()
            .map(|d| d.location.unwrap().line.unwrap())
            .collect();
        assert_eq!(lines, [4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn churn_counts_commits_per_folder_and_accepts_a_line_reduction() {
        let fix = "\0fix: patch\0\n1\t0\tp/a\x000\t0\tp/b\x000\t1\tq/a\0";
        assert!(churn(&fix.repeat(4)).is_empty());
        let findings = churn(&fix.repeat(5));
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].location, Some(Location::file("p")));
    }
}

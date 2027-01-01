//! The rows of one project: what each of its worktrees and each of its checks wrote.

use super::super::folders::Folder;
use super::super::rows::{Amount, RANGES, Row, What, place};
use super::{Build, plain, size_of};
use crate::model::sum::{Sum, ratio};
use crate::model::totals::{Totals, days, grouped};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// The sums of the three ranges, by worktree or by check.
type By<K> = [BTreeMap<K, Totals>; 3];
type Check<'a> = (&'a str, &'a str);

impl Build<'_> {
    pub(super) fn opened(&self, id: &str, held: Vec<Folder>) -> Vec<Row> {
        let own = |range: usize| days(self.c, Some(id), RANGES[range].window());
        let ranges = [0, 1, 2];
        let trees: By<&str> = ranges.map(|r| grouped(own(r), |d| d.worktree.as_str()));
        let checks: By<Check<'_>> = ranges.map(|r| grouped(own(r), |d| (&*d.target, &*d.kind)));
        let at = place(self.cx.range());
        // What each check wrote in each worktree, for the details of both.
        let both = grouped(own(at), |d| (&*d.worktree, (&*d.target, &*d.kind)));
        let both: Vec<_> = both.into_iter().filter(|(_, sum)| sum.runs > 0).collect();
        let mut folders: BTreeMap<String, Folder> = BTreeMap::new();
        for folder in held
            .into_iter()
            .filter(|f| f.project.as_deref() == Some(id))
        {
            folders.insert(folder.path.clone(), folder);
        }
        let paths: BTreeSet<String> = trees[2]
            .keys()
            .map(|path| (*path).to_owned())
            .chain(folders.keys().cloned())
            .collect();
        let storage = self.cx.storage().map(|s| s.projects.as_slice());
        let stored = storage.and_then(|all| all.iter().position(|p| p.project == id));

        let tree = |path: String| {
            let of = both.iter().filter(|((tree, _), _)| *tree == path);
            let of = of.map(|((_, check), sum)| (named(*check), sum.written));
            let own: Vec<Folder> = folders.remove(&path).into_iter().collect();
            Row {
                folders: match &self.gap {
                    Some(gap) => Amount::Unknown(gap.why().to_owned()),
                    None if own.is_empty() => Amount::Not,
                    None => size_of(&own),
                },
                targets: largest(of.collect()),
                held: self.held(own),
                ..self.row(
                    &self.cx.facts.names.worktree(&path),
                    trees.each_ref().map(|by| by.get(path.as_str())),
                    What::Tree(path.clone()),
                )
            }
        };
        let mut rows = self.sorted(paths.into_iter().map(tree).collect());
        let check = |check: &Check<'_>| {
            let of = both.iter().filter(|((_, one), _)| one == check);
            let names = &self.cx.facts.names;
            let of = of.map(|((tree, _), sum)| (names.worktree(tree), sum.written));
            let what = What::Check {
                target: check.0.to_owned(),
                kind: check.1.to_owned(),
            };
            Row {
                trees: largest(of.collect()),
                ..self.row(
                    &named(*check),
                    checks.each_ref().map(|by| by.get(check)),
                    what,
                )
            }
        };
        rows.extend(self.sorted(checks[2].keys().map(check).collect()));
        let mut whole = Sum::default();
        for sum in checks[at].values() {
            whole.add(sum.written.known, sum.written.missing, sum.written.of);
        }
        for row in &mut rows {
            row.stored = stored;
            row.share = share(&row.wrote[at], &whole);
        }
        rows
    }

    fn row(&self, name: &str, sums: [Option<&Totals>; 3], what: What) -> Row {
        let now = sums[place(self.cx.range())].copied().unwrap_or_default();
        let wrote = sums.map(|sum| Amount::Of(sum.map(|sum| sum.written).unwrap_or_default()));
        Row {
            runs: Some(now.runs),
            reused: now.reused,
            bytes: Some(now.bytes),
            a_run: ratio(&now.written, &Sum::exactly(now.runs)),
            ..plain(what, name, wrote)
        }
    }

    /// The one that wrote most in the range first, then the one that holds most.
    fn sorted(&self, mut rows: Vec<Row>) -> Vec<Row> {
        let at = place(self.cx.range());
        let size = |amount: &Amount| Reverse(amount.bytes().unwrap_or(0));
        rows.sort_by_key(|r| (size(&r.wrote[at]), size(&r.wrote[2]), size(&r.folders)));
        rows
    }
}

/// `web`, or `web lint` for a check that is no test.
fn named((target, kind): Check<'_>) -> String {
    match kind {
        "test" => target.to_owned(),
        // `lint` of a whole project is a check called so.
        kind if kind == target => target.to_owned(),
        kind => format!("{target} {kind}"),
    }
}

fn largest(mut by: Vec<(String, Sum)>) -> Vec<(String, Sum)> {
    by.sort_by_key(|(_, sum)| Reverse(sum.known));
    by
}

/// The part of what the whole project wrote in the range.
fn share(wrote: &Amount, whole: &Sum) -> super::super::rows::Share {
    match wrote {
        Amount::Of(sum) if whole.known > 0 && !sum.unknown() => Ok((sum.known, whole.known)),
        Amount::Of(_) if whole.unknown() => {
            Err(("not measured", "the runs' writes were not measured".into()))
        }
        _ => Err(("", "the project wrote nothing in these days".into())),
    }
}

//! Makes the rows from the document, once for each document and choice, so drawing adds nothing
//! up.

use super::folders::{Folder, folders};
use super::life::{self, Why};
use super::rows::{Amount, RANGES, Row, What, place, together};
use crate::cx::{Cx, Gap};
use crate::model::sum::{Ratio, Sum, ratio};
use crate::model::totals::{Range, days, grouped, outcomes, total};
use fastgate_status::{Commands, TargetDay};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

struct Build<'a> {
    cx: &'a Cx<'a>,
    c: &'a Commands,
    /// Why no size of a build folder is known.
    gap: Option<Gap>,
}

/// Every row in order: the projects, the one storing most first, and the rows
/// that make them add up to the whole disk.
pub(super) fn rows(cx: &Cx<'_>) -> Result<Vec<Row>, Gap> {
    let c = cx.commands()?;
    let (held, gap) = match folders(cx) {
        Ok(held) => (held, None),
        Err(gap) => (Vec::new(), Some(gap)),
    };
    let b = Build { cx, c, gap };
    let mut rows = b.projects(held);
    let counted = cx.disks().is_ok_and(|d| {
        let home = life::home(d);
        home.is_ok_and(|v| !v.days.is_empty())
    });
    if !rows.is_empty() || counted {
        rows.extend(b.below());
    }
    b.shares(&mut rows);
    Ok(rows)
}

impl Build<'_> {
    fn projects(&self, held: Vec<Folder>) -> Vec<Row> {
        let mut by: BTreeMap<Option<String>, Vec<Folder>> = BTreeMap::new();
        for folder in held {
            by.entry(folder.project.clone()).or_default().push(folder);
        }
        let nobody = by.remove(&None);
        let month = days(self.c, None, Range::Month.window());
        let mut ids: BTreeSet<String> = month.map(|d| d.project.clone()).collect();
        ids.extend(by.keys().flatten().cloned());
        self.ranked(by, ids, nobody)
    }

    fn ranked(
        &self,
        mut by: BTreeMap<Option<String>, Vec<Folder>>,
        mut ids: BTreeSet<String>,
        nobody: Option<Vec<Folder>>,
    ) -> Vec<Row> {
        let storage = self
            .cx
            .storage()
            .map(|s| s.projects.as_slice())
            .unwrap_or_default();
        let places: BTreeMap<_, _> = storage
            .iter()
            .enumerate()
            .map(|(i, p)| (p.project.as_str(), i))
            .collect();
        ids.extend(places.keys().map(|id| id.to_string()));
        let shown = ids.into_iter().filter(|id| self.cx.shows(id));
        let mut rows: Vec<Row> = shown
            .map(|id| {
                let own = by.remove(&Some(id.clone())).unwrap_or_default();
                let mut row = self.project(&id, own);
                row.stored = places.get(id.as_str()).copied();
                row
            })
            .collect();
        let at = place(self.cx.scope.range);
        let size = |a: &Amount| Reverse(a.bytes().unwrap_or(0));
        rows.sort_by_key(|r| {
            (
                Reverse(r.stored.and_then(|i| storage[i].bytes)),
                size(&r.wrote[at]),
                size(&r.wrote[2]),
                size(&r.folders),
            )
        });
        let all = self.cx.scope.project.is_none();
        rows.extend(nobody.filter(|_| all).map(|own| Row {
            folders: size_of(&own),
            held: self.held(own),
            ..plain(
                What::Nobody,
                "no project known",
                [Amount::Not, Amount::Not, Amount::Not],
            )
        }));
        rows
    }

    fn project(&self, id: &str, own: Vec<Folder>) -> Row {
        let range = self.cx.scope.range;
        let window = range.window();
        let wrote = RANGES.map(|r| total(days(self.c, Some(id), r.window())).written);
        let went = outcomes(self.c, Some(id), window);
        // A stopped run wrote too, so its bytes are in the sum that this count divides.
        let runs = went.runs() + went.interrupted;
        let own_days = || days(self.c, Some(id), window);
        Row {
            runs: Some(runs),
            reused: total(own_days()).reused,
            a_run: ratio(&wrote[place(range)], &Sum::exactly(runs)),
            folders: match &self.gap {
                Some(gap) => Amount::Unknown(gap.why().to_owned()),
                None if own.is_empty() => Amount::Not,
                None => size_of(&own),
            },
            targets: wrote_by(own_days(), |d| d.target.clone()),
            trees: wrote_by(own_days(), |d| self.cx.facts.names.worktree(&d.worktree)),
            held: self.held(own),
            ..plain(
                What::Project(id.to_owned()),
                &self.cx.facts.names.project(id),
                wrote.map(Amount::Of),
            )
        }
    }

    fn held(&self, mut own: Vec<Folder>) -> Vec<(String, Folder)> {
        own.sort_by_key(|folder| folder.idle.is_none());
        let named = |folder: Folder| (self.cx.facts.names.worktree(&folder.path), folder);
        own.into_iter().map(named).collect()
    }

    /// The other projects under a filter, what no run wrote, and the whole disk.
    fn below(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if let Some(shown) = self.cx.scope.project.as_deref() {
            let others = |w| days(self.c, None, w).filter(|d| d.project != shown);
            let wrote = RANGES.map(|r| Amount::Of(total(others(r.window())).written));
            let month = others(Range::Month.window());
            let names: BTreeSet<&str> = month.map(|d| d.project.as_str()).collect();
            if !names.is_empty() {
                let what = What::Others(names.len());
                rows.push(plain(what, "other projects", wrote));
            }
        }
        rows.push(plain(
            What::Rest,
            "everything else",
            RANGES.map(|r| self.rest(r)),
        ));
        rows.push(plain(
            What::Whole,
            &self.disk_name(),
            RANGES.map(|r| self.whole(r)),
        ));
        rows
    }

    /// Named when there are more disks, because then it is not all of them.
    fn disk_name(&self) -> String {
        let disk = self.cx.disks().ok().and_then(life::among_more);
        disk.map_or("the whole disk".into(), |disk| {
            format!("the whole of {}", disk.name)
        })
    }

    fn whole(&self, range: Range) -> Amount {
        let (w, time) = (range.window(), &self.cx.facts.time);
        let found = self.cx.disks().map_err(|gap| gap.why().to_owned());
        let found = found.and_then(life::home).and_then(|disk| {
            let took = life::took(disk, time, w).ok_or(life::NOT_YET)?;
            let late = life::late(disk, self.c, time, w);
            Ok(Amount::of(took.bytes, took.floor || late.is_some()))
        });
        found.unwrap_or_else(Amount::Unknown)
    }

    /// The whole disk where it can be held against the runs.
    fn beside(&self, range: Range) -> Result<u64, Why> {
        life::beside(self.cx, range.window()).map(|took| took.bytes)
    }

    fn rest(&self, range: Range) -> Amount {
        let ours = total(days(self.c, None, range.window())).written;
        match life::part(&ours, self.beside(range)) {
            Ok((ours, whole)) => Amount::About(whole - ours),
            Err((_, why)) => Amount::Unknown(why),
        }
    }

    fn shares(&self, rows: &mut [Row]) {
        let range = self.cx.scope.range;
        let whole = self.beside(range);
        for row in rows {
            row.share = match &row.wrote[place(range)] {
                Amount::Of(sum) => life::part(sum, whole.clone()),
                Amount::About(bytes) => life::part(&Sum::exactly(*bytes), whole.clone()),
                Amount::Unknown(why) => Err(("not known", why.clone())),
                Amount::Not => Err(("", String::new())),
            };
        }
    }
}

/// What each target or worktree wrote, the one that wrote most first.
fn wrote_by<'a>(
    days: impl Iterator<Item = &'a TargetDay>,
    name: impl Fn(&TargetDay) -> String,
) -> Vec<(String, Sum)> {
    let by = grouped(days, name).into_iter().filter(|(_, t)| t.runs > 0);
    let mut by: Vec<(String, Sum)> = by.map(|(name, t)| (name, t.written)).collect();
    by.sort_by_key(|(_, sum)| Reverse(sum.known));
    by
}

fn size_of(own: &[Folder]) -> Amount {
    Amount::Of(together(own.iter().map(Folder::sum)))
}

/// A row with nothing but its name and its bytes.
fn plain(what: What, name: &str, wrote: [Amount; 3]) -> Row {
    Row {
        what,
        stored: None,
        name: name.to_owned(),
        wrote,
        share: Err(("", String::new())),
        runs: None,
        reused: 0,
        a_run: Ratio::Unknown,
        folders: Amount::Not,
        targets: Vec::new(),
        trees: Vec::new(),
        held: Vec::new(),
    }
}

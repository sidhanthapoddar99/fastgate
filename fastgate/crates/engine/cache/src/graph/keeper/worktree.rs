//! What the files of a worktree are, as a list that is stored as its difference from the one before,
//! and which work each of its targets used last. Neither decides anything.

use super::super::numbers::Kind;
use super::super::row::Over;
use super::super::work::{Work, first_half, new_name};
use super::Keeper;
use crate::files::Files;
use fastgate_graph::{
    Answer, Name, NewName, NewSnapshot, Piece, Print, RunGraph, Snapshot, Trouble, Worktree,
};
use std::collections::{HashMap, HashSet};

/// The name under which a worktree keeps what stands for the look that its list was made from.
const LOOK: &[u8] = b"files";

/// The lists that this process has stored, by what stands for the look that each was made from.
#[derive(Default)]
pub(in crate::graph) struct Lists {
    of: HashMap<Print, Snapshot>,
    last: Option<Snapshot>,
    pub(in crate::graph) moves: HashMap<(Snapshot, Snapshot), Vec<(Name, bool)>>,
}

impl Keeper {
    /// Says which of `works` a run in the worktree used last, and what its files were. Where all of
    /// them are known and the run judged none, nothing is written. A work that the graph does not
    /// know is left out.
    pub(in crate::graph) fn here(&mut self, over: &Over, works: &[Work]) -> Answer<()> {
        let last = self.graph.worktree(over.checkout)?;
        let used: HashSet<Print> = last.iter().flat_map(|it| &it.used).map(|u| u.1).collect();
        let new = works.iter().filter(|work| !used.contains(&work.print));
        let mut new: Vec<&Work> = new.collect();
        if new.is_empty() && self.lists.last.is_none() {
            return Ok(());
        }
        let prints: Vec<Print> = new.iter().map(|work| work.print).collect();
        let known = self.graph.find(&prints)?;
        let mut known = known.iter().map(Option::is_some);
        new.retain(|_| known.next() == Some(true));
        if new.is_empty() && self.lists.last.is_none() {
            return Ok(());
        }
        let snapshot = self.list_of(over, false)?;
        let names = new.iter().map(|work| {
            let scope = &work.scope;
            new_name(scope.kind, scope.name.as_bytes())
        });
        let look = new_name(Kind::Look, LOOK);
        let names = self.numbers(names.chain([look]).collect())?;
        let prints = new.iter().map(|work| work.print);
        let used = names.into_iter();
        let used = used.zip(prints.chain([over.look()]));
        self.graph.add(&Piece {
            worktrees: vec![Worktree {
                path: over.checkout,
                snapshot,
                used: used.collect(),
            }],
            ..Piece::default()
        })?;
        Ok(())
    }

    /// The list of the files as the look of `over` found them. A file that it did not read stays as
    /// the list before has it.
    pub(super) fn list_of(&mut self, over: &Over, explain: bool) -> Answer<Snapshot> {
        let look = over.look();
        if let Some(list) = self.lists.of.get(&look) {
            return Ok(*list);
        }
        let before = match self.lists.last {
            Some(last) => Some((last, false)),
            None => self.last_list(over.checkout, look)?,
        };
        let list = match before {
            Some((list, true)) => list,
            before => self.new_list(&over.files, before.map(|(list, _)| list), explain)?,
        };
        self.lists.of.insert(look, list);
        self.lists.last = Some(list);
        Ok(list)
    }

    /// The last list of a worktree, and whether `look` made it.
    fn last_list(&mut self, path: Print, look: Print) -> Answer<Option<(Snapshot, bool)>> {
        let Some(last) = self.graph.worktree(path)? else {
            return Ok(None);
        };
        let name = self.graph.numbers(&[new_name(Kind::Look, LOOK).print])?;
        let made_it = |used: &(Name, Print)| Some(used.0) == name[0] && used.1 == look;
        Ok(Some((last.snapshot, last.used.iter().any(made_it))))
    }

    /// Stores how `files` differ from the list `parent`, or all of them when there is none.
    fn new_list(
        &mut self,
        files: &Files,
        parent: Option<Snapshot>,
        explain: bool,
    ) -> Answer<Snapshot> {
        let old = parent.map(|list| self.graph.contents(list)).transpose()?;
        let old = old.into_iter().flatten().collect();
        let moved = moved(&old, self.named(files)?);
        if let Some(parent) = parent.filter(|_| moved.is_empty()) {
            return Ok(parent);
        }
        let changes = parent.filter(|_| explain).and_then(|was| {
            crate::graph::changes::additions(&old, &moved).map(|paths| (was, paths))
        });
        let list = NewSnapshot {
            parent,
            files: moved,
        };
        let added = self.things(&Piece {
            snapshots: vec![list],
            ..Piece::default()
        })?;
        let list = added.snapshots.first().copied();
        let list = list.ok_or(Trouble::Unknown("snapshot"))?;
        if let Some((was, paths)) = changes {
            self.lists.moves.insert((was, list), paths);
        }
        Ok(list)
    }

    /// Each of `files` with its content, and `None` for one that the look did not read. Of those
    /// that the graph does not know, only the ones with a content get a name.
    fn named(&mut self, files: &Files) -> Answer<Vec<(Name, Option<Print>)>> {
        let files = files.contents().map(|(path, content)| {
            let path = path.as_os_str().as_encoded_bytes();
            (new_name(Kind::File, path), content.as_ref().map(first_half))
        });
        let files: Vec<(NewName, Option<Print>)> = files.collect();
        let prints: Vec<Print> = files.iter().map(|(name, _)| name.print).collect();
        // A checkout has thousands, and most are known. A look at them holds nobody up.
        let known = self.graph.numbers(&prints)?;
        let mut names = Vec::new();
        let mut new = Vec::new();
        for ((name, content), known) in files.into_iter().zip(known) {
            match known {
                Some(known) => names.push((known, content)),
                None if content.is_some_and(|it| it != Print::ABSENT) => new.push((name, content)),
                None => {}
            }
        }
        if !new.is_empty() {
            let (new, contents): (Vec<NewName>, Vec<_>) = new.into_iter().unzip();
            names.extend(self.numbers(new)?.into_iter().zip(contents));
        }
        Ok(names)
    }
}

/// What a list says beside the `old` one: each file whose content is another one, and with zeros
/// each that is gone. A file without a content was not read, so it stays as it was.
pub(in crate::graph) fn moved(
    old: &HashMap<Name, Print>,
    files: Vec<(Name, Option<Print>)>,
) -> Vec<(Name, Print)> {
    let mut gone: HashSet<Name> = old.keys().copied().collect();
    let mut moved = Vec::new();
    for (name, content) in files {
        gone.remove(&name);
        let had = old.get(&name).copied().unwrap_or(Print::ABSENT);
        moved.extend(content.filter(|it| *it != had).map(|it| (name, it)));
    }
    moved.extend(gone.into_iter().map(|name| (name, Print::ABSENT)));
    moved
}

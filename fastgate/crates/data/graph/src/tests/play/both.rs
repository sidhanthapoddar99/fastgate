//! The graph and the judge side by side. Every call goes to both, and their answers must be equal.

use crate::model::*;
use crate::tests::judge::Judge;
use crate::{Answer, Folded, Graph, RunGraph};
use tempfile::TempDir;

pub(in crate::tests) struct Both {
    pub(in crate::tests) folder: TempDir,
    pub(in crate::tests) graph: Graph,
    pub(in crate::tests) judge: Judge,
}

impl Both {
    pub(in crate::tests) fn new() -> Self {
        let folder = crate::tests::folder();
        Self {
            graph: Graph::open(folder.path()).expect("a new graph"),
            judge: Judge::new(),
            folder,
        }
    }

    pub(in crate::tests) fn reopen(&mut self) {
        self.graph = Graph::open(self.folder.path()).expect("the graph again");
    }

    /// Puts everything into the packed files and opens them anew.
    pub(in crate::tests) fn settle(&mut self) {
        assert_eq!(self.fold(&|| false).expect("a fold"), Folded::Done);
        self.reopen();
    }
}

/// Fails with the first place where two answers part, because they can be long.
pub(in crate::tests) fn same<T: PartialEq + std::fmt::Debug>(call: &str, ours: &T, judged: &T) {
    if ours != judged {
        let (ours, judged) = (format!("{ours:?}"), format!("{judged:?}"));
        let pairs = ours.bytes().zip(judged.bytes());
        let at = pairs
            .take_while(|(a, b)| a == b)
            .count()
            .saturating_sub(300);
        let part = |text: &str| text.chars().skip(at).take(600).collect::<String>();
        let (ours, judged) = (part(&ours), part(&judged));
        panic!("{call} is not what the judge says\n  ours: {ours}\njudged: {judged}");
    }
}

/// The same answer from both, in the graph's words.
macro_rules! both {
    ($self:ident.$call:ident($($with:expr),*)) => {{
        let ours = $self.graph.$call($($with),*).expect(stringify!($call));
        let judged = $self.judge.$call($($with),*).expect("the judge answers");
        same(stringify!($call), &ours, &judged);
        Ok(ours)
    }};
}

impl RunGraph for Both {
    fn add(&mut self, piece: &Piece) -> Answer<Added> {
        both!(self.add(piece))
    }
    fn find(&mut self, works: &[Print]) -> Answer<Vec<Option<Work>>> {
        both!(self.find(works))
    }
    fn accept(&mut self, chosen: &[Chosen]) -> Answer<Vec<bool>> {
        both!(self.accept(chosen))
    }
    fn entries(&mut self, set: NameSet) -> Answer<Vec<Entry>> {
        both!(self.entries(set))
    }
    fn detail(&mut self, detail: Detail) -> Answer<(u16, Vec<u8>)> {
        both!(self.detail(detail))
    }
    fn numbers(&mut self, names: &[Print]) -> Answer<Vec<Option<Name>>> {
        both!(self.numbers(names))
    }
    fn text(&mut self, name: Name) -> Answer<(u8, Vec<u8>)> {
        both!(self.text(name))
    }
    fn walk(&mut self, from: &[Name], way: Way) -> Answer<Vec<Name>> {
        both!(self.walk(from, way))
    }
    fn worktrees(&mut self) -> Answer<Vec<Worktree>> {
        both!(self.worktrees())
    }
    fn worktree(&mut self, path: Print) -> Answer<Option<Worktree>> {
        both!(self.worktree(path))
    }
    fn contents(&mut self, at: Snapshot) -> Answer<Vec<(Name, Print)>> {
        both!(self.contents(at))
    }
    fn fold(&mut self, stop: &dyn Fn() -> bool) -> Answer<Folded> {
        both!(self.fold(stop))
    }
}

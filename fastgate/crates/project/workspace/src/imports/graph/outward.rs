//! Where the tests leave the files that count for them.

use super::{Edge, Reach, Step, Why};
use crate::imports::{file_name, folder};
use std::collections::{BTreeSet, VecDeque};

/// The file whose import led to a node, and its line.
type Said = (usize, usize);

impl Reach {
    /// Each import by which `tests`, or what they load, leave the files that `counts` has. The walk
    /// ends there, because what stands behind such a file is no matter of these tests before the
    /// file itself is one.
    ///
    /// It follows no text that names a file and no program that a test starts, and it leaves out
    /// an import that can mean several files. Each of them can lead to a file that no test loads.
    pub fn outward(&self, tests: &BTreeSet<String>, counts: impl Fn(&str) -> bool) -> Vec<Step> {
        let starts = tests.iter().filter_map(|test| self.tests.get(test));
        let starts = starts.flat_map(|test| test.start.iter().copied());
        let mut seen = vec![false; self.graph.edges.len()];
        let mut outside = vec![0u8; self.paths.names.len()];
        let mut next: VecDeque<(usize, Said)> = starts.map(|at| (at, (at, 0))).collect();
        let mut left = Vec::new();
        while let Some((from, said)) = next.pop_front() {
            if std::mem::replace(&mut seen[from], true) {
                continue;
            }
            for edge in &self.graph.edges[from] {
                let said = if self.is_file(from) {
                    (from, edge.line)
                } else {
                    said
                };
                match edge.why {
                    Why::Names | Why::Starts => {}
                    Why::Import | Why::Builds
                        if self.is_outside_cached(edge.to, &counts, &mut outside) =>
                    {
                        let sure = !self.is_file(from) || self.means_one(from, edge);
                        left.extend(sure.then(|| self.step(said, edge.to)));
                    }
                    _ => next.push_back((edge.to, said)),
                }
            }
        }
        left
    }

    /// The nodes behind the files are groups.
    fn is_file(&self, node: usize) -> bool {
        node < self.paths.names.len()
    }

    fn is_outside_cached(
        &self,
        node: usize,
        counts: &impl Fn(&str) -> bool,
        cache: &mut [u8],
    ) -> bool {
        if !self.is_file(node) {
            return false;
        }
        match cache[node] {
            1 => false,
            2 => true,
            _ => {
                let out = !counts(&self.paths.names[node]);
                cache[node] = if out { 2 } else { 1 };
                out
            }
        }
    }

    /// Whether the line of `edge` leads to no module of the same name in another folder.
    fn means_one(&self, from: usize, edge: &Edge) -> bool {
        let (place, name) = module(&self.paths.names[edge.to]);
        let line = self.graph.edges[from]
            .iter()
            .filter(|other| other.line == edge.line && self.is_file(other.to));
        let mut others = line.map(|other| module(&self.paths.names[other.to]));
        !others.any(|(at, other)| other == name && at != place)
    }

    fn step(&self, (from, line): Said, to: usize) -> Step {
        Step {
            from: self.paths.names[from].clone(),
            line,
            why: Why::Import,
            to: self.paths.names[to].clone(),
        }
    }
}

/// The folder and the name of the module that a file is. Python calls a package by its folder.
pub(in crate::imports) fn module(path: &str) -> (&str, &str) {
    let path = path.strip_suffix("/__init__.py").unwrap_or(path);
    let name = file_name(path);
    let stem = name.split('.').next().unwrap_or(name);
    (folder(path), stem)
}

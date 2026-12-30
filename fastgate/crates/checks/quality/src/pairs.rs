//! Evidence for pairs comes only from commits touching at most thirty code files.

use crate::{Pair, Place};
use std::collections::HashMap;

pub(super) struct Pairs {
    changes: Vec<usize>,
    common: HashMap<[usize; 2], usize>,
}

impl Pairs {
    pub(super) fn new(files: usize) -> Self {
        Self {
            changes: vec![0; files],
            common: HashMap::new(),
        }
    }

    pub(super) fn commit(&mut self, paths: &mut Vec<usize>, deleted: usize, places: &[Place]) {
        if paths.len() + deleted > 30 {
            return;
        }
        paths.retain(|&i| !door(&places[i]));
        paths.sort_unstable();
        for (at, &i) in paths.iter().enumerate() {
            self.changes[i] += 1;
            for &j in &paths[at + 1..] {
                if places[i].part != places[j].part {
                    *self.common.entry([i, j]).or_default() += 1;
                }
            }
        }
    }

    pub(super) fn finish(self, places: &[Place]) -> Vec<Pair> {
        let mut pairs = Vec::new();
        for (ids, together) in self.common {
            let changes = ids.map(|i| self.changes[i]);
            if together >= 8 && 2 * together >= changes[0].min(changes[1]) {
                pairs.push(Pair {
                    paths: ids.map(|i| places[i].path.clone()),
                    together,
                    changes,
                });
            }
        }
        // Compare together² / of without rounding either share.
        let score = |pair: &Pair| (pair.together as u128).pow(2);
        pairs.sort_unstable_by(|a, b| {
            (score(b) * a.of() as u128)
                .cmp(&(score(a) * b.of() as u128))
                .then_with(|| a.paths.cmp(&b.paths))
        });
        pairs
    }
}

fn door(place: &Place) -> bool {
    let path = place.path.as_str();
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    if matches!(file, "index.ts" | "index.js" | "__init__.py") {
        return true;
    }
    let top = match place.part.as_str() {
        "." => folder == "src",
        part => folder.strip_suffix("/src") == Some(part),
    };
    top && matches!(file, "lib.rs" | "main.rs" | "mod.rs")
}

impl Pair {
    pub fn of(&self) -> usize {
        self.changes[0].min(self.changes[1])
    }
}

//! What the last run found of each test's key, so the next one can say why a test keeps no pass:
//! which part of its key changed, and which files of its working folder. Nothing rests on it.

use super::super::call::Place;
use super::changed;
use crate::folder::LOOKED;
use fastgate_reuse::program::{Facts, Files};
use fastgate_run::CaseId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Looked {
    /// By the target and the test, because two targets may share a build folder.
    tests: BTreeMap<String, Facts>,
    folders: BTreeMap<String, Files>,
}

impl Looked {
    pub(super) fn new(folders: &BTreeMap<String, Files>) -> Self {
        Self {
            tests: BTreeMap::new(),
            folders: folders.clone(),
        }
    }

    pub(super) fn add(&mut self, place: &Place<'_>, id: &CaseId, facts: &Facts) {
        self.tests
            .insert(key_name(place.ctx.target, id), facts.clone());
    }

    /// The lines that say why each test of `run`, which has no pass under its key, has none, by
    /// what the last run found in this build folder, or in another one when this is the first here.
    /// Leaves what this run found for the next.
    pub(super) fn lines<'a>(
        self,
        place: &Place<'_>,
        run: impl Iterator<Item = &'a CaseId>,
    ) -> Vec<String> {
        let own = place.built.dir.with_file_name(LOOKED);
        let here = read(&own);
        let words = match here {
            Some(_) => changed::SINCE,
            None => changed::ELSEWHERE,
        };
        let all = place.built.dir.parent().and_then(Path::parent);
        let last = here
            .or_else(|| read(&newest(all?, &own)?))
            .unwrap_or_default();
        let run: Vec<String> = run.map(|id| key_name(place.ctx.target, id)).collect();
        let pairs = run
            .iter()
            .filter_map(|name| Some((last.tests.get(name)?, self.tests.get(name)?)));
        let lines = changed::lines(words, pairs, &last.folders, &self.folders);
        let mut kept = last;
        kept.tests.extend(self.tests);
        kept.folders.extend(self.folders);
        if let Ok(text) = serde_json::to_vec(&kept) {
            let _ = fastgate_base::fs::atomic::write_unflushed(&own, &text);
        }
        lines
    }
}

fn key_name(target: &str, id: &CaseId) -> String {
    format!("{target} {id}")
}

fn read(file: &Path) -> Option<Looked> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// What the last run in any build folder below `all` left, skipping `own`.
fn newest(all: &Path, own: &Path) -> Option<PathBuf> {
    let folders = std::fs::read_dir(all).ok()?.flatten();
    let files = folders.map(|folder| folder.path().join(LOOKED));
    let written = |file: &PathBuf| file.metadata().and_then(|meta| meta.modified()).ok();
    files
        .filter(|file| file != own && file.is_file())
        .max_by_key(written)
}

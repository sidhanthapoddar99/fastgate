//! Config loads in a process share an index listing. Only the names are cached.
//! The loader reads and verifies the effective bytes separately.
use super::{
    Repo,
    run::{git_input, git_started, git_with, nul_paths},
};
use fastgate_base::fs::inspect::Identity;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct RuleFiles {
    pub files: Vec<String>,
    pub hidden: Vec<String>,
    pub removed: Option<String>,
}

#[derive(PartialEq, serde::Serialize, serde::Deserialize)]
struct Source {
    root: PathBuf,
    index: Identity,
    paths: BTreeSet<String>,
    gitignore: Option<Identity>,
}

static LAST: Mutex<Option<(Source, RuleFiles)>> = Mutex::new(None);

/// Carry only names to workers. Each caller checks its own root, config paths, Git ignore
/// revision and index identity before taking them. File contents never cross this channel.
pub fn answers() -> Vec<u8> {
    let held = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    held.as_ref()
        .and_then(|answer| serde_json::to_vec(answer).ok())
        .unwrap_or_default()
}

pub fn receive(bytes: &[u8]) {
    if let Ok(previous) = serde_json::from_slice::<(Source, RuleFiles)>(bytes) {
        *LAST.lock().unwrap_or_else(PoisonError::into_inner) = Some(previous);
    }
}

impl Repo {
    pub(crate) fn rules(&self, paths: &BTreeSet<String>) -> fastgate_diag::Result<RuleFiles> {
        let root = self.top.join(&self.prefix);
        let input = self.index_identity().map(|index| Source {
            index,
            paths: paths.clone(),
            gitignore: Identity::of_plain_file(&root.join(".gitignore")),
            root,
        });
        let last = || LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, listed)) = last()
            .as_ref()
            .filter(|(key, _)| Some(key) == input.as_ref())
        {
            return Ok(listed.clone());
        }
        let mut listed = self.rule_files()?;
        let mut paths = paths.clone();
        paths.extend(listed.files.iter().cloned());
        listed.hidden = self.ignored_config(&paths)?;
        if let Some(input) = input
            && self.index_identity().as_ref() == Some(&input.index)
        {
            *last() = Some((input, listed.clone()));
        }
        Ok(listed)
    }

    /// The rule files that the index names, and one that is in conflict or that only HEAD still
    /// has, so a staged removal also withholds a pass. The names are relative to this project.
    /// Git never scans the work tree. One question for both, with `--with-tree`, has Git sort
    /// every file of HEAD into its index, which takes longer than these two side by side.
    fn rule_files(&self) -> fastgate_diag::Result<RuleFiles> {
        let root = self.top.join(&self.prefix);
        let pattern = ":(glob)**/.fastignore";
        let removed = [
            "diff-index",
            "--cached",
            "--diff-filter=D",
            "--name-only",
            "--relative",
            "-z",
            "HEAD",
            "--",
            pattern,
        ];
        let named = ["ls-files", "-t", "-z", "--cached", "--", pattern];
        let index = self.index.as_deref();
        // Without a commit yet, only the index can name a rule.
        let removed = git_started(&root, &removed, &[128], index)?;
        let named = git_with(&root, &named, &[], index)?;
        let mut listed = RuleFiles::default();
        for row in nul_paths(&named.stdout)? {
            if let Some(name) = row.strip_prefix("M ") {
                listed.removed = Some(name.to_string());
            } else if let Some((_, name)) = row.split_once(' ') {
                listed.files.push(name.to_string());
            }
        }
        if let Some(name) = nul_paths(&removed()?.stdout)?.pop() {
            listed.removed = Some(name);
        }
        Ok(listed)
    }

    /// Those of `paths` that Git ignores. A force-added config stays active even under a blanket
    /// ignore. The index only takes names out of the answer of the ignore rules, and Git reads it
    /// whole for that. So the rules alone are asked first, and the index only about what they name.
    fn ignored_config(&self, paths: &BTreeSet<String>) -> fastgate_diag::Result<Vec<String>> {
        let named = self.check_ignore(&["check-ignore", "--no-index", "-z", "--stdin"], paths)?;
        if named.is_empty() {
            return Ok(named);
        }
        self.check_ignore(&["check-ignore", "-z", "--stdin"], &named)
    }

    /// Those of `paths` that Git ignores, each relative to the project's main folder. No file has to
    /// be there.
    pub fn ignored_among(&self, paths: &BTreeSet<String>) -> fastgate_diag::Result<Vec<String>> {
        self.ignored_config(paths)
    }

    fn check_ignore<'p>(
        &self,
        words: &[&str],
        paths: impl IntoIterator<Item = &'p String>,
    ) -> fastgate_diag::Result<Vec<String>> {
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(b"./");
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        let out = git_input(&self.top.join(&self.prefix), words, &[1], &input)?;
        Ok(nul_paths(&out.stdout)?
            .into_iter()
            .map(|p| p.trim_start_matches("./").to_owned())
            .collect())
    }
}

#[cfg(test)]
mod tests;

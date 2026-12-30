//! Resolve paths inside a single file-backed suite. The runner and judge must agree even when
//! a tool reports more cases than it was asked for.

use super::Filter;
use crate::CaseId;
use fastgate_base::shell::quote;
use fastgate_workspace::config::{Run, RunKind, Suite, SuiteTool};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A path takes a whole file. Any other text still takes cases by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSelection {
    pub(super) texts: Vec<String>,
    paths: BTreeMap<String, BTreeSet<String>>,
}

impl FileSelection {
    fn new(texts: &[String], candidates: &[String]) -> Option<Self> {
        let mut paths = BTreeMap::new();
        for text in texts {
            let Some(path) = operand(text) else {
                continue;
            };
            let matches = candidates.iter().filter(|file| {
                if text.starts_with("./") {
                    Path::new(file).starts_with(path)
                } else {
                    contains(file, path)
                }
            });
            let files: BTreeSet<_> = matches.cloned().collect();
            if !files.is_empty() {
                paths.insert(text.clone(), files);
            }
        }
        (!paths.is_empty()).then(|| Self {
            texts: texts.to_vec(),
            paths,
        })
    }

    /// Only these files need to start, unless another text can name a case anywhere.
    pub fn only(&self) -> Option<Vec<String>> {
        (self.paths.len() == self.texts.len()).then(|| self.files())
    }

    /// Each chosen file once, even when two filters overlap.
    pub fn files(&self) -> Vec<String> {
        let files: BTreeSet<_> = self.paths.values().flatten().collect();
        files.into_iter().cloned().collect()
    }

    /// Any remaining name filters apply outside the chosen files.
    pub fn names(&self) -> Vec<String> {
        let names = self.texts.iter().filter(|t| !self.paths.contains_key(*t));
        names.cloned().collect()
    }

    pub(super) fn matches(&self, id: &CaseId) -> bool {
        self.texts.iter().any(|text| self.takes(text, id))
    }

    pub(super) fn takes(&self, text: &str, id: &CaseId) -> bool {
        let Some(files) = self.paths.get(text) else {
            return id.name().contains(text);
        };
        // A filename itself can hold spaces. Never match a path in the case's own name.
        let cuts = id.0.match_indices(' ').map(|(at, _)| &id.0[..at]);
        cuts.chain([id.0.as_str()]).any(|file| files.contains(file))
    }
}

/// A slash distinguishes a folder from a bare name. A filename can stand alone.
fn operand(text: &str) -> Option<&str> {
    let path = text
        .strip_prefix("./")
        .unwrap_or(text)
        .trim_end_matches('/');
    (!path.is_empty() && text.contains(['/', '.'])).then_some(path)
}

/// Whole components only, so 'src/math' never chooses 'src/math-old'.
fn contains(file: &str, path: &str) -> bool {
    file.match_indices(path).any(|(at, found)| {
        let rest = &file[at + found.len()..];
        (at == 0 || file[..at].ends_with('/')) && (rest.is_empty() || rest.starts_with('/'))
    })
}

/// Discover files only for a possible path or to explain a miss. A plain name hit costs no walk.
pub(crate) struct SuiteFiles<'a> {
    root: &'a Path,
    run: &'a Run,
    files: OnceCell<Vec<String>>,
}

impl<'a> SuiteFiles<'a> {
    pub(crate) fn new(root: &'a Path, run: &'a Run) -> Self {
        Self {
            root,
            run,
            files: OnceCell::new(),
        }
    }

    fn suite(&self) -> Option<&Suite> {
        let RunKind::Suite(suite) = &self.run.kind else {
            return None;
        };
        match suite.tool {
            SuiteTool::Pytest { .. }
            | SuiteTool::Bun { .. }
            | SuiteTool::Vitest { .. }
            | SuiteTool::Jest => Some(suite),
            SuiteTool::Cmake { .. } | SuiteTool::Dotnet { .. } => None,
        }
    }

    fn candidates(&self, texts: &[String]) -> &[String] {
        self.files.get_or_init(|| {
            let cwd = self.run.cwd.as_deref().unwrap_or(self.root);
            let Some(suite) = self.suite() else {
                return Vec::new();
            };
            suite.test_files(self.root, cwd, |file| {
                texts
                    .iter()
                    .any(|text| file.contains(operand(text).unwrap_or(text)))
            })
        })
    }

    pub(crate) fn resolve(&self, filter: &Filter) -> Option<Filter> {
        let Filter::Holds(texts) = filter else {
            return None;
        };
        if !texts.iter().any(|text| operand(text).is_some()) {
            return None;
        }
        FileSelection::new(texts, self.candidates(texts)).map(Filter::Files)
    }

    pub(crate) fn suggest(
        &self,
        filter: &Filter,
        target: &str,
        miss: &mut fastgate_diag::Diagnostic,
    ) {
        let Filter::Holds(texts) = filter else {
            return;
        };
        let fits = |file: &&String| texts.iter().any(|text| file.contains(text.as_str()));
        let candidates = self.candidates(texts);
        let mut files = candidates.iter().filter(fits).take(5).peekable();
        if files.peek().is_none() {
            return;
        }
        let mut command = format!("fastgate run {}", quote(target));
        for file in files {
            command.push_str(&format!(" --filter {}", quote(&format!("./{file}"))));
        }
        miss.cause
            .push_str(&format!(". Matching test paths: run `{command}`"));
        miss.next = Some(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_paths_select_each_file_once_and_names_still_count_separately() {
        let files = [
            "src/a folder/x.test.ts",
            "src/a folder/y.test.ts",
            "src/a folder-old/x.test.ts",
            "other/src/a folder/y.test.ts",
        ]
        .map(str::to_owned);
        let texts = ["./src/a folder", "x.test.ts"].map(str::to_owned);
        let chosen = FileSelection::new(&texts, &files).unwrap();
        let only = chosen.only().unwrap();
        assert_eq!(only.len(), 3);
        assert!(!only.contains(&files[3]));

        let texts = ["a folder/", "wanted", "gone"].map(str::to_owned);
        let mixed = FileSelection::new(&texts, &files).unwrap();
        assert_eq!(mixed.only(), None);
        assert_eq!(mixed.names(), ["wanted", "gone"]);
        let filter = Filter::Files(mixed);
        let cases = [
            CaseId(format!("{} anything", files[0])),
            CaseId(format!("{} wanted", files[2])),
        ];
        assert!(cases.iter().all(|case| filter.matches(case)));
        assert!(!filter.matches(&CaseId(format!("{} anything", files[2]))));
        assert_eq!(filter.unmatched(&cases, CaseId::name), ["gone"]);
    }
}

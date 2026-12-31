//! Resolve paths inside a single file-backed suite. The runner and judge must agree even when
//! a tool reports more cases than it was asked for.

use super::{Filter, Grain};
use crate::CaseId;
use fastgate_base::shell::quote;
use fastgate_workspace::config::{Run, RunKind, Suite, SuiteTool};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A path takes every case the tool finds at that place. Any other text still takes cases by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSelection {
    root: PathBuf,
    pub(super) texts: Vec<String>,
    paths: BTreeMap<String, BTreeSet<String>>,
    /// The project-relative files and folders matched across all visited entries, for tools that
    /// take exact file/folder operands.
    operands: BTreeSet<String>,
}

impl FileSelection {
    fn new(root: &Path, texts: &[String], entries: &[(String, usize, bool)]) -> Option<Self> {
        let mut paths = BTreeMap::new();
        let mut operands = BTreeSet::new();
        for text in texts {
            if operand(text).is_none() {
                continue;
            }
            let files: BTreeSet<_> = entries
                .iter()
                .filter(|(file, _, known)| *known && in_place(file, text))
                .map(|(file, _, _)| file.clone())
                .collect();
            if !files.is_empty() {
                for (entry, base_len, _) in entries {
                    if let Some(place) = place_prefix(entry, *base_len, text) {
                        operands.insert(place.to_owned());
                    }
                }
                paths.insert(text.clone(), files);
            }
        }
        (!paths.is_empty()).then(|| Self {
            root: root.to_path_buf(),
            texts: texts.to_vec(),
            paths,
            operands,
        })
    }

    /// Only these known files matched, unless another text can name a case anywhere.
    pub fn only(&self) -> Option<Vec<String>> {
        (self.paths.len() == self.texts.len()).then(|| self.files())
    }

    /// Exact project-relative file/folder operands when every filter text is a path, with nested
    /// duplicates collapsed. `None` when a name filter remains (which can match in any file).
    pub fn only_operands(&self) -> Option<Vec<String>> {
        if self.paths.len() != self.texts.len() {
            return None;
        }
        let has_ancestor = |place: &str| {
            place
                .match_indices('/')
                .any(|(at, _)| self.operands.contains(&place[..at]))
        };
        let compact = self
            .operands
            .iter()
            .filter(|place| !has_ancestor(place))
            .cloned()
            .collect();
        Some(compact)
    }

    /// Each known chosen file once, even when two filters overlap.
    pub fn files(&self) -> Vec<String> {
        let files: BTreeSet<_> = self.paths.values().flatten().collect();
        files.into_iter().cloned().collect()
    }

    /// The path texts that matched at least one known test file, in their given order.
    pub fn places(&self) -> Vec<String> {
        self.texts
            .iter()
            .filter(|t| self.paths.contains_key(*t))
            .cloned()
            .collect()
    }

    /// Any remaining name filters apply outside the chosen places.
    pub fn names(&self) -> Vec<String> {
        let names = self.texts.iter().filter(|t| !self.paths.contains_key(*t));
        names.cloned().collect()
    }

    pub(super) fn matches(&self, grain: Grain, id: &CaseId) -> bool {
        self.texts.iter().any(|text| self.takes(grain, text, id))
    }

    pub(super) fn takes(&self, grain: Grain, text: &str, id: &CaseId) -> bool {
        if !self.paths.contains_key(text) {
            return id.name().contains(text);
        }
        if grain == Grain::File {
            return in_place(&id.0, text);
        }
        // Ask the place first so a case outside it costs no look at the disk.
        let cuts = id.0.match_indices(' ').map(|(at, _)| &id.0[..at]);
        cuts.chain([id.0.as_str()])
            .any(|cut| in_place(cut, text) && self.root.join(cut).is_file())
    }
}

/// Whether `file`, a `/`-separated path from the project root, lies at the place `text` names:
/// from the root for `./x`, or at whole path components anywhere in `file`.
pub fn in_place(file: &str, text: &str) -> bool {
    match_end(file, text).is_some()
}

/// The byte offset in `entry` where the part matched by `text` ends, when `entry` lies at that
/// place.
fn match_end(entry: &str, text: &str) -> Option<usize> {
    let path = operand(text)?;
    if text.starts_with("./") {
        let rest = entry.strip_prefix(path)?;
        return (rest.is_empty() || rest.starts_with('/')).then_some(path.len());
    }
    let at = contains_at(entry, path)?;
    Some(at + path.len())
}

/// The prefix of `entry` up to at least `base_len` and the end of the part that `text` matches,
/// so an operand never steps above the group's own base folder.
fn place_prefix<'a>(entry: &'a str, base_len: usize, text: &str) -> Option<&'a str> {
    let end = match_end(entry, text)?;
    let end = end.max(base_len).min(entry.len());
    Some(&entry[..end])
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
fn contains_at(file: &str, path: &str) -> Option<usize> {
    let step = path.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(offset) = file[start..].find(path) {
        let at = start + offset;
        let rest = &file[at + path.len()..];
        if (at == 0 || file[..at].ends_with('/')) && (rest.is_empty() || rest.starts_with('/')) {
            return Some(at);
        }
        start = at + step;
    }
    None
}

/// Discover files only for a possible path or to explain a miss. A plain name hit costs no walk.
pub(crate) struct SuiteFiles<'a> {
    root: &'a Path,
    run: &'a Run,
    files: OnceCell<Vec<(String, usize, bool)>>,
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

    fn candidates(&self, texts: &[String]) -> &[(String, usize, bool)] {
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
        FileSelection::new(self.root, texts, self.candidates(texts)).map(Filter::Files)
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
        let fits = |(file, _, known): &&(String, usize, bool)| {
            *known && texts.iter().any(|text| file.contains(text.as_str()))
        };
        let candidates = self.candidates(texts);
        let mut files = candidates
            .iter()
            .filter(fits)
            .map(|(file, _, _)| file)
            .take(5)
            .peekable();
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

    fn touch(root: &Path, files: &[&str]) {
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
    }

    fn known(files: &[&str]) -> Vec<(String, usize, bool)> {
        files.iter().map(|f| ((*f).to_owned(), 0, true)).collect()
    }

    #[test]
    fn overlapping_paths_select_each_file_once_and_names_still_count_separately() {
        let dir = tempfile::tempdir().unwrap();
        let raw = [
            "src/a folder/x.test.ts",
            "src/a folder/y.test.ts",
            "src/a folder-old/x.test.ts",
            "other/src/a folder/y.test.ts",
        ];
        touch(dir.path(), &raw);
        let files = raw.map(str::to_owned);
        let entries = known(&raw);
        let texts = ["./src/a folder", "x.test.ts"].map(str::to_owned);
        let chosen = FileSelection::new(dir.path(), &texts, &entries).unwrap();
        let only = chosen.only().unwrap();
        assert_eq!(only.len(), 3);
        assert!(!only.contains(&files[3]));
        assert_eq!(chosen.places(), ["./src/a folder", "x.test.ts"]);
        assert_eq!(
            chosen.only_operands().unwrap(),
            ["src/a folder", "src/a folder-old/x.test.ts"]
        );

        let texts = ["a folder/", "wanted", "gone"].map(str::to_owned);
        let mixed = FileSelection::new(dir.path(), &texts, &entries).unwrap();
        assert_eq!(mixed.only(), None);
        assert_eq!(mixed.only_operands(), None);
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

    #[test]
    fn a_place_matches_any_existing_file_inside_it_and_never_a_parameter_text() {
        let dir = tempfile::tempdir().unwrap();
        touch(
            dir.path(),
            &[
                "tests/api/test_a.py",
                "tests/api/check_b.py",
                "tests/api/sub/c.case",
                "tests/api-old/test_x.py",
                "tests/other/test_o.py",
            ],
        );
        // Only test_a.py is in the known candidate list; check_b.py and sub/c.case are not.
        let entries = [
            ("tests/api/test_a.py".into(), 0, true),
            ("packages/y/tests/api/b.check.js".into(), 0, false),
            ("tests/api/sub/c.case".into(), 0, false),
            ("tests/api-old/test_x.py".into(), 0, true),
        ];
        let texts = ["./tests/api", "api/sub"].map(str::to_owned);
        let chosen = FileSelection::new(dir.path(), &["tests/api".into()], &entries).unwrap();
        assert_eq!(
            chosen.only_operands().unwrap(),
            ["packages/y/tests/api", "tests/api"]
        );
        let filter = Filter::Files(chosen);
        assert!(filter.matches(&CaseId("tests/api/check_b.py test_hidden".into())));
        assert!(filter.matches(&CaseId("tests/api/sub/c.case case".into())));
        assert!(!filter.matches(&CaseId("tests/api-old/test_x.py test_x".into())));
        // A parameter containing the folder path must not match a case in another file.
        assert!(!filter.matches(&CaseId(
            "tests/other/test_o.py test_x[/tests/api/ b]".into()
        )));
        // A tool that lists files compares the whole ID without touching disk.
        assert!(filter.takes(Grain::File, &CaseId("tests/api/any.case".into())));
        assert!(!filter.takes(Grain::File, &CaseId("tests/api-old/any.case".into())));

        let known_sub = known(&["tests/api/test_a.py", "tests/api/sub/c.case"]);
        let overlap = FileSelection::new(dir.path(), &texts, &known_sub).unwrap();
        assert_eq!(overlap.only_operands().unwrap(), ["tests/api"]);
        let overlap = Filter::Files(overlap);
        assert!(overlap.matches(&CaseId("tests/api/check_b.py test_hidden".into())));
        assert!(overlap.matches(&CaseId("tests/api/sub/c.case case".into())));
    }

    #[test]
    fn a_filter_above_the_groups_base_never_leaves_the_base() {
        let dir = tempfile::tempdir().unwrap();
        let api = [("tests/api/a.test.js".into(), "tests/api".len(), true)];
        let chosen = FileSelection::new(dir.path(), &["./tests".into()], &api).unwrap();
        assert_eq!(chosen.only_operands().unwrap(), ["tests/api"]);

        let pkg = [(
            "packages/web/tests/api/a.test.js".into(),
            "packages/web".len(),
            true,
        )];
        let above = FileSelection::new(dir.path(), &["./packages/".into()], &pkg).unwrap();
        assert_eq!(above.only_operands().unwrap(), ["packages/web"]);
        let below = FileSelection::new(dir.path(), &["tests/api".into()], &pkg).unwrap();
        assert_eq!(below.only_operands().unwrap(), ["packages/web/tests/api"]);

        // A sibling `-old` stays separate while a nested subfolder collapses under its ancestor.
        let nested = known(&["a/b/x.test.ts", "a/b-old/x.test.ts", "a/b/c/y.test.ts"]);
        let texts = ["./a/b", "./a/b-old", "./a/b/c"].map(str::to_owned);
        let dedup = FileSelection::new(dir.path(), &texts, &nested).unwrap();
        assert_eq!(dedup.only_operands().unwrap(), ["a/b", "a/b-old"]);
    }
}

//! One source read as rustc reads it, with each file that it brings in as code read the same way
//! after it, and the files that its doc macros name counted.

use super::reading::{self, Said};
use super::{Scanner, Source};
use fastgate_reuse::rust::docs::{self, Base, Macro, Named, PartialPath};
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Scanner<'_> {
    /// Reads `source` of the package in `folder`, then each file that it or those after it bring
    /// in as code.
    pub(super) fn source(&mut self, folder: &Path, source: Source) {
        let mut pending = vec![source];
        while let Some(source) = pending.pop() {
            if let Some(said) = self.open(&source) {
                self.parsed(folder, &source, &said, &mut pending);
            }
        }
    }

    /// What `source` says, `None` for one already read from the same folder, or that is not to be
    /// read.
    fn open(&mut self, source: &Source) -> Option<Arc<Said>> {
        let seen = (source.real.clone(), source.base.clone());
        if !self.sources.insert(seen) {
            return None;
        }
        if !source.real.starts_with(self.checkout) {
            // Rustdoc still reads it, so its content counts.
            self.add(&source.named);
            self.warn(&source.named, 1, "lies outside the checkout");
            return None;
        }
        let named = (source.named.clone(), source.real.clone());
        self.ahead
            .remove(&named)
            .unwrap_or_else(|| reading::said(&source.named, &source.real))
            .map_err(|why| self.warn(&source.named, 1, why))
            .ok()
    }

    fn parsed(&mut self, folder: &Path, source: &Source, said: &Said, pending: &mut Vec<Source>) {
        let named = &source.named;
        let found = match said {
            Said::Nothing => return,
            Said::Unlexed(line) => return self.warn(named, *line, "could not be lexed"),
            Said::Names(found) => found,
        };
        self.doubts(named, found);
        let at = (named.as_path(), found.line.unwrap_or(1));
        for module in &found.modules {
            self.follow(at, source.base.join(module), pending);
        }
        let matches = self.matches(named, &source.base, found);
        let files = found.files.iter().map(|(kind, from, path)| {
            let path = match from {
                Base::Source => source.base.join(path),
                Base::Package => folder.join(path),
            };
            (*kind, path)
        });
        for (kind, path) in files.chain(matches) {
            match kind {
                Macro::Code => self.follow(at, path, pending),
                Macro::Text => {
                    if let Some(file) = self.add(&path) {
                        self.markdown(folder, &source.base, &file);
                    }
                }
                Macro::Bytes => {
                    self.add(&path);
                }
            }
        }
    }

    /// Expand each pattern against this snapshot, even for a source whose text was
    /// already parsed. A later addition or removal then changes the set of exact inputs.
    fn matches(&mut self, source: &Path, base: &Path, found: &Named) -> Vec<(Macro, PathBuf)> {
        let mut matches = Vec::new();
        for path in &found.partial {
            let folder = base.join(&path.folder);
            let real = fastgate_base::path::canonical(&folder).ok();
            let inside = real.filter(|dir| dir != self.checkout && dir.starts_with(self.checkout));
            let Some((folder, listed)) = inside.zip(self.listed) else {
                self.unnamed(source, 1, "names a folder the scan cannot list");
                continue;
            };
            let files = listed(&folder).into_iter();
            let files = files.filter(|file| matches_path(&folder, file, path));
            matches.extend(files.map(|file| (path.kind, file)));
        }
        matches
    }

    /// Counts the file at `path`, which the source at `at` brings in as code, and reads it as a
    /// source after. Its relative paths begin in the folder of `path` as written, as in rustc.
    fn follow(&mut self, (source, line): (&Path, usize), path: PathBuf, pending: &mut Vec<Source>) {
        match self.add(&path).and_then(|real| Source::at(path, real)) {
            Some(code) => pending.push(code),
            None => self.warn(source, line, "names code the scan cannot read"),
        }
    }

    fn doubts(&mut self, path: &Path, found: &Named) {
        if let Some((why, line)) = found.unnamed {
            self.unnamed(path, line.unwrap_or(1), why);
        }
        if let Some(why) = found.unsure {
            self.warn(path, found.line.unwrap_or(1), why);
        }
    }

    pub(super) fn add(&mut self, path: &Path) -> Option<PathBuf> {
        let real = fastgate_base::path::canonical(path).ok()?;
        if fastgate_base::forbidden(path) || fastgate_base::forbidden(&real) || !real.is_file() {
            self.warn(path, 1, "cannot be inspected as a regular input");
            return None;
        }
        self.scan.files.insert(real.clone());
        Some(real)
    }

    /// The files that the examples of `file` read, a text that a source whose relative paths begin in
    /// `base` brings in. It can be Markdown for the docs, or anything else.
    fn markdown(&mut self, folder: &Path, base: &Path, file: &Path) {
        let text = match reading::text(file, file) {
            Ok(text) => text,
            Err(why) => return self.warn(file, 1, why),
        };
        let found = docs::perhaps_document(&text);
        self.doubts(file, &found);
        for dir in [Some(base), file.parent()].into_iter().flatten() {
            for (_, path) in self.matches(file, dir, &found) {
                self.add(&path);
            }
        }
        for (_, from, path) in found.files {
            match from {
                Base::Package => {
                    self.add(&folder.join(path));
                }
                Base::Source => {
                    // A doctest can be placed at the including source or the
                    // document. Count either existing spelling.
                    self.add(&base.join(&path));
                    if let Some(dir) = file.parent() {
                        self.add(&dir.join(path));
                    }
                }
            }
        }
    }
}

/// Both parts are literals, including any glob metacharacters in them.
fn matches_path(folder: &Path, file: &Path, path: &PartialPath) -> bool {
    let Ok(relative) = file.strip_prefix(folder) else {
        return false;
    };
    fastgate_base::path::slashes_cow(relative).is_some_and(|name| {
        name.strip_prefix(&path.prefix)
            .is_some_and(|rest| rest.ends_with(&path.suffix))
    })
}

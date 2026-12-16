//! One source read as rustc reads it, with each file that it brings in as code read the same way
//! after it, and the files that its doc macros name counted.

use super::{Scanner, Source};
use fastgate_reuse::rust::docs::{self, Base, Macro, Named};
use std::path::{Path, PathBuf};

impl Scanner<'_> {
    /// Reads `source` of the package in `folder`, then each file that it or those after it bring
    /// in as code.
    pub(super) fn source(&mut self, folder: &Path, source: Source) {
        let mut pending = vec![source];
        while let Some(source) = pending.pop() {
            if let Some(text) = self.open(&source) {
                self.parsed(folder, &source, &text, &mut pending);
            }
        }
    }

    /// The text of `source`, `None` for one already read from the same folder, or that is not to
    /// be read.
    fn open(&mut self, source: &Source) -> Option<String> {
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
        read(&source.named, &source.real)
            .map_err(|why| self.warn(&source.named, 1, why))
            .ok()
    }

    fn parsed(&mut self, folder: &Path, source: &Source, text: &str, pending: &mut Vec<Source>) {
        let named = &source.named;
        if !docs::mentions(text) {
            return;
        }
        let Some(found) = docs::named(text) else {
            return self.warn(named, line_of(text, "include"), "could not be lexed");
        };
        self.doubts(named, &found);
        let at = (named.as_path(), found.line.unwrap_or(1));
        for module in found.modules {
            self.follow(at, source.base.join(module), pending);
        }
        for (kind, from, path) in found.files {
            let path = match from {
                Base::Source => source.base.join(path),
                Base::Package => folder.join(path),
            };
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

    /// The files that the examples of the Markdown document `file` read, which a source whose
    /// relative paths begin in `base` brings in as doc text.
    fn markdown(&mut self, folder: &Path, base: &Path, file: &Path) {
        let text = match read(file, file) {
            Ok(text) => text,
            Err(why) => return self.warn(file, 1, why),
        };
        let found = docs::document(&text);
        self.doubts(file, &found);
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

fn line_of(text: &str, word: &str) -> usize {
    text.lines()
        .position(|s| s.contains(word))
        .map_or(1, |i| i + 1)
}

/// The text of the file `named`, whose real path is `real`. Either name can mark a credential file.
fn read(named: &Path, real: &Path) -> Result<String, &'static str> {
    if fastgate_base::forbidden(named) || fastgate_base::forbidden(real) {
        return Err("is a credential file, which fastgate never opens");
    }
    std::fs::read_to_string(real).map_err(|_| "cannot be read")
}

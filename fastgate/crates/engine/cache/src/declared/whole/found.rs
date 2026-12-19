//! The ignored or listed files one comparison found, named in one go so a person settles them all
//! at once: the files of the key that a command wrote again with the bytes they held, and the
//! counted ignored files that appeared during a run.
//!
//! Equal ends cannot show that no other program changed a file and put it back while a test read
//! it, and that looks the same on every run, so each such file stores no pass unless the config
//! says who writes it.

use std::path::{Path, PathBuf};

/// How many files one list names. It counts the rest.
const BOUND: usize = 64;

/// Files one comparison found, in the order it met them.
#[derive(Debug, Default)]
pub struct FoundFiles {
    /// The files, relative to the checkout's top, up to the bound.
    pub files: Vec<PathBuf>,
    /// How many more there were past the bound.
    pub more: usize,
    /// The name that `[cache] exclude` takes to leave out the first of them that Git ignores.
    exclude: Option<String>,
}

impl FoundFiles {
    pub(super) fn add(&mut self, path: PathBuf) {
        match self.files.len() < BOUND {
            true => self.files.push(path),
            false => self.more += 1,
        }
    }

    /// Adds a file that Git ignores, whose `[cache] exclude` name `name` gives.
    pub(super) fn add_ignored(&mut self, path: PathBuf, name: impl FnOnce(&Path) -> String) {
        if self.exclude.is_none() {
            self.exclude = Some(name(&path));
        }
        self.add(path);
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// How many files the list found, named or counted.
    pub fn count(&self) -> usize {
        self.files.len() + self.more
    }

    /// The name that `[cache] exclude` takes to leave out the first file that Git ignores.
    pub fn exclude(&self) -> Option<&str> {
        self.exclude.as_deref()
    }

    /// Why the comparison stores no pass, when it found files put back.
    pub(super) fn why_put_back(
        &mut self,
        visible: &dyn Fn(&Path) -> Option<String>,
    ) -> Option<String> {
        let path = self.files.first()?;
        if self.files.iter().any(|path| visible(path).is_none())
            || self
                .exclude()
                .is_some_and(|name| visible(Path::new(name)).is_none())
        {
            // The caller builds rewrites suggestions from this list. A partial
            // list would suggest a fix that still leaves the refusal in place.
            *self = Self::default();
            return Some(
                "a protected input was rewritten during the command, so no pass is stored".into(),
            );
        }
        let first = path.display();
        let mut why = match self.count() - 1 {
            0 => format!(
                "`{first}` was written during the command and holds what it held before, so no \
                 pass is stored"
            ),
            1 => format!(
                "`{first}` and 1 more file were written during the command and hold what they \
                 held before, so no pass is stored"
            ),
            n => format!(
                "`{first}` and {n} more files were written during the command and hold what they \
                 held before, so no pass is stored"
            ),
        };
        if let Some(name) = &self.exclude {
            let them = if self.count() == 1 { "it" } else { "them" };
            why.push_str(&format!(
                ". If no test reads {them}, add `{name}` to `[cache] exclude`"
            ));
        }
        Some(why)
    }
}

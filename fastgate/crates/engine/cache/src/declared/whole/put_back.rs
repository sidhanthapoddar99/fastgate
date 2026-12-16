//! The files of the key that a command wrote again with the bytes they held. Equal ends cannot
//! show that no other program changed such a file and put it back while a test read it, and that
//! looks the same on every run, so each one stores no pass unless the config says who writes it.
//! One comparison names them all, so a person settles them in one go.

use std::path::{Path, PathBuf};

/// How many such files one comparison names. It counts the rest.
const BOUND: usize = 64;

/// The files one comparison found put back, in the order it met them.
#[derive(Debug, Default)]
pub struct PutBack {
    /// The files, relative to the checkout's top, up to the bound.
    pub files: Vec<PathBuf>,
    /// How many more there were past the bound.
    pub more: usize,
    /// The name that `[cache] exclude` takes to leave out the first such file that Git ignores.
    exclude: Option<String>,
}

impl PutBack {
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

    /// Why the comparison stores no pass, when it found a file put back.
    pub(super) fn why(&self) -> Option<String> {
        let first = self.files.first()?.display();
        let others = self.files.len() - 1 + self.more;
        let mut why = match others {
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
            let them = if others == 0 { "it" } else { "them" };
            why.push_str(&format!(
                ". If no test reads {them}, add `{name}` to `[cache] exclude`"
            ));
        }
        Some(why)
    }
}

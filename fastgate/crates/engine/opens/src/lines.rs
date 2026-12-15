//! What a library inside the recorded programs wrote down, as a record. macOS and Windows have no
//! way to make the system ask before each call, so a library that each program loads at its start
//! notes every call that names a path, after the call, in a file that all of them share.
//!
//! The file starts with the place of the next free byte. Each line then is one byte for its kind,
//! the path or the text, and a NUL byte. A writer takes its room first and writes the kind last, so
//! a program that was killed while it wrote leaves a line of kind 0, and the record is unsure.

use crate::rules::{Doubt, Rules};
use crate::{Opened, Scope};

/// How long the shared file is. A program that writes more is not worth the record. The library
/// makes it this long.
pub(crate) const SIZE: usize = 4 << 20;
/// The bytes before the first line.
pub(crate) const HEAD: usize = 8;

/// What a line says. The library writes the same bytes.
pub(crate) mod kind {
    /// The library started in a program.
    pub(crate) const LOADED: u8 = b'h';
    /// A program is about to start the one at this path.
    pub(crate) const STARTS: u8 = b'X';
    /// That start failed, so no program will load the library for it.
    pub(crate) const FAILED: u8 = b'f';
    /// Something was there.
    pub(crate) const THERE: u8 = b's';
    pub(crate) const MISSING: u8 = b'm';
    /// A folder that the program opened, so it can list its names.
    pub(crate) const LISTS: u8 = b'n';
    /// Something that the program opened, which it can list if it is a folder.
    pub(crate) const OPENED: u8 = b'd';
    /// The program changed or removed what was there.
    pub(crate) const CHANGES: u8 = b'w';
    /// The program made something where nothing was.
    pub(crate) const MAKES: u8 = b'c';
    /// What the program did cannot be held, for the reason in the line.
    pub(crate) const DOUBT: u8 = b'u';
}

/// The record that the lines in `map` add up to. `path` gives the path of a line as the record
/// keeps it, or `None` for one that names no file, such as a device.
pub(crate) fn read(
    map: &[u8],
    scope: Scope,
    path: &dyn Fn(&str) -> Result<Option<String>, Doubt>,
) -> Opened {
    let mut lines = Lines {
        rules: Rules::new(scope),
        loaded: 0,
        starts: 0,
        started: Vec::new(),
    };
    let done = lines.all(map, path);
    lines.rules.add(done.and_then(|()| lines.entered()));
    lines.rules.opened
}

struct Lines {
    rules: Rules,
    /// How many programs loaded the library, and how many were started.
    loaded: usize,
    starts: usize,
    started: Vec<String>,
}

impl Lines {
    fn all(
        &mut self,
        map: &[u8],
        path: &dyn Fn(&str) -> Result<Option<String>, Doubt>,
    ) -> Result<(), Doubt> {
        let next = map
            .first_chunk()
            .map(|next| u32::from_le_bytes(*next) as usize);
        let end = next.ok_or("the recorder left no record")? + HEAD;
        if end > map.len() {
            return Err("it opens more files than the recorder can note".into());
        }
        let mut at = HEAD;
        while at < end && !self.rules.is_unsure() {
            let (kind, rest) = map[at..end].split_first().expect("at lies before the end");
            let length = rest.iter().position(|byte| *byte == 0);
            let length = length.ok_or("a line of the recorder is cut short")?;
            let text = std::str::from_utf8(&rest[..length]);
            let text = text.map_err(|_| "it opens a path that is no text")?;
            at += length + 2;
            let done = self.line(*kind, text, path);
            self.rules.add(done);
        }
        Ok(())
    }

    fn line(
        &mut self,
        kind: u8,
        text: &str,
        path: &dyn Fn(&str) -> Result<Option<String>, Doubt>,
    ) -> Result<(), Doubt> {
        match kind {
            kind::LOADED => self.loaded += 1,
            kind::FAILED => self.starts = self.starts.saturating_sub(1),
            kind::DOUBT => return Err(text.to_owned()),
            0 => return Err("a program ended while the recorder wrote".into()),
            _ => {}
        }
        if !matches!(
            kind,
            kind::STARTS
                | kind::THERE
                | kind::MISSING
                | kind::LISTS
                | kind::OPENED
                | kind::CHANGES
                | kind::MAKES
        ) {
            return match kind {
                kind::LOADED | kind::FAILED => Ok(()),
                _ => Err("the recorder wrote a line that this fastgate does not know".into()),
            };
        }
        let Some(path) = path(text)? else {
            return Ok(());
        };
        let rules = &mut self.rules;
        match kind {
            kind::STARTS => {
                self.starts += 1;
                self.started.push(path.clone());
                rules.finds(path, true)
            }
            kind::THERE => rules.finds(path, true),
            kind::MISSING => rules.finds(path, false),
            kind::LISTS => rules.lists(path),
            // What it opened may be gone since, if it made it itself.
            kind::OPENED => match std::fs::metadata(&path) {
                Ok(found) if found.is_dir() => rules.lists(path),
                _ => rules.finds(path, true),
            },
            kind::CHANGES => rules.writes(&path, true),
            _ => rules.writes(&path, false),
        }
    }

    /// Whether the library was in every program that was started, so that it saw all they did.
    fn entered(&self) -> Result<(), Doubt> {
        if self.loaded == self.starts + 1 {
            return Ok(());
        }
        if self.loaded == 0 {
            return Err("the recorder could not enter the test program".into());
        }
        // The system's own programs refuse the library most often.
        let system = ["/bin/", "/sbin/", "/usr/", "/System/"];
        let started = self.started.iter();
        let shown = started
            .clone()
            .find(|path| system.iter().any(|at| path.starts_with(at)));
        match shown.or(self.started.first()) {
            Some(path) => Err(format!(
                "it starts `{path}`, which the recorder cannot enter"
            )),
            None => Err("a program loaded the recorder twice".into()),
        }
    }
}

#[cfg(test)]
mod tests;

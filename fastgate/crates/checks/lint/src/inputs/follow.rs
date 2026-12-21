//! One path, followed name by name and link by link.

use fastgate_base::fs::inspect;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

const MAX_LINKS: usize = 40;

/// The way to a file. The caller looks at each step, and says when one is a link.
pub(super) struct Follow {
    at: PathBuf,
    remaining: VecDeque<OsString>,
    links: usize,
}

impl Follow {
    pub(super) fn new(name: &Path) -> io::Result<Self> {
        Ok(Self {
            at: inspect::split_absolute(name)?.0.to_path_buf(),
            remaining: parts(name).collect(),
            links: 0,
        })
    }

    /// Takes the next name, and gives the path to it. None at the end.
    pub(super) fn step(&mut self) -> Option<&Path> {
        loop {
            let part = self.remaining.pop_front()?;
            if part != ".." {
                self.at.push(part);
                return Some(&self.at);
            }
            self.at.pop();
        }
    }

    /// Whether no name is left.
    pub(super) fn ended(&self) -> bool {
        self.remaining.is_empty()
    }

    /// Goes on through the link at the last step, which leads to `target`.
    pub(super) fn through(&mut self, target: PathBuf) -> io::Result<()> {
        self.links += 1;
        if self.links > MAX_LINKS {
            let why = "too many links in a native input path";
            return Err(io::Error::new(io::ErrorKind::InvalidData, why));
        }
        let target = fastgate_base::path::plain(target);
        self.at.pop();
        if target.is_absolute() {
            self.at = inspect::split_absolute(&target)?.0.to_path_buf();
        }
        for part in parts(&target).rev() {
            self.remaining.push_front(part);
        }
        Ok(())
    }
}

fn parts(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_owned()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    })
}

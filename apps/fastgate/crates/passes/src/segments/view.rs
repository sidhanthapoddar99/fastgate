//! The segments of the generation a store opened, listed once and opened newest first. A segment
//! published after the listing is not in the view; one removed after it stays readable through its
//! open descriptor. A file that is not a whole segment of this generation is left out and named,
//! never read.

use crate::Store;
use crate::disk::layout::is_segment_name;
use crate::error::At;
use fastgate_segment::Segment;
use std::fs::File;
use std::io;

/// A view of the store's segments, newest first.
pub struct Segments<'s> {
    pub(crate) store: &'s Store,
    pub(crate) open: Vec<Opened>,
    skipped: Vec<Skipped>,
}

pub(crate) struct Opened {
    pub(crate) name: String,
    pub(crate) segment: Segment<File>,
}

/// A file named like a segment that the view does not read, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub name: String,
    pub why: String,
}

impl Store {
    /// Lists and opens the segments of this handle's generation. Reading them takes no lock.
    pub fn segments(&self) -> fastgate_diag::Result<Segments<'_>> {
        let folder = &self.live.segments;
        let mut names: Vec<String> = folder
            .names()
            .at(folder.path(), "listed")?
            .into_iter()
            .filter(|name| is_segment_name(name))
            .collect();
        names.sort_unstable_by(|a, b| b.cmp(a));
        let mut view = Segments {
            store: self,
            open: Vec::with_capacity(names.len()),
            skipped: Vec::new(),
        };
        for name in names {
            view.add(name)?;
        }
        Ok(view)
    }
}

impl Segments<'_> {
    /// How many segments the view reads.
    pub fn len(&self) -> usize {
        self.open.len()
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// The files the view left out.
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    fn add(&mut self, name: String) -> fastgate_diag::Result<()> {
        let folder = &self.store.live.segments;
        let path = folder.join(&name);
        let file = match folder.open_file(&name) {
            Ok(Some(file)) => file,
            // Removed by a merge after the listing: its records are in the merged segment.
            Ok(None) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return self.skip(name, e.to_string());
            }
            Err(e) => return Err(e).at(&path, "opened"),
        };
        match Segment::open(file) {
            Ok(segment) if segment.generation() == self.store.generation() => {
                self.open.push(Opened { name, segment });
                Ok(())
            }
            Ok(segment) => {
                let why = format!("written for generation {}", segment.generation());
                self.skip(name, why)
            }
            Err(fastgate_segment::Error::Io(e)) if e.kind() != io::ErrorKind::UnexpectedEof => {
                Err(e).at(&path, "read")
            }
            Err(e) => self.skip(name, e.to_string()),
        }
    }

    fn skip(&mut self, name: String, why: String) -> fastgate_diag::Result<()> {
        self.skipped.push(Skipped { name, why });
        Ok(())
    }
}

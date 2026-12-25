//! Writing a piece: everything that can be read or checked is done before the write lock, and one
//! sync serves all who wait for one.

use super::files::Lock;
use super::writing::Writing;
use crate::format::table::{Keyed, Thing};
use crate::model::*;
use crate::{Answer, Graph};

impl Graph {
    pub(crate) fn write(&mut self, piece: &Piece) -> Answer<Added> {
        self.refresh()?;
        self.look_ahead(piece)?;
        let lock = Lock::Write.wait(&self.folder)?;
        self.refresh()?;
        let added = match self.write_locked(piece, false) {
            Err(trouble) if trouble.is_full() => {
                let blocks = only_blocks(piece);
                let added = self.write_locked(&blocks, true)?;
                Added {
                    only_blocks: true,
                    ..added
                }
            }
            other => other?,
        };
        drop(lock);
        if piece.must_last() {
            self.make_last()?;
        }
        Ok(added)
    }

    /// Reads what the write will ask for, so that the lock is not held while the disk is read.
    fn look_ahead(&self, piece: &Piece) -> Answer<()> {
        let prints = |prints: Vec<Print>| prints.into_iter().map(Print::key);
        let names = piece.names.iter().map(|n| n.print).collect();
        self.load(Keyed::Number(Thing::Name), prints(names))?;
        let sets = piece.sets.iter().map(|s| s.print).collect();
        self.load(Keyed::Number(Thing::Set), prints(sets))?;
        let details = piece.details.iter().map(|d| d.print).collect();
        self.load(Keyed::Number(Thing::Detail), prints(details))?;
        let ends = piece.ends.iter().map(|e| e.attempt);
        let ends = ends.chain(piece.waited.iter().map(|w| w.attempt));
        let starts = piece.starts.iter().map(|s| s.work);
        let works = ends.clone().map(|a| a.work).chain(starts).collect();
        self.load(Keyed::Work, prints(works))?;
        self.load(Keyed::Scope, prints(ends.map(|a| a.scope).collect()))
    }

    /// As [`Self::write`] once the write lock is held.
    pub(super) fn write_locked(&mut self, piece: &Piece, kept_room: bool) -> Answer<Added> {
        self.write_frame(kept_room, |writing| {
            writing.things(piece)?;
            writing.records(piece)
        })
    }

    /// Writes one frame with all that `say` puts into it, or nothing. The write lock is held.
    pub(super) fn write_frame(
        &mut self,
        kept_room: bool,
        say: impl FnOnce(&mut Writing<'_>) -> Answer<()>,
    ) -> Answer<Added> {
        let mut writing = Writing::new(self);
        say(&mut writing)?;
        let (out, added) = (writing.out, writing.added);
        if out.is_empty() {
            return Ok(added);
        }
        let frame = out.into_bytes();
        match kept_room {
            false => self.log.append(&[&frame])?,
            true => self.log.append_to_kept_room(&frame)?,
        }
        let taken = self.news.take(&frame);
        taken.ok_or_else(|| self.spoiled("what was just written"))?;
        Ok(added)
    }
}

/// What still has to be said when the disk is full: that something runs, that something failed,
/// and that an attempt is over. What was proved is lost, and that work runs again.
fn only_blocks(piece: &Piece) -> Piece {
    let failed = |end: &&End| match &end.how {
        How::Judged(outcome) => outcome.state != State::Green,
        _ => false,
    };
    let reds = piece.ends.iter().filter(failed).map(|e| e.attempt.scope);
    let ends = piece.ends.iter().map(|end| End {
        attempt: end.attempt,
        how: match end.how {
            How::Lost => How::Lost,
            _ => How::Stopped,
        },
    });
    Piece {
        reds: piece.reds.iter().copied().chain(reds).collect(),
        ends: ends.collect(),
        withdrawn: piece.withdrawn.clone(),
        starts: piece.starts.clone(),
        ..Piece::default()
    }
}

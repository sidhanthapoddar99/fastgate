//! The export as the view knows it: how far it got, and the zip it wrote. The program writes the
//! zip on a thread of its own; the Export page starts it and shows each step.

#[cfg(test)]
mod tests;

/// How far an export got: `done` of `of` files, in the part it writes now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub part: String,
    pub done: u64,
    pub of: u64,
}

/// The zip an export wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
    /// The secrets, paths and names taken out.
    pub taken_out: u64,
    /// The files left out, such as environment files.
    pub left_out: u64,
    /// Why the zip is not in Downloads, when it is not.
    pub note: Option<String>,
}

impl Written {
    /// Where the zip is, and why there when it is not in Downloads.
    pub(crate) fn said(&self) -> String {
        let wrote = format!("Wrote {}. Read it before you send it.", self.path);
        match &self.note {
            Some(note) => format!("{note} {wrote}"),
            None => wrote,
        }
    }
}

/// Where the export stands. Every change goes through [`Export::advance`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Export {
    #[default]
    NotStarted,
    /// The zip is being written; its last step, once one came.
    Writing(Option<Progress>),
    Wrote(Written),
    Failed(String),
}

/// What the person asked for or the program answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExportMove {
    Start,
    Step(Progress),
    Done(Result<Written, String>),
}

impl Export {
    /// Takes the move when it is allowed now, and says whether it was: one export at a time, and
    /// a step or an answer only while one is written.
    pub(crate) fn advance(&mut self, step: ExportMove) -> bool {
        let next = match (&*self, step) {
            (Self::NotStarted | Self::Wrote(_) | Self::Failed(_), ExportMove::Start) => {
                Self::Writing(None)
            }
            (Self::Writing(_), ExportMove::Step(progress)) => Self::Writing(Some(progress)),
            (Self::Writing(_), ExportMove::Done(Ok(written))) => Self::Wrote(written),
            (Self::Writing(_), ExportMove::Done(Err(why))) => Self::Failed(why),
            _ => return false,
        };
        *self = next;
        true
    }
}

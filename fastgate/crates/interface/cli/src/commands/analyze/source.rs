//! Where the runs come from: this machine's store, or another machine's export. What reads them
//! asks this and never which of the two it is.

use super::zip;
use crate::commands::report::redact;
use crate::frame::spec::Failure;
use clap::{Arg, ArgMatches, value_parser};
use fastgate_analytics::Reader;
use fastgate_analytics::commands::{self, Command};
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Kind {
    Store,
    Export,
}

/// The runs to read from.
pub(super) struct Source {
    /// `None` when nothing is kept yet.
    reader: Option<Reader>,
    /// The moment an answer counts back from: now, and for an export the end of its last run, so
    /// the same zip gives the same answer on every day.
    pub(super) now_ms: i64,
    pub(super) told: Told,
}

/// What an answer says of its source.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Told {
    pub(super) kind: Kind,
    pub(super) path: PathBuf,
    /// The tables and columns of an export that this version of fastgate does not know.
    pub(super) skipped: Vec<String>,
}

pub(super) fn from_arg() -> Arg {
    Arg::new("from")
        .long("from")
        .value_name("ZIP")
        .value_parser(value_parser!(PathBuf))
        .help("Read a zip that `fastgate export` wrote, here or on another machine [default: this machine's store]")
}

impl Source {
    pub(super) fn open(m: &ArgMatches) -> Result<Self, Failure> {
        match m.get_one::<PathBuf>("from") {
            Some(path) => Self::export(path),
            None => Self::store(),
        }
    }

    fn store() -> Result<Self, Failure> {
        let home = fastgate_store::locate()?.path;
        Ok(Self {
            reader: fastgate_analytics::timings::open_reader_at(&home)?,
            now_ms: i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX),
            told: Told {
                kind: Kind::Store,
                path: fastgate_store::Area::Store.path(&home),
                skipped: Vec::new(),
            },
        })
    }

    fn export(path: &Path) -> Result<Self, Failure> {
        let (reader, skipped) = zip::read(path, zip::LIMITS).map_err(|why| {
            let cause = format!("{} could not be read: {why}", path.display());
            Diagnostic::error(&USAGE, cause)
        })?;
        Ok(Self {
            now_ms: commands::newest_end(&reader)?.unwrap_or(0),
            reader: Some(reader),
            told: Told {
                kind: Kind::Export,
                path: path.to_owned(),
                skipped,
            },
        })
    }

    /// Reads from the store, or gives `T`'s empty value when nothing is kept yet.
    pub(super) fn ask<T: Default>(
        &self,
        read: impl FnOnce(&Reader) -> fastgate_diag::Result<T>,
    ) -> Result<T, Failure> {
        let found = self.reader.as_ref().map(read).transpose()?;
        Ok(found.unwrap_or_default())
    }

    /// The runs that started in `period`, oldest first: those of one project, or all.
    pub(super) fn runs(
        &self,
        project: Option<&str>,
        period: (i64, i64),
    ) -> Result<Vec<Command>, Failure> {
        let mut runs = self.ask(|reader| commands::started_in(reader, project, period))?;
        // An export hides where a worktree outside the exported checkout was. Two hidden ones look
        // the same and are not, so such a worktree is unknown.
        let hidden = |run: &&mut Command| run.worktree.contains(redact::PATH);
        runs.iter_mut()
            .filter(hidden)
            .for_each(|run| run.worktree.clear());
        Ok(runs)
    }
}

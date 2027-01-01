//! The warnings of `fastgate improve` as a run, a gate, `fastgate improve` and `fastgate doctor`
//! show them, and the one place that saves where an entry stands.

mod after;
mod set;
mod text;

pub(crate) use after::{Place, after, untold};
pub(crate) use set::{Choice, Named, kept_in, set};
pub(crate) use text::{ignored, lines, of_document};

use fastgate_analytics::insights::track;
use fastgate_diag::{Cost, level::Level};
use fastgate_status::{Tracked, ignored::with_list};
use fastgate_store::ProjectId;
use fastgate_workspace::config::IgnoreList;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One open warning. Every document has the same fields for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Warning {
    /// What `fastgate improve set` takes.
    pub id: String,
    pub code: String,
    pub level: Level,
    /// What it is about.
    pub subject: String,
    pub cost: Option<Cost>,
    /// What it cost when somebody ignored it. It costs at least twice as much now, so it is open.
    pub ignored_at: Option<Cost>,
    pub cause: String,
    /// The one thing to do.
    pub next: String,
}

impl Warning {
    /// `entry` as a warning to show. `None` when it is none, or when nobody has to see it now.
    pub(crate) fn of(entry: &Tracked) -> Option<Self> {
        let told = entry.told.as_ref().filter(|_| entry.warns())?;
        Some(Self {
            id: entry.id.clone(),
            code: entry.code().to_owned(),
            level: entry.level,
            subject: told.subject.clone(),
            cost: told.cost,
            ignored_at: entry.outgrown().map(|(then, _)| then),
            cause: told.cause.clone(),
            next: told.next.clone(),
        })
    }
}

/// Every open warning among `entries`: what makes a result doubtful first, then by its code.
pub(crate) fn open<'e>(entries: impl IntoIterator<Item = &'e Tracked>) -> Vec<Warning> {
    let mut open: Vec<_> = entries.into_iter().filter_map(Warning::of).collect();
    open.sort_by_cached_key(|one| {
        let sure = fastgate_diag::level::always_shown(&one.code).is_none();
        (sure, one.code.clone(), one.subject.clone())
    });
    open
}

/// The entries that the store at `home` follows for the project, as they stand with its file.
pub(crate) fn entries(
    home: &Path,
    project: &ProjectId,
    list: &IgnoreList,
) -> fastgate_diag::Result<Vec<Tracked>> {
    let entries = match fastgate_analytics::timings::open_reader_at(home)? {
        Some(reader) => track::read(&reader, project.as_str())?,
        None => Vec::new(),
    };
    Ok(entries_of(entries, list))
}

/// Whether `entry` is a warning that somebody ignores. A kind that is ignored whole is none.
pub(crate) fn is_ignored(entry: &Tracked) -> bool {
    entry.level == Level::Warning && !entry.is_kind() && entry.is_ignored()
}

/// The open warnings of the project that holds the current folder, and how many it ignores. None
/// outside a project, or where its config does not load.
pub(crate) fn here() -> (Vec<Warning>, usize) {
    let read = || {
        let (options, _) = crate::commands::load_args::process_options().ok()?;
        let loaded = fastgate_workspace::config::load(&options).ok()?;
        let project = crate::runview::project_id(&loaded).ok()?;
        let list = IgnoreList::read(&loaded.root).unwrap_or_default();
        entries(&fastgate_store::locate().ok()?.path, &project, &list).ok()
    };
    let all = read().unwrap_or_default();
    (open(&all), all.iter().filter(|one| is_ignored(one)).count())
}

fn entries_of(entries: Vec<track::Tracked>, list: &IgnoreList) -> Vec<Tracked> {
    let entries = with_list(entries, list).into_iter();
    entries.map(Tracked::from).collect()
}

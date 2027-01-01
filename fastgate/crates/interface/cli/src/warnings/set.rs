//! Where a person says how an entry stands. What holds for everybody who works on the project goes
//! into the project's own file, and the rest into the home's store.

use super::entries;
use fastgate_analytics::insights::{self, track};
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, Ignored, codes, level};
use fastgate_status::Tracked;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{IGNORED, IgnoreList, IgnoredEntry};
use fastgate_workspace::git::Repo;
use std::path::Path;
use track::Status;

/// Which entry it is.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Named<'a> {
    Key(&'a str),
    Id(&'a str),
    /// Every warning with this FG code.
    Code(&'a str),
}

/// How it stands from now on, and why it is ignored.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Choice<'a> {
    pub status: Status,
    pub reason: Option<&'a str>,
}

/// Saves `choice` for an entry of the project, whose checkout is at `root` when it is on this
/// computer, and gives the entry as it is now.
pub(crate) fn set(
    (home, project, root): (&Home, &ProjectId, Option<&Path>),
    named: Named<'_>,
    choice: Choice<'_>,
) -> fastgate_diag::Result<Tracked> {
    let list = match root {
        Some(root) => IgnoreList::read(root)?,
        None => IgnoreList::default(),
    };
    let all = entries(home.root(), project, &list)?;
    let keys: Vec<_> = all.iter().map(|one| one.key.clone()).collect();
    let entry = find(named, all)?;
    choice.fits(&entry)?;
    let saved = Saved {
        is_followed: keys.contains(&entry.key),
        home,
        project,
        root,
        list,
    };
    saved.keep(&entry, choice)?;
    let list = root.map(IgnoreList::read).transpose()?.unwrap_or_default();
    let now = entries(home.root(), project, &list)?;
    let now = now.into_iter().find(|one| one.key == entry.key);
    let now = now.unwrap_or_else(|| track::Tracked::new(entry.key.clone(), now_ms()).into());
    if now.is_ignored() && choice.status == Status::NotStarted {
        let code = now.code();
        let why = format!("every {code} is ignored here, and this is one of them");
        return Err(refused(why)
            .next(format!("fastgate improve set {code} not-started"))
            .boxed());
    }
    Ok(now)
}

/// Where an ignored entry with this code is kept, in words.
pub(crate) fn kept_in(code: &str) -> &'static str {
    match level::of_this_computer(code) {
        true => "fastgate's home, because it is about this computer only",
        false => IGNORED,
    }
}

fn refused(why: impl Into<String>) -> Diagnostic {
    Diagnostic::error(&codes::cli::USAGE, why)
}

fn find(named: Named<'_>, all: Vec<Tracked>) -> fastgate_diag::Result<Tracked> {
    let key = match named {
        Named::Code(code) if codes::find(code).is_none() => {
            let why = format!("fastgate has no code `{code}`");
            return Err(refused(why).next("fastgate improve").boxed());
        }
        Named::Code(code) => track::ignored_code(code),
        Named::Key(key) => key.to_owned(),
        Named::Id(id) => {
            let found = all.iter().find(|one| one.id == id);
            let none = || refused(format!("no entry of this project has the id `{id}`"));
            let found = found.ok_or_else(|| none().next("fastgate improve --all"))?;
            found.key.clone()
        }
    };
    let found = all.into_iter().find(|one| one.key == key);
    Ok(found.unwrap_or_else(|| track::Tracked::new(key, now_ms()).into()))
}

impl Choice<'_> {
    /// Why this cannot be said of `entry`.
    fn fits(&self, entry: &Tracked) -> fastgate_diag::Result<()> {
        let (code, name) = (entry.code(), name(entry));
        let ignores = self.status == Status::Ignored;
        let reason = self.reason.is_some_and(|reason| !reason.trim().is_empty());
        let why = match level::always_shown(code) {
            Some(why) if ignores => format!("{code} is always shown, because {why}"),
            _ if ignores && !reason => {
                let set = format!("fastgate improve set {name} ignored --reason \"…\"");
                return Err(refused("`ignored` needs a reason").next(set).boxed());
            }
            _ if !ignores && self.reason.is_some() => "only `ignored` takes a reason".to_owned(),
            _ if entry.is_kind()
                && !matches!(self.status, Status::Ignored | Status::NotStarted) =>
            {
                format!(
                    "{code} names every warning of its kind, so it is `ignored` or `not-started`"
                )
            }
            _ => return Ok(()),
        };
        Err(refused(why).boxed())
    }
}

/// What the project's file calls `entry`.
fn name(entry: &Tracked) -> &str {
    match entry.is_kind() {
        true => entry.code(),
        false => &entry.id,
    }
}

struct Saved<'a> {
    /// The home's store has the entry.
    is_followed: bool,
    home: &'a Home,
    project: &'a ProjectId,
    root: Option<&'a Path>,
    list: IgnoreList,
}

impl Saved<'_> {
    fn keep(mut self, entry: &Tracked, choice: Choice<'_>) -> fastgate_diag::Result<()> {
        if choice.status != Status::Ignored {
            if self.list.take(name(entry)) {
                self.write()?;
            }
            return self.store(entry, choice.status, None);
        }
        let ignored = self.ignored(entry, choice.reason.unwrap_or_default())?;
        if level::of_this_computer(entry.code()) {
            return self.store(entry, Status::Ignored, Some(ignored));
        }
        let of_one = |text: String| (!entry.is_kind()).then_some(text);
        let about = IgnoredEntry {
            code: of_one(entry.code().to_owned()),
            about: entry.subject().map(str::to_owned).and_then(of_one),
            ignored,
        };
        self.list.put(name(entry), about);
        self.write()?;
        // The file only says how an entry of the store stands. A whole kind needs none.
        match self.is_followed || entry.is_kind() {
            true => Ok(()),
            false => self.store(entry, Status::NotStarted, None),
        }
    }

    fn ignored(&self, entry: &Tracked, reason: &str) -> fastgate_diag::Result<Ignored> {
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        let minute = fastgate_analytics::local_time::minute(now)?;
        let repo = self.root.and_then(|root| Repo::open(root).ok());
        Ok(Ignored {
            reason: reason.trim().to_owned(),
            by: repo.and_then(|repo| repo.user_name()),
            on: minute.split(' ').next().unwrap_or_default().to_owned(),
            cost: entry.told.as_ref().and_then(|told| told.cost),
        })
    }

    fn write(&self) -> fastgate_diag::Result<()> {
        let none = || refused("the project has no checkout here whose list could be written");
        self.list.write(self.root.ok_or_else(none)?)
    }

    fn store(
        &self,
        entry: &Tracked,
        status: Status,
        ignored: Option<Ignored>,
    ) -> fastgate_diag::Result<()> {
        let choice = track::Choice {
            status,
            ignored,
            at_ms: now_ms(),
            fastgate: crate::version::shown(),
        };
        let named = track::Named::Key(&entry.key);
        insights::set_status(self.home, self.project, named, choice).map(drop)
    }
}

#[cfg(test)]
mod tests;

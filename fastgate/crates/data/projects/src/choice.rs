//! Which projects a removal is about. The preview and the removal take the same answer.

use crate::list::Project;
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_store::is_named;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// How the projects are named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// By a whole ID or by a name that means one project.
    Named(Vec<String>),
    /// By whole IDs, chosen from a list a moment ago. One that is active by now, or gone, stays
    /// and does not hold up the others.
    Listed(Vec<String>),
    /// As a preview showed them, each with the start of its newest run then. One that ran since
    /// stays too, because nobody saw what that run left.
    Shown(BTreeMap<String, Option<i64>>),
    Filter(Filter),
}

/// Only the projects that fit every part that is given.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    pub temporary: bool,
    pub gone: bool,
    /// Those that were used last before this moment.
    pub unused_since_ms: Option<i64>,
}

/// The projects that go, and those that would fit but have to stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chosen {
    pub go: Vec<Project>,
    pub stay: Vec<Kept>,
}

/// A project that stays, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub project: String,
    pub why: String,
}

impl Choice {
    /// Chooses from `all`. A name that means none or several is an error, and so is one of an
    /// active project: the person asked for that very one.
    pub fn of(&self, all: Vec<Project>) -> fastgate_diag::Result<Chosen> {
        match self {
            Self::Named(names) => named(names, all),
            Self::Listed(ids) => Ok(listed(ids, all, |_| true)),
            Self::Shown(shown) => {
                let as_shown = |one: &Project| shown.get(&one.project) == Some(&one.last_run_ms);
                Ok(listed(shown.keys(), all, as_shown))
            }
            Self::Filter(filter) => Ok(filter.of(all)),
        }
    }
}

fn named(names: &[String], all: Vec<Project>) -> fastgate_diag::Result<Chosen> {
    let mut ids = BTreeSet::new();
    for name in names {
        let one = one_named(name, &all)?;
        if let Some(why) = &one.active {
            let why = format!("{} is active: {why}", one.project);
            return Err(Diagnostic::error(&code::PROJECT_ACTIVE, why).boxed());
        }
        ids.insert(one.project.clone());
    }
    Ok(Chosen {
        go: (all.into_iter())
            .filter(|one| ids.contains(&one.project))
            .collect(),
        stay: Vec::new(),
    })
}

fn listed<'a>(
    ids: impl IntoIterator<Item = &'a String>,
    all: Vec<Project>,
    as_shown: impl Fn(&Project) -> bool,
) -> Chosen {
    let ids: BTreeSet<&str> = ids.into_iter().map(String::as_str).collect();
    let known: BTreeSet<String> = all.iter().map(|one| one.project.clone()).collect();
    let kept = |project: &str, why: String| Kept {
        project: project.to_owned(),
        why,
    };
    let mut chosen = Chosen::default();
    for one in all {
        match &one.active {
            _ if !ids.contains(one.project.as_str()) => {}
            Some(why) => chosen.stay.push(kept(&one.project, why.clone())),
            None if as_shown(&one) => chosen.go.push(one),
            None => {
                let why = "it ran again after the preview".to_owned();
                chosen.stay.push(kept(&one.project, why));
            }
        }
    }
    let missing = ids.into_iter().filter(|id| !known.contains(*id));
    let nothing = "fastgate keeps nothing of it any more";
    chosen
        .stay
        .extend(missing.map(|id| kept(id, nothing.to_owned())));
    chosen
}

fn one_named<'a>(name: &str, all: &'a [Project]) -> fastgate_diag::Result<&'a Project> {
    let fits: Vec<&Project> = all.iter().filter(|one| fits(one, name, all)).collect();
    let fault = |why| Diagnostic::error(&code::PROJECT_NOT_ONE, why);
    match fits.as_slice() {
        [one] => Ok(one),
        [] => Err(fault(format!("fastgate keeps nothing of a project `{name}`")).boxed()),
        several => {
            let mut fault = fault(format!("`{name}` means {} projects", several.len()));
            for one in several {
                let folder = one.folder.as_deref().unwrap_or("folder unknown");
                fault = fault.note(format!("{}  {folder}", one.project));
            }
            Err(fault.boxed())
        }
    }
}

/// A whole ID means its own project, also when it is the name of another one.
fn fits(one: &Project, name: &str, all: &[Project]) -> bool {
    match all.iter().any(|other| other.project == name) {
        true => one.project == name,
        false => is_named(&one.project, name),
    }
}

impl Filter {
    fn of(&self, all: Vec<Project>) -> Chosen {
        let mut chosen = Chosen::default();
        for one in all {
            let of_place = (!self.temporary || one.temporary) && (!self.gone || one.folder_gone);
            let is_old = self
                .unused_since_ms
                .map(|since| one.last_use_ms < Some(since));
            if !of_place || is_old == Some(false) {
                continue;
            }
            let why = match (&one.active, one.last_use_ms) {
                (Some(why), _) => Some(why.clone()),
                (None, None) if is_old.is_some() => Some("its last use is not known".to_owned()),
                _ => None,
            };
            match why {
                Some(why) => chosen.stay.push(Kept {
                    project: one.project,
                    why,
                }),
                None => chosen.go.push(one),
            }
        }
        chosen
    }
}

//! The entries that say something themselves: the open warnings, which stand first, and what somebody
//! ignores, which stays at the end of the list with who, when and why.

use super::rows::{Followed, Suggestion, Wins};
use super::state::State;
use super::told;
use crate::cx::Cx;
use crate::model::worth::{Shows, Ways};
use crate::pages::lists::facts::{Fact, Group};
use crate::pages::lists::{Goes, More};
use crate::say::first_up;
use crate::theme::Role;
use fastgate_base::format::cost;
use fastgate_status::{InsightProject, Tracked};

/// What a row is, in words, beside its sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tag {
    Warning,
    Ignored,
}

impl Tag {
    fn of(tracked: &Tracked) -> Option<Self> {
        match tracked.is_ignored() {
            true => Some(Self::Ignored),
            false => tracked.warns().then_some(Self::Warning),
        }
    }

    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Ignored => "ignored",
        }
    }

    pub(super) fn role(self) -> Role {
        match self {
            Self::Warning => Role::Warn,
            Self::Ignored => Role::Dim,
        }
    }
}

/// Whether the list holds rows with this tag now.
pub(super) fn shown(shows: Shows, tag: Option<Tag>) -> bool {
    match shows {
        Shows::All => true,
        Shows::Warnings => tag == Some(Tag::Warning),
        Shows::Ignored => tag == Some(Tag::Ignored),
    }
}

type Entry<'a> = (&'a InsightProject, &'a Tracked);

/// Whether an entry has a row of its own, or that of a comparison of the recorded runs.
pub(super) fn alone(tracked: &Tracked) -> bool {
    tracked.told.is_some() || tracked.is_kind() || tracked.is_ignored()
}

/// The entries of the projects in view that have no row yet.
pub(super) struct Entries<'a>(Vec<Entry<'a>>);

impl<'a> Entries<'a> {
    pub(super) fn of(cx: &Cx<'a>) -> Self {
        let projects = cx.insights().map_or(&[][..], |stored| &stored.projects);
        let shown = projects.iter().filter(|p| cx.shows(&p.project));
        let each = shown.flat_map(|of| of.tracked.iter().map(move |tracked| (of, tracked)));
        Self(each.filter(|(_, tracked)| alone(tracked)).collect())
    }

    /// `row`, which compares recorded runs, with where its entry `key` stands.
    pub(super) fn answered(&mut self, cx: &Cx<'_>, row: Suggestion, key: &str) -> Suggestion {
        let mine = |(of, tracked): &Entry<'_>| {
            tracked.key == key && row.project.as_ref() == Some(&of.project)
        };
        match self.0.iter().position(mine) {
            Some(at) => stands(cx, row, self.0.swap_remove(at)),
            None => row,
        }
    }

    /// A row for each of the others. `read`: the recorded runs were read, so a finding that they do
    /// not show is over.
    pub(super) fn rest(mut self, cx: &Cx<'_>, read: bool) -> Vec<Suggestion> {
        self.0.sort_by_key(|(_, tracked)| {
            let sure = fastgate_diag::level::always_shown(tracked.code()).is_none();
            (sure, tracked.code(), tracked.subject())
        });
        let one = |entry: Entry<'a>| {
            let tracked = entry.1;
            let over = tracked.missing > 0 || (read && tracked.is_finding());
            let stays = tracked.is_ignored() || tracked.marked();
            let aside = !stays && (over || tracked.closed());
            stands(cx, row(cx, entry, aside), entry)
        };
        self.0.into_iter().map(one).collect()
    }
}

fn row(cx: &Cx<'_>, (of, tracked): Entry<'_>, aside: bool) -> Suggestion {
    let code = tracked.code();
    let (name, evidence) = match &tracked.told {
        Some(told) => told::sentences(&told.cause),
        None => ("", ""),
    };
    let subject = tracked.subject().unwrap_or(code);
    let title = match (tracked.is_kind(), name.is_empty()) {
        (true, _) => format!("every {code} warning"),
        (false, true) => format!("{subject}: {}", fastgate_analyze::to_do(&tracked.key)),
        (false, false) => format!("{subject}: {name}"),
    };
    let told = tracked.told.as_ref();
    let paid = told.and_then(|told| told.cost);
    let what = [
        told::project(cx, Some(&of.project)),
        (!tracked.is_kind()).then(|| Fact::new("About", subject)),
        Fact::maybe("Check", told.and_then(|told| told.check.as_ref())),
        Some(Fact::new("Code", code)),
    ];
    let why = [
        Fact::maybe("Cost", paid.map(cost)),
        Fact::maybe("Evidence", Some(evidence).filter(|rest| !rest.is_empty())),
        aside.then(|| Fact::new("Last run", "did not give it any more")),
    ];
    let folder = told::folder_of(cx, &of.project);
    Suggestion {
        key: format!("improve:{}:{}", of.project, tracked.key),
        name: match name.is_empty() {
            true => first_up(&title),
            false => first_up(name),
        },
        title,
        project: Some(of.project.clone()),
        about: subject.to_owned(),
        wins: Wins::Cost(paid),
        sure: None,
        open: true,
        state: None,
        tag: None,
        aside,
        followed: None,
        ways: Ways::default(),
        facts: vec![
            what.into_iter().flatten().collect(),
            why.into_iter().flatten().collect(),
        ],
        parts: Vec::new(),
        more: match told.filter(|told| !told.next.is_empty()) {
            Some(told) => More {
                text: crate::clean::text(&told.next),
                ..More::command(&[], folder)
            },
            None => More::command(&["fastgate", "explain", code].map(str::to_owned), folder),
        },
        goes: Goes::Nowhere,
    }
}

/// `row` with where its entry stands and who ignores it.
fn stands(cx: &Cx<'_>, mut row: Suggestion, (of, tracked): Entry<'_>) -> Suggestion {
    let state = State::of(&tracked.status);
    row.tag = Tag::of(tracked);
    row.open = !tracked.closed();
    row.state = Some(state).filter(|state| *state != State::NotStarted);
    row.followed = Some(Followed::of(of, tracked));
    row.ways = Ways {
        project: of.project.clone(),
        keys: vec![tracked.key.clone()],
        chosen: 0,
    };
    row.facts.push(ignored(tracked));
    row.facts.push(told::history(cx, tracked, true));
    row
}

/// Who ignores it, since when and why, or that it costs too much by now to stay ignored.
pub(super) fn ignored(tracked: &Tracked) -> Group {
    let Some(ignored) = &tracked.ignored else {
        return Vec::new();
    };
    let again = tracked.outgrown().map(|(then, now)| {
        let (then, now) = (cost(then), cost(now));
        Fact::new("Open again", format!("ignored at {then}, now {now}")).colour(Role::Warn)
    });
    let facts = [
        again,
        Some(Fact::new("Reason", &ignored.reason)),
        Fact::maybe("Ignored by", ignored.by.as_ref()),
        Some(Fact::new("Ignored on", &ignored.on)),
    ];
    facts.into_iter().flatten().collect()
}

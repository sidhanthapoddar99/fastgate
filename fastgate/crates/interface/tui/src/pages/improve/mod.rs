//! Improve: what to change first, and what each change wins. The time comes from `fastgate analyze`
//! and `fastgate improve`; the page adds nothing up by itself.

mod entries;
mod explain;
mod reuse;
mod rows;
mod state;
#[cfg(test)]
mod tests;
mod told;
mod unused;
mod writes;

pub(crate) use rows::LEFT_OUT;
pub(in crate::pages) use rows::keys;
pub(in crate::pages) use told::{facts, more};

use crate::analysis::{Answer, Ask, Improved};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::worth::{Shows, Ways};
use crate::pages::analytics::three_numbers;
use crate::pages::lists::{Cell, Head, List, Lists, Number, Row};
use crate::pages::{
    Copied, Detail, Drawn, Enter, Fixed, IGNORED, Mark, PageModel, Room, Section, Sort, Tile, Val,
};
use crate::theme::Role;
use crate::widgets::wrapped;
use entries::Tag;
use fastgate_analyze::{NoTime, Sure};
use ratatui::text::Line;
use rows::{Followed, Suggestion, Wins};

struct Improve {
    lists: Lists,
    /// What `x` moves on in each row that has it, and the ways of the row.
    followed: Vec<(Option<Followed>, Ways)>,
    numbers: Vec<Number>,
    /// What stands in place of the list.
    nothing: String,
    /// Why the runs say nothing.
    gap: Option<Gap>,
    left_out: Option<(usize, String)>,
    sets_apart: bool,
}

const SORTS: &[Sort] = &[Sort::up(STATUS)];
const STATUS: &str = "Status";

/// What the page asks of the program for the project in view.
pub(super) fn asks(cx: &Cx<'_>) -> Ask {
    Ask::Improve {
        project: cx.scope.project().map(str::to_owned),
    }
}

/// What there is to change in the open project, or in every one, worked out from the answer.
struct Read {
    rows: rows::Rows,
    numbers: Vec<Number>,
    /// What stands in place of the list.
    nothing: String,
    /// Why the runs say nothing.
    gap: Option<Gap>,
}

fn read(cx: &Cx<'_>) -> Read {
    let answer = cx.analyses.answer(&asks(cx));
    let improved = answer.as_ref().map(|answer| match &**answer {
        Answer::Improved(improved) => Some(&**improved),
        Answer::Analyzed(_) => None,
    });
    let found = improved.as_ref().ok().copied().flatten();
    // Another kind of answer never comes for this question.
    let known = match (found, &answer) {
        (Some(found), _) => Ok(found),
        (None, Err(gap)) => Err(gap),
        (None, Ok(_)) => Err(&Gap::Reading),
    };
    let rows = rows::rows(cx, known);
    Read {
        numbers: numbers(cx, &rows.all, improved),
        nothing: nothing(cx, found, answer.as_ref().err()),
        rows,
        gap: answer.err(),
    }
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let read = read(cx);
    let rows::Rows {
        all: rows,
        left_out,
    } = read.rows;
    let lists = Lists::new(vec![list(cx.scope.worth.shows, &rows)]);
    let mut items = lists.items(cx);
    for (item, s) in items.iter_mut().zip(&rows) {
        item.vals = vec![s.state.map_or(Val::Missing, |state| Val::Num(state.rank()))];
    }
    let fixed = Fixed {
        items,
        sorts: SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let improve = Improve {
        lists,
        numbers: read.numbers,
        nothing: read.nothing,
        gap: read.gap,
        left_out,
        sets_apart: cx.scope.worth.shows != Shows::All || rows.iter().any(|s| s.tag.is_some()),
        followed: rows.into_iter().map(|s| (s.followed, s.ways)).collect(),
    };
    (fixed, Box::new(improve))
}

/// A suggestion that somebody still has to follow, as a list of projects tells it.
pub(in crate::pages) struct Open {
    /// `None` for a build folder of no project that is known.
    pub(in crate::pages) project: Option<String>,
    pub(in crate::pages) title: String,
    /// What it wins, in words.
    pub(in crate::pages) wins: Cell,
    /// The time that it wins, when it is known.
    pub(in crate::pages) time_ms: Option<u64>,
    pub(in crate::pages) sure: Option<&'static str>,
}

/// What there is to change in every project.
pub(in crate::pages) struct Every {
    /// The one that wins the most time first.
    pub(in crate::pages) open: Vec<Open>,
    numbers: Vec<Number>,
    /// Why the runs say nothing.
    pub(in crate::pages) gap: Option<Gap>,
    left_out: Option<(usize, String)>,
}

impl Every {
    pub(in crate::pages) fn read(cx: &Cx<'_>) -> Self {
        let read = read(cx);
        let listed = read.rows.all.into_iter();
        let open = listed.filter(|s| s.open && !s.aside).map(|s| Open {
            wins: wins(&s),
            time_ms: match s.wins {
                Wins::Time(ms) => Some(ms).filter(|ms| *ms > 0),
                _ => None,
            },
            sure: s.sure.map(Sure::word),
            project: s.project,
            title: s.title,
        });
        Self {
            open: open.collect(),
            numbers: read.numbers,
            gap: read.gap,
            left_out: read.rows.left_out,
        }
    }

    pub(in crate::pages) fn numbers(&self, cx: &Cx<'_>) -> Vec<Tile> {
        Number::tiles(cx, &self.numbers, self.numbers.len())
    }

    pub(in crate::pages) fn explain(&self, cx: &Cx<'_>) -> Vec<(String, String)> {
        explain::of(cx, self.gap.as_ref(), self.left_out.as_ref())
    }
}

/// The list keeps this many cells, or the detail goes under it: room for a sentence, how sure it is
/// and a time.
pub(super) fn least_list() -> u16 {
    72
}

fn list(shows: Shows, rows: &[Suggestion]) -> List {
    let tags = rows.iter().any(|s| s.tag.is_some());
    let marks = tags || rows.iter().any(|s| s.state.is_some());
    let row = |s: &Suggestion| {
        let is_line = s.key == LEFT_OUT;
        let none = || match is_line {
            true => Cell::new(""),
            false => Cell::none(),
        };
        let title = Cell::new(&s.title);
        let title = match is_line || s.aside || !s.open {
            true => title.colour(Role::Dim),
            false => title,
        };
        let mut cells = vec![title];
        if marks {
            let sign = match (s.tag, s.state) {
                (Some(tag), _) => Cell::new(tag.word()).colour(tag.role()),
                (None, Some(state)) => Cell::new(state.sign()).colour(state.role()),
                (None, None) => Cell::new(""),
            };
            cells.insert(0, sign);
        }
        cells.push(s.sure.map_or_else(none, |sure| Cell::dim(sure.word())));
        cells.push(if is_line { none() } else { wins(s) });
        Row {
            key: s.key.clone(),
            cells,
            name: s.name.clone(),
            facts: s.facts.clone(),
            parts: s.parts.clone(),
            more: s.more.clone(),
            goes: s.goes.clone(),
        }
    };
    let mut columns = vec![Head::sentence("Suggestion")];
    if marks {
        let (name, cells) = if tags { (TAG, 7) } else { (SIGN, 1) };
        columns.insert(0, Head::words(name, cells, 0));
    }
    columns.push(Head::words("Sure", 8, 2));
    let amount = |s: &Suggestion| matches!(s.wins, Wins::Comparison(_) | Wins::Cost(Some(_)));
    let comparisons = rows.iter().any(amount);
    columns.push(Head::number(
        if comparisons { "Amount" } else { "Wins" },
        if comparisons { 10 } else { 9 },
        0,
    ));
    List {
        title: title(shows, rows),
        columns,
        rows: rows.iter().map(row).collect(),
    }
}

/// What the list holds, and how many of it nobody has to follow.
fn title(shows: Shows, rows: &[Suggestion]) -> String {
    let listed = || rows.iter().filter(|s| !s.aside && s.key != LEFT_OUT);
    let ignored = listed().filter(|s| s.tag == Some(Tag::Ignored)).count();
    let open = listed().filter(|s| s.open).count();
    let closed = listed().count() - open - ignored;
    let what = match shows {
        Shows::All => "What to change first",
        Shows::Warnings => return format!("Open warnings, {open}"),
        Shows::Ignored => return format!("What is ignored, {ignored}"),
    };
    let counts = [(closed, "closed"), (ignored, "ignored")];
    let mut parts = vec![format!("{open} open")];
    let counted = counts.iter().filter(|(n, _)| *n > 0);
    parts.extend(counted.map(|(n, word)| format!("{n} {word}")));
    match parts.len() {
        1 => what.to_owned(),
        _ => format!("{what}, {}", crate::say::list(&parts)),
    }
}

/// What `W` says once the list holds these rows.
pub(crate) fn shows_words(shows: Shows) -> &'static str {
    match shows {
        Shows::All => "The whole list is shown. W shows the warnings alone.",
        Shows::Warnings => "Only the open warnings are shown. W shows what is ignored.",
        Shows::Ignored => "Only what is ignored is shown. W shows the whole list again.",
    }
}

/// The head of the column with the signs of the statuses that somebody set. It has no name.
const SIGN: &str = "";
/// The head of the same column where a row says in words that it is a warning or ignored.
const TAG: &str = "Is";

fn wins(s: &Suggestion) -> Cell {
    match s.wins {
        Wins::Time(0) => Cell::dim("nothing"),
        Wins::Time(ms) => Cell::new(fmt::took(ms)),
        Wins::Bytes(bytes) => Cell::new(fmt::disk(bytes)),
        Wins::Comparison(amount) => Cell::new(amount.label()),
        Wins::Cost(None) => Cell::none(),
        Wins::Cost(Some(cost)) => Cell::new(fastgate_base::format::cost(cost)),
        Wins::Reading => Cell::dim("reading…"),
        Wins::Unread => Cell::dim("not read"),
        Wins::Unknown(NoTime::Closed) => Cell::none(),
        Wins::Unknown(_) => Cell::dim(fmt::UNKNOWN),
    }
}

/// The best change, how many there are, what the runs took, and what the disk can win.
fn numbers(
    cx: &Cx<'_>,
    rows: &[Suggestion],
    improved: Result<Option<&Improved>, &Gap>,
) -> Vec<Number> {
    let open = || rows.iter().filter(|s| s.open && !s.aside);
    let timed = open().filter(|s| matches!(s.wins, Wins::Time(1..)));
    let folders: Vec<u64> = open()
        .filter_map(|s| match s.wins {
            Wins::Bytes(bytes) => Some(bytes),
            _ => None,
        })
        .collect();
    let count = |n: usize| fmt::number(n as u64);
    let best = match (timed.clone().next(), improved) {
        (_, Err(gap)) => Number::missing("Best single change", gap),
        (None, _) => Number::new(
            "Best single change",
            &["—".into()],
            &["no time found".into()],
        ),
        (Some(best), _) => {
            let took = match best.wins {
                Wins::Time(ms) => fmt::took(ms),
                _ => fmt::UNKNOWN.to_owned(),
            };
            // The title names the open project.
            let of = best
                .project
                .as_deref()
                .filter(|_| cx.scope.project().is_none());
            let project = of.map(|id| cx.facts.names.project(id)).unwrap_or_default();
            let place = match (project.is_empty(), best.about.is_empty()) {
                (true, _) => best.about.clone(),
                _ if project == best.about => project.clone(),
                (false, true) => project.clone(),
                (false, false) => format!("{project} · {}", best.about),
            };
            Number::new(
                "Best single change",
                &match best.sure {
                    Some(Sure::AtMost) => [format!("at most {took}"), took],
                    _ => [format!("{took} in 7 days"), took],
                },
                &[place, best.about.clone(), project],
            )
        }
    };
    let with_time = timed.count();
    let warnings = open().filter(|s| s.tag == Some(Tag::Warning)).count();
    let warnings = fmt::count(warnings as u64, "warning", "warnings");
    let owned = str::to_owned;
    let many = Number::new(
        "Suggestions",
        &[
            format!("{} open", count(open().count())),
            count(open().count()),
        ],
        &match improved {
            Err(Gap::Reading) => ["more are being read", "still reading", "reading…"].map(owned),
            Err(_) => ["the runs could not be read", "more unread", "unread"].map(owned),
            Ok(_) if !warnings.starts_with("0 ") => [
                format!("{warnings}, {} can win time", count(with_time)),
                warnings.clone(),
                warnings,
            ],
            Ok(_) => [
                format!("{} can win time", count(with_time)),
                format!("{} win time", count(with_time)),
                format!("{} timed", count(with_time)),
            ],
        },
    );
    let time = match improved {
        Err(gap) => Number::missing("Command to verdict", gap),
        Ok(None) => Number::missing("Command to verdict", &Gap::Unknown(String::new())),
        Ok(Some(improved)) => {
            let [verdict, ..] = three_numbers(&improved.read, &improved.cost);
            verdict
        }
    };
    let unused = match (cx.builds().err(), folders.len()) {
        (Some(gap), _) => Number::missing("Unused builds", &gap),
        (None, 0) => Number::new("Unused builds", &["none".into()], &[]),
        (None, n) => Number::new(
            "Unused builds",
            &[fmt::disk(folders.iter().sum())],
            &[
                format!("in {}", fmt::count(n as u64, "worktree", "worktrees")),
                count(n),
            ],
        ),
    };
    vec![best, many, time, unused]
}

/// Nothing was found, and what was not read and may hide something.
fn nothing(cx: &Cx<'_>, improved: Option<&Improved>, gap: Option<&Gap>) -> String {
    let parts = [
        ("the runs of the last 7 days", gap.cloned()),
        ("the stored suggestions", cx.insights().err()),
        ("the build folders", cx.builds().err()),
        ("what runs now", cx.queue().err()),
    ];
    let unread = parts.into_iter().filter_map(|(what, gap)| match gap? {
        Gap::Nothing(_) => None,
        gap => Some(format!("{what} ({})", gap.why())),
    });
    let unread: Vec<String> = unread.collect();
    let other = match cx.scope.worth.shows {
        Shows::All => None,
        Shows::Warnings => Some("No open warning"),
        Shows::Ignored => Some("Nothing is ignored"),
    };
    if let Some(other) = other {
        return format!("{other} here. W shows the whole list again.");
    }
    match improved {
        _ if !unread.is_empty() => format!(
            "Nothing to change was found so far. Not read: {}.",
            crate::say::list(&unread)
        ),
        Some(improved) if improved.read.runs == 0 => {
            "Nothing ran in the last 7 days. Start a run in a project with fastgate run.".into()
        }
        _ => "Nothing to change was found in the last 7 days: no rule found time that a change \
              could win back, and no build folder is unused."
            .into(),
    }
}

impl PageModel for Improve {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        Number::tiles(cx, &self.numbers, self.numbers.len())
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        self.lists.sections(cx)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        self.lists.row(cx, at, drawn)
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        wrapped(cx.theme, Role::Text, &self.nothing, cx.wide.clamp(20, 76))
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        self.lists.detail(cx, at, room)
    }

    /// Speed's row of the same target, when the days chosen there hold a run of it.
    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        self.lists.enter(cx, at)
    }

    fn run_id(&self, _: &Cx<'_>, at: usize) -> Option<String> {
        self.lists.run_id(at)
    }

    fn copy(&self, _: &Cx<'_>, at: usize) -> Copied {
        let own = self.lists.copy(at);
        own.unwrap_or_else(|| Copied::whole("fastgate improve".into()))
    }

    fn mark(&self, _: &Cx<'_>, at: usize) -> Result<Mark, String> {
        let followed = self.followed.get(at);
        let followed = followed.and_then(|(followed, _)| followed.as_ref());
        let followed = followed.ok_or(
            "No suggestion stands in this row, so it has no status. The row goes when the last 7 \
             days no longer show it.",
        )?;
        // What nobody can ignore goes on to the start instead.
        let status = match (followed.state.next(), followed.always) {
            (IGNORED, Some(_)) => "not-started",
            (status, _) => status,
        };
        Ok(Mark {
            project: followed.project.clone(),
            key: followed.key.clone(),
            status,
        })
    }

    fn ways(&self, at: usize) -> Ways {
        let ways = self.followed.get(at).map(|(_, ways)| ways.clone());
        ways.unwrap_or_default()
    }

    fn sets_apart(&self) -> bool {
        self.sets_apart
    }

    fn explain(&self, cx: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, self.gap.as_ref(), self.left_out.as_ref())
    }
}

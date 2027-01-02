//! What a running run may use of the computer and does use: its threads and its memory, each as a
//! line of words with a bar under it, and why it has no more threads.

use super::course;
use super::wait::NAME;
use crate::fmt;
use crate::pages::Room;
use crate::theme::{Role, Theme};
use crate::widgets::bar::allowed;
use crate::widgets::{label, told, told_in, under};
use fastgate_base::allowance::{HeldBack, MemoryUse, ThreadUse};
use fastgate_status::{QueueView, Running};
use ratatui::text::{Line, Span};

/// The longest bar. A longer one shows no more.
const BAR: u16 = 60;

/// Some words that stay on one line, such as `10 allowed now`.
type Phrase = (Role, String);

pub(super) fn lines(t: &Theme, q: &QueueView, r: &Running, room: Room) -> Vec<Line<'static>> {
    let (threads, memory, width) = (threads_of(q, r), memory_of(q, r), room.width);
    let shares = (
        threads.busy,
        threads.allowed_now.into(),
        threads.maximum.into(),
    );
    let mut lines = measured(t, ("Threads", thread_words(&threads)), shares, width);
    if let Some(why) = threads.held_back() {
        // A box with few rows keeps them for the rest.
        let most = if room.scrolls() { usize::MAX } else { 1 };
        let why = held_back(why);
        lines.extend(told_in(t, ("Held back by", &why), (width, NAME), most));
    }
    let shares = (
        memory.in_use.map(|n| n as f64),
        memory.allowed_now as f64,
        memory.maximum as f64,
    );
    lines.extend(measured(
        t,
        ("Memory", memory_words(&memory)),
        shares,
        width,
    ));
    for (name, text) in also(&threads, q, r) {
        lines.extend(told(t, name, &text, width, NAME));
    }
    if let Some(all) = q.thread_use.filter(|_| room.scrolls()) {
        let words = phrased(t, thread_words(&all), width.saturating_sub(NAME));
        lines.extend(under(t, ("All runs", NAME), words));
    }
    lines
}

/// The same threads over time, in a box that scrolls.
pub(super) fn over_time(t: &Theme, q: &QueueView, r: &Running, room: Room) -> Vec<Line<'static>> {
    if !room.scrolls() {
        return Vec::new();
    }
    course::lines(t, q, r, (threads_of(q, r).maximum, room.width))
}

/// The list beside the detail shows what the run has now from the same fields. A queue that an older
/// fastgate read says no more than that, and what the run asked for.
fn threads_of(q: &QueueView, r: &Running) -> ThreadUse {
    let asked = r.threads_max.unwrap_or(u32::MAX).min(q.budget.threads);
    let told = r.thread_use.unwrap_or(ThreadUse {
        maximum: asked,
        ..ThreadUse::default()
    });
    ThreadUse {
        maximum: told.maximum.max(r.threads),
        allowed_now: r.threads,
        busy: r.cpu_threads,
        ..told
    }
}

fn memory_of(q: &QueueView, r: &Running) -> MemoryUse {
    let told = r.memory_use.map_or(q.budget.memory, |it| it.maximum);
    MemoryUse {
        maximum: told.max(r.memory),
        allowed_now: r.memory,
        in_use: r.memory_now,
    }
}

/// The words beside the name, and the bar under them.
fn measured(
    t: &Theme,
    (name, words): (&str, Vec<Phrase>),
    shares: (Option<f64>, f64, f64),
    width: u16,
) -> Vec<Line<'static>> {
    let cells = width.saturating_sub(NAME);
    let mut lines = under(t, (name, NAME), phrased(t, words, cells));
    lines.push(label(t, "", NAME, allowed(t, shares, cells.min(BAR))));
    lines
}

/// `9.6 busy`, `10 allowed now`, `24 maximum`, `96% used`: in the order of the bar.
fn thread_words(it: &ThreadUse) -> Vec<Phrase> {
    let known = |said: Option<String>, unknown: &str| match said {
        Some(said) => (Role::Text, said),
        None => (Role::Dim, unknown.to_owned()),
    };
    let busy = it.busy.map(|n| format!("{} busy", fmt::threads(n)));
    let used = it.used.map(|part| format!("{:.0}% used", part * 100.0));
    let (now, most) = if it.allowed_now > it.maximum {
        ("in run limits", "budget")
    } else {
        ("allowed now", "maximum")
    };
    vec![
        known(busy, "busy unknown"),
        (Role::Text, format!("{} {now}", it.allowed_now)),
        (Role::Text, format!("{} {most}", it.maximum)),
        known(used, "used unknown"),
    ]
}

/// `11.2 GiB in use`, `24.0 allowed now`, `48.0 maximum`: the unit where it is another one than
/// before.
fn memory_words(it: &MemoryUse) -> Vec<Phrase> {
    let mut before = String::new();
    let mut amount = |bytes: u64, is: &str| {
        let text = fmt::gib(bytes);
        let whole = text.as_str();
        let (number, unit) = whole.rsplit_once(' ').unwrap_or((whole, ""));
        let said = if unit == before { number } else { whole };
        let said = format!("{said} {is}");
        unit.clone_into(&mut before);
        (Role::Text, said)
    };
    let in_use = match it.in_use {
        Some(n) => amount(n, "in use"),
        None => (Role::Dim, "use unknown".to_owned()),
    };
    vec![
        in_use,
        amount(it.allowed_now, "allowed now"),
        amount(it.maximum, "maximum"),
    ]
}

/// The phrases with a comma after each but the last. A line ends between two of them, so none is
/// torn apart.
fn phrased(t: &Theme, phrases: Vec<Phrase>, width: u16) -> Vec<Line<'static>> {
    let last = phrases.len().saturating_sub(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (at, (role, text)) in phrases.into_iter().enumerate() {
        let comma = if at < last { "," } else { "" };
        let phrase = t.span(role, format!("{text}{comma}"));
        let fits =
            |line: &&mut Line<'static>| line.width() + 1 + phrase.width() <= usize::from(width);
        match lines.last_mut().filter(fits) {
            Some(line) => {
                line.push_span(Span::raw(" "));
                line.push_span(phrase);
            }
            None => lines.push(Line::from(phrase)),
        }
    }
    lines
}

fn held_back(why: HeldBack) -> String {
    let more = match why {
        HeldBack::Memory => "more threads need more than is free",
        HeldBack::OtherRuns => "they have the rest of the threads",
        HeldBack::OwnTests => "they have no use for more threads",
    };
    format!("{}: {more}", why.words())
}

/// What only some runs have to say of their threads.
fn also(it: &ThreadUse, q: &QueueView, r: &Running) -> Vec<(&'static str, String)> {
    let lent = it.allowed_now.saturating_sub(q.budget.threads);
    let lent = (r.charged && lent > 0)
        .then(|| format!("{lent} of its threads, while no other run needs them"));
    // A run whose tools asked for no more got all they wanted.
    let less = r.start.is_none_or(|start| start.held_back());
    let start = r.start_reason.clone().filter(|_| r.charged && less);
    // As the two numbers are shown.
    let busy = it.busy.map_or(0.0, |n| (n * 10.0).round());
    let beyond = (busy > f64::from(it.allowed_now) * 10.0)
        .then(|| "than allowed, because its tests can start programs of their own".to_owned());
    let said = [
        ("Sharing", r.thread_sharing.words()),
        ("On loan", lent),
        ("At start", start),
        ("More busy", beyond),
    ];
    let said = said.into_iter();
    said.filter_map(|(name, text)| Some((name, text?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::story;
    use crate::theme::Scheme;
    use crate::widgets::plain;
    use fastgate_status::Part;

    /// A box of a screen with 80 columns and few rows.
    const SMALL: Room = Room { width: 64, rows: 5 };
    /// Beside the list, in a box that scrolls.
    const BESIDE: Room = Room {
        width: 41,
        rows: Room::ALL,
    };

    /// The lines of the story's first run, which was allowed 10 of 24 threads, after a `change`.
    fn said(change: impl Fn(&mut QueueView), room: Room) -> Vec<String> {
        let Part::Read(mut q) = story().queue else {
            panic!("the story has its queue");
        };
        change(&mut q);
        let t = Theme::exact(Scheme::Violet);
        let lines = lines(&t, &q, &q.running[0], room);
        let lines = lines.iter().map(|line| plain(&line.spans));
        lines.map(|line| line.trim_end().to_owned()).collect()
    }

    fn held_by(q: &mut QueueView, why: Option<HeldBack>) {
        if let Some(it) = &mut q.running[0].thread_use {
            it.held_back_by = why;
        }
    }

    #[test]
    fn a_run_shows_what_it_may_use_and_what_holds_it_back() {
        let whole = said(|_| (), SMALL);
        let first = [
            "Threads      9.6 busy, 10 allowed now, 24 maximum, 93% used",
            "             ━━━━━━━━━━━━━━━━━━━━─┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈",
            "Held back by memory: more threads need more than is free",
            "Memory       11.2 GiB in use, 24.0 allowed now, 48.0 maximum",
            "             ━━━━━━━━━━━━──────────────┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈",
        ];
        assert_eq!(whole[..5], first);
        for (why, words) in [
            (HeldBack::OtherRuns, "other runs: they have the rest"),
            (HeldBack::OwnTests, "its own tests: they have no use"),
        ] {
            let line = said(|q| held_by(q, Some(why)), SMALL).swap_remove(2);
            assert!(line.contains(&format!("Held back by {words}")), "{line}");
        }
    }

    #[test]
    fn a_release_names_the_run_that_could_use_the_threads() {
        let words = said(
            |q| {
                let sharing = &mut q.running[0].thread_sharing;
                sharing.returned = 4;
                sharing.for_runs = vec!["peer".into()];
            },
            BESIDE,
        )
        .join(" ");
        assert!(words.contains("Gave back 4 threads for peer"), "{words}");
    }

    #[test]
    fn a_reason_that_nobody_knows_has_no_line() {
        let none = said(|q| held_by(q, None), SMALL);
        assert!(!none.concat().contains("Held back"), "{none:#?}");
        // It got all that it asked for.
        let all = said(
            |q| {
                held_by(q, Some(HeldBack::OwnTests));
                if let Some(it) = &mut q.running[0].thread_use {
                    it.maximum = 10;
                }
            },
            SMALL,
        );
        assert!(!all.concat().contains("Held back"), "{all:#?}");
        assert!(all[0].contains("10 allowed now, 10 maximum"), "{all:#?}");
    }

    /// A queue that an older fastgate read has none of these fields.
    #[test]
    fn an_old_document_says_what_it_has_and_that_the_rest_is_unknown() {
        let old = said(
            |q| {
                let r = &mut q.running[0];
                (r.thread_use, r.memory_use) = (None, None);
                (r.cpu_threads, r.memory_now) = (None, None);
                r.threads_max = Some(16);
                r.past.clear();
            },
            SMALL,
        );
        let words = [
            "Threads      busy unknown, 10 allowed now, 16 maximum,",
            "             used unknown",
        ];
        assert_eq!(old[..2], words);
        assert!(old[2].contains('╌') && !old[2].contains('━'), "{old:#?}");
        let words = "Memory       use unknown, 24.0 GiB allowed now, 48.0 maximum";
        assert_eq!(old[3], words);
    }

    #[test]
    fn a_narrow_box_breaks_the_words_between_two_numbers() {
        let beside = said(|_| (), BESIDE);
        let first = [
            "Threads      9.6 busy, 10 allowed now,",
            "             24 maximum, 93% used",
        ];
        assert_eq!(beside[..2], first);
        let has = |name: &str| beside.iter().any(|line| line.starts_with(name));
        for name in ["Held back by", "Memory", "All runs"] {
            assert!(has(name), "{name}\n{beside:#?}");
        }
        let widest = beside.iter().map(|line| fmt::cells(line)).max();
        assert!(widest <= Some(41), "{beside:#?}");
    }

    #[test]
    fn a_start_with_less_than_it_asked_for_a_loan_and_more_busy_than_allowed_are_told() {
        let told = |change: fn(&mut Running)| -> Vec<String> {
            let mut lines = said(|q| change(&mut q.running[0]), SMALL);
            let names = ["On loan", "At start", "More busy"];
            lines.retain(|line| names.iter().any(|name| line.starts_with(name)));
            lines
        };
        let start = "At start     Started on 10 of the 24 requested.";
        assert_eq!(told(|_| ()), [start]);
        let all = told(|r| {
            r.start = serde_json::from_str(r#"{"kind": "tools", "threads": 10}"#).ok();
        });
        assert!(all.is_empty(), "it asked for no more: {all:#?}");
        let lent = told(|r| (r.threads, r.start_reason) = (32, None));
        let lent_to_it = "On loan      8 of its threads, while no other run needs them";
        assert_eq!(lent, [lent_to_it]);
        let more = told(|r| (r.cpu_threads, r.start_reason) = (Some(10.8), None));
        assert!(
            more[0].starts_with("More busy    than allowed"),
            "{more:#?}"
        );
        // Both numbers read `10`.
        assert!(told(|r| (r.cpu_threads, r.start_reason) = (Some(10.04), None)).is_empty());
    }
}

//! How many cores tests may use: a share of the machine, or a count set by hand. The file keeps
//! the cores left free, `reserve.cpu`, so the page turns each count around.

use super::{global, offer, text};
use crate::commands::setup::choices::{Def, Machine, Offer, label};
use fastgate_base::amount::{Amount, Unit, parse};
use fastgate_tui::setup::{Meter, Row, Sketch};
use fastgate_workspace::config::edit::Setting;

pub(in crate::commands::setup) fn reserve(machine: &Machine) -> Def {
    let cores = machine.threads;
    Def {
        spot: global("reserve", "cpu"),
        title: "Cores tests may use",
        short: "Cores",
        helps: "fastgate runs the tests of every project and every agent through one queue on \
                this machine. The queue uses at most these cores and leaves the rest free, so \
                your editor and your agents stay quick while tests run."
            .to_owned(),
        shows: match cores {
            Some(n) => format!("On this machine, {n} cores"),
            None => "On this machine".to_owned(),
        },
        options: [
            share(
                cores,
                75,
                "Balanced.",
                "the rest stay free for everything else.",
            ),
            share(
                cores,
                50,
                "A quiet machine.",
                "a run that could use every core takes longer.",
            ),
            share(
                cores,
                90,
                "The fastest tests.",
                "the editor can lag during a large build.",
            ),
        ]
        .into_iter()
        .chain(cores.map(manual).into_iter().flatten())
        .collect(),
        recommended: 0,
        also: None,
        names: |value, machine| {
            let used = written(value)
                .zip(machine.threads)
                .and_then(|(kept_free, n)| Some(count(n - kept(&kept_free, n)?)));
            used.unwrap_or_else(|| format!("{} kept free", label(value)))
        },
        own: |value, machine| cores_meter(&written(value)?, machine.threads?),
    }
}

/// `used` percent of the cores, which the file keeps as the rest left free.
fn share(cores: Option<u64>, used: u64, what: &str, after: &str) -> Offer {
    let value = format!("{}%", 100 - used);
    let (label, says) = match cores.and_then(|n| Some((n, kept(&value, n)?))) {
        Some((n, k)) => (
            format!("{} ({used}%)", count(n - k)),
            format!("{what} Tests use {} of {n} cores; {after}", n - k),
        ),
        None => (
            format!("{used}%"),
            format!("{what} Tests use {used}% of the cores; {after}"),
        ),
    };
    let sketch = cores.and_then(|n| cores_meter(&value, n));
    offer(&label, text(&value), &says, sketch)
}

/// One option for each count of cores tests may use, entered at the recommended share's.
fn manual(cores: u64) -> Vec<Offer> {
    let entry = kept("25%", cores).map(|k| cores - k);
    (1..=cores)
        .map(|used| {
            let free = (cores - used).to_string();
            let says = format!("Tests use {used} of {cores} cores; {free} stay free.");
            Offer {
                row: Some(Row {
                    name: "manual".to_owned(),
                    entry: Some(used) == entry,
                }),
                ..offer(&count(used), text(&free), &says, cores_meter(&free, cores))
            }
        })
        .collect()
}

pub(super) fn count(n: u64) -> String {
    if n == 1 {
        "1 core".to_owned()
    } else {
        format!("{n} cores")
    }
}

/// The value as the file writes it, when it is one a share or a count can be read from.
fn written(value: &Setting) -> Option<String> {
    match value {
        Setting::Text(t) => Some(t.clone()),
        Setting::Number(n) => Some(n.to_string()),
        Setting::Flag(_) => None,
    }
}

/// The cores the queue leaves free for `value`, by the queue's own rule.
pub(super) fn kept(value: &str, cores: u64) -> Option<u64> {
    let amount: Amount = parse(value, Unit::Threads).ok()?;
    Some(fastgate_schedule::model::reserved_threads(amount, cores))
}

fn cores_meter(value: &str, cores: u64) -> Option<Sketch> {
    let kept = kept(value, cores)?;
    Some(Sketch::Meter(Meter {
        filled: cores - kept,
        taken: 0,
        whole: cores,
        filled_is: format!("{} for tests", count(cores - kept)),
        taken_is: String::new(),
        rest_is: format!("{kept} kept free"),
    }))
}

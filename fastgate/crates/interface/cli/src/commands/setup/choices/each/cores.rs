//! How many cores tests may use: a share of the machine, or a count set by hand. The file keeps
//! the cores left free, `reserve.cpu`, so the page turns each count around.

use super::{offer, text};
use crate::commands::setup::choices::{Def, Machine, Offer, Spot, label};
use fastgate_base::amount::{Amount, Unit, parse};
use fastgate_tui::setup::{Meter, Row, Sketch};
use fastgate_workspace::config::edit::Setting;

pub(in crate::commands::setup) fn reserve(machine: &Machine) -> Def {
    let cores = machine.threads;
    let mut def = Def {
        spot: Spot::Home("reserve.cpu"),
        title: "Cores tests may use",
        short: "Cores",
        helps: "All projects share these cores. The rest stay free for other programs.".into(),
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
                "More cores for tests.",
                "the editor can lag during a large build.",
            ),
            offer(
                "All of this computer",
                text("0%"),
                "Use every core. Other programs can slow down.",
                cores.and_then(|n| cores_meter("0%", n)),
            ),
        ]
        .into_iter()
        .chain(cores.map(manual).into_iter().flatten())
        .collect(),
        recommended: if machine.ci { 3 } else { 0 },
        names: |value, machine| {
            let used = written(value)
                .zip(machine.threads)
                .and_then(|(kept_free, n)| Some(count(n - kept(&kept_free, n)?)));
            used.unwrap_or_else(|| format!("{} kept free", label(value)))
        },
        own: |value, machine| cores_meter(&written(value)?, machine.threads?),
    };
    if let Some(n) = cores {
        let normal = if machine.ci {
            n
        } else {
            n - kept("25%", n).unwrap_or(0)
        };
        for option in &mut def.options {
            if let Some(Sketch::Meter(m)) = &mut option.sketch {
                m.marks = Some((normal, "cores".into()));
                if m.filled > normal {
                    option.warns = true;
                    option.says = "Other programs may slow down.".into();
                }
            }
        }
    }
    def
}

/// `used` percent of the cores, which the file keeps as the rest left free.
fn share(cores: Option<u64>, used: u64, what: &str, after: &str) -> Offer {
    let value = format!("{}%", 100 - used);
    let (label, says) = match cores.and_then(|n| Some((n, kept(&value, n)?))) {
        Some((n, k)) => (
            format!("{} ({used}%)", count(n - k)),
            format!("Tests use {} of {n} cores.", n - k),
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
        marks: None,
        filled: cores - kept,
        taken: 0,
        whole: cores,
        filled_is: format!("{} for tests", count(cores - kept)),
        taken_is: String::new(),
        rest_is: format!("{kept} kept free"),
    }))
}

pub(in crate::commands::setup) fn memory_share(machine: &Machine) -> Def {
    let normal = if machine.ci {
        100
    } else {
        recommended_percent(machine).unwrap_or(80)
    };
    let choice = |label: &str, used: u64, value| {
        let warns = used > normal;
        let says = if warns {
            "Other programs may slow down."
        } else {
            "The minimum free memory still applies."
        };
        Offer {
            warns,
            ..offer(label, value, says, Some(memory_meter(used, normal)))
        }
    };
    let balanced = if machine.ci {
        choice("Leave 20% free", 80, text("20%"))
    } else {
        choice("Balanced", normal, None)
    };
    let all = choice("All of this computer", 100, text("0%"));
    let manual = (1..=100).map(|used| Offer {
        row: Some(Row {
            name: "manual".into(),
            entry: used == normal,
        }),
        ..choice(&format!("{used}%"), used, text(&format!("{}%", 100 - used)))
    });
    Def {
        spot: Spot::Home("reserve.memory"),
        title: "Memory tests may use",
        short: "Test memory",
        helps: "All projects share this memory.".into(),
        shows: "Memory available to tests".into(),
        options: [balanced, all].into_iter().chain(manual).collect(),
        recommended: usize::from(machine.ci),
        names: |value, _| format!("{} kept free", label(value)),
        own: |value, machine| {
            let total = machine.memory_bytes?;
            let kept = parse(&written(value)?, Unit::Memory).ok()?.of(total);
            let used = (total.saturating_sub(kept) * 100).checked_div(total)?;
            Some(memory_meter(
                used,
                if machine.ci {
                    100
                } else {
                    recommended_percent(machine)?
                },
            ))
        },
    }
}

fn recommended_percent(machine: &Machine) -> Option<u64> {
    let total = machine.memory_bytes?;
    let limits = crate::commands::queue::limits_on(&Default::default(), machine.ci).ok()?;
    (total.saturating_sub(limits.reserve_bytes(total)) * 100).checked_div(total)
}

fn memory_meter(used: u64, normal: u64) -> Sketch {
    Sketch::Meter(Meter {
        marks: Some((normal, "%".into())),
        filled: used,
        whole: 100,
        taken: 0,
        filled_is: format!("{used}% for tests"),
        rest_is: format!("{}% kept free", 100 - used),
        taken_is: String::new(),
    })
}

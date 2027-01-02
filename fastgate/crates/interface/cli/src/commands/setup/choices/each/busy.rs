//! What fastgate leaves to a machine at work: whether a run that is alone also uses the cores kept
//! free, and whether the programs of a run give way to every other program. The two stand side by
//! side, because the first without the second makes a desktop slow.

use super::cores::{count, kept};
use super::{lines, no_sketch, offer, text};
use crate::commands::setup::choices::{Def, Machine, Offer, Spot, plain};
use fastgate_tui::setup::{Meter, Sketch};

pub(in crate::commands::setup) fn idle_cores(machine: &Machine) -> Def {
    // The cores of the machine and the ones the queue uses of them.
    let cores = machine.threads.and_then(|all| {
        let free = kept(
            machine
                .reserve_cpu
                .as_deref()
                .unwrap_or(if machine.ci { "0%" } else { "25%" }),
            all,
        )?;
        Some((all, all - free))
    });
    let of = |used: fn((u64, u64)) -> u64, words: &str| match cores {
        Some(c) => format!("{} of {} cores", used(c), c.0),
        None => words.to_owned(),
    };
    let (usual, all) = (
        of(|c| c.1, "the cores tests may use"),
        of(|c| c.0, "every core"),
    );
    Def {
        spot: Spot::Home("reserve.idle-cores"),
        title: "The cores kept free, while one run is alone",
        short: "Idle cores",
        helps: "When nothing else runs, the cores kept free do nothing. A run that is alone can \
                use them too, and gives them back when another run comes. On a machine you work \
                at, take `lend` only with priority `low`, the next setting: at the normal \
                priority a run on every core makes the desktop slow. The counts are for the \
                cores your settings keep free now."
            .to_owned(),
        shows: "A run that is alone".to_owned(),
        options: vec![
            offer(
                "keep",
                text("keep"),
                &format!("A run uses at most {usual}, also when it is alone."),
                cores.map(|(all, used)| meter(used, all)),
            ),
            offer(
                "lend",
                text("lend"),
                &format!(
                    "A run that is alone uses {all}, less what other programs use. When a second \
                     run comes, the two share {usual}: the first goes down to its part as its \
                     running tests end, and then takes longer. Memory stays as it is."
                ),
                cores.map(|(all, _)| meter(all, all)),
            ),
        ],
        recommended: 0,
        names: plain,
        own: no_sketch,
    }
}

fn meter(used: u64, all: u64) -> Sketch {
    Sketch::Meter(Meter {
        marks: None,
        filled: used,
        taken: 0,
        whole: all,
        filled_is: format!("{} for a run alone", count(used)),
        taken_is: String::new(),
        rest_is: format!("{} kept free", all - used),
    })
}

pub(in crate::commands::setup) fn priority() -> Def {
    let option = |word: &str, says: &str, order: &[&str]| -> Offer {
        offer(word, text(word), says, lines(order))
    };
    Def {
        spot: Spot::Home("reserve.priority"),
        title: "Priority of builds and tests",
        short: "Priority",
        helps: "Who goes first when every core is busy. On an idle machine it changes nothing. \
                Take `low` when a run that is alone may use every core, the setting before this \
                one: `lend` at the normal priority makes a desktop slow."
            .to_owned(),
        shows: "Who goes first on busy cores".to_owned(),
        options: vec![
            option(
                "normal",
                "Tests have the priority of the shell that starts them, and Rust builds go after \
                 them. On Linux with systemd a whole suite already gets a smaller share than \
                 other programs.",
                &[
                    "1  your editor, other programs, and tests",
                    "2  Rust builds",
                ],
            ),
            option(
                "low",
                "Everything a run starts gives way to your other programs, so a run takes longer \
                 while they work, and a test with a tight time limit can run over it. A container \
                 keeps the priority Docker gives it.",
                &[
                    "1  your editor and every other program",
                    "2  tests, lint and type checks",
                    "3  Rust builds",
                ],
            ),
        ],
        recommended: 0,
        names: plain,
        own: no_sketch,
    }
}

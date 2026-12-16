//! The choices `fastgate setup` offers on the story's machine of 32 threads and 64 GiB, as the
//! program would hand them to the view: each with its options, what each means and a sketch.

use crate::setup::{Choice, Kind, Lane, Meter, Opt, Part, Row, Sketch};
use crate::theme::Scheme;

/// Where the story says a pick of setup is saved.
pub(crate) const FILE: &str = "/home/dev/.fastgate/fastgate.toml";

const THREADS: u64 = 32;

pub(crate) fn all() -> Vec<Choice> {
    vec![
        theme(),
        cores(),
        tips(),
        passes(),
        cleanup_after(),
        cleanup_keep(),
    ]
}

fn opt(label: &str, says: &str, sketch: Option<Sketch>) -> Opt {
    Opt {
        label: label.to_owned(),
        says: says.to_owned(),
        sketch,
        row: None,
        warns: false,
    }
}

fn choice(key: &str, title: &str, short: &str, helps: &str, shows: &str) -> Choice {
    Choice {
        key: key.to_owned(),
        title: title.to_owned(),
        short: short.to_owned(),
        helps: helps.to_owned(),
        shows: shows.to_owned(),
        options: Vec::new(),
        recommended: 0,
        picked: 0,
        theme: false,
    }
}

fn theme() -> Choice {
    let mut theme = choice(
        "theme",
        "Colours of the live view",
        "Theme",
        "How `fastgate tui` looks. The box draws itself in the theme you pick, so move through \
         them to see each. Costs nothing.",
        "A run in this theme",
    );
    theme.options = Scheme::ALL
        .iter()
        .map(|s| opt(s.name(), "", None))
        .collect();
    theme.theme = true;
    theme
}

fn meter(used: u64) -> Option<Sketch> {
    Some(Sketch::Meter(Meter {
        filled: used,
        taken: 0,
        whole: THREADS,
        filled_is: format!("{used} cores for tests"),
        taken_is: String::new(),
        rest_is: format!("{} kept free", THREADS - used),
    }))
}

fn cores() -> Choice {
    let mut cores = choice(
        "reserve.cpu",
        "Cores tests may use",
        "Cores",
        "fastgate runs tests on these cores and leaves the rest to you: the editor, the browser, \
         a build of your own.",
        "On this machine",
    );
    let share = |used: u64, what: &str| {
        let n = THREADS * used / 100;
        opt(
            &format!("{n} cores ({used}%)"),
            &format!("{what} Tests use {n} of {THREADS} cores."),
            meter(n),
        )
    };
    cores.options = vec![
        share(75, "Fast tests, and room for the editor."),
        share(50, "A quiet machine."),
        share(90, "The fastest tests; the editor can lag."),
    ];
    cores.options.extend((1..=THREADS).map(|n| Opt {
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n == 24,
        }),
        ..opt(
            &format!("{n} cores"),
            &format!("Tests use {n} of {THREADS} cores."),
            meter(n),
        )
    }));
    cores
}

fn tips() -> Choice {
    let mut tips = choice(
        "general.show-insights",
        "Tips after a run",
        "Tips",
        "fastgate keeps the time of every test, so it can see a test become slower.",
        "The end of a run",
    );
    let result = "✓ 412 passed in 8.2s".to_owned();
    let lines = |more: &[&str]| {
        let mut all = vec![result.clone()];
        all.extend(more.iter().map(|l| (*l).to_owned()));
        Some(Sketch::Lines(all))
    };
    tips.options = vec![
        opt(
            "on",
            "A line or two after the result, only when something is new.",
            lines(&["Investigate the slowdown in core. The recent median rose from 6.1s to 8.2s."]),
        ),
        opt(
            "off",
            "The result alone. `fastgate times` still shows the times.",
            lines(&[]),
        ),
    ];
    tips
}

fn chart(stored: bool) -> Option<Sketch> {
    let full = || {
        vec![
            Part {
                kind: Kind::Build,
                tenths: 400,
            },
            Part {
                kind: Kind::Test,
                tenths: 200,
            },
        ]
    };
    let answered = || {
        vec![Part {
            kind: Kind::Test,
            tenths: 3,
        }]
    };
    let lane = |label: &str, parts, note: &str| Lane {
        label: label.to_owned(),
        parts,
        note: note.to_owned(),
    };
    let back = match stored {
        true => lane(
            "Back a week later",
            answered(),
            "0.3 s: its passes are still stored",
        ),
        false => lane("Back a week later", full(), "60 s: it runs again"),
    };
    Some(Sketch::Chart(vec![
        lane("First run", full(), "60 s"),
        lane("Nothing changed", answered(), "0.3 s"),
        back,
    ]))
}

fn passes() -> Choice {
    let mut passes = choice(
        "retention.max-pass-bytes",
        "Stored passes, and their room per project",
        "Passes",
        "When nothing a test reads has changed, fastgate answers with the pass it stored instead \
         of running the test again.",
        "How long a run takes, in a project whose first run takes a minute",
    );
    let off = Opt {
        warns: true,
        ..opt("off", "Every run runs every test again.", chart(false))
    };
    passes.options = vec![
        off,
        opt("256 MiB", "Keeps yesterday's branches.", chart(false)),
        opt(
            "512 MiB",
            "Keeps a week of branches and worktrees.",
            chart(true),
        ),
        opt(
            "2 GiB",
            "For a large project or many worktrees.",
            chart(true),
        ),
    ];
    passes.recommended = 2;
    passes.picked = 2;
    passes
}

fn cleanup_after() -> Choice {
    let mut after = choice(
        "retention.old-builds-after-days",
        "Clean old Rust builds: after how many days",
        "Clean-up",
        "Builds no run used for this many days are removed, so the disk does not fill.",
        "",
    );
    after.options = ["0 days", "1 day", "2 days", "4 days"]
        .iter()
        .map(|d| opt(d, &format!("A build unused for {d} goes."), None))
        .collect();
    after.recommended = 2;
    after.picked = 2;
    after
}

fn cleanup_keep() -> Choice {
    let mut keep = choice(
        "retention.old-builds-keep",
        "Clean old Rust builds: copies of each crate always kept",
        "Kept",
        "However old, this many builds of each crate stay.",
        "",
    );
    keep.options = ["2", "4", "8", "12", "16"]
        .iter()
        .map(|n| opt(n, &format!("{n} copies of each crate stay."), None))
        .collect();
    keep.recommended = 1;
    keep.picked = 1;
    keep
}

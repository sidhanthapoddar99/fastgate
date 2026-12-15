//! The choices `fastgate setup` offers: where each is kept, its options, the one fastgate
//! recommends, and what it does for the person and costs. The recommended option is always the
//! value fastgate uses when nothing is set, so taking every recommendation writes nothing.

use fastgate_tui::Scheme;
use fastgate_tui::setup::Choice;
use fastgate_workspace::config::edit::{Key, Setting};

/// Where a choice is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spot {
    /// `theme` in `tui.toml` in the home.
    View,
    /// A key of the global `fastgate.toml` in the home.
    Global(Key<'static>),
}

impl Spot {
    /// The name the JSON document and the plan use.
    pub(super) fn name(self) -> String {
        match self {
            Self::View => "theme".to_owned(),
            Self::Global(key) => key.to_string(),
        }
    }
}

/// One choice and its options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Def {
    pub(super) spot: Spot,
    pub(super) title: &'static str,
    pub(super) helps: String,
    /// Each option's label and the value it means; `None` means nothing set.
    pub(super) options: Vec<(String, Option<Setting>)>,
    pub(super) recommended: usize,
}

/// What this machine can offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Machine {
    /// Whether old Rust builds can be cleaned here: Linux only.
    pub(super) cleans_builds: bool,
    /// The whole GiB of memory disk to offer for Rust builds, when there is room for it.
    pub(super) ram_gib: Option<u64>,
}

const MIB: i64 = 1 << 20;

/// Every choice this machine offers, in the order the screen asks them.
pub(super) fn defs(machine: Machine) -> Vec<Def> {
    let mut defs = vec![theme(), reserve(), insights(), passes()];
    if machine.cleans_builds {
        defs.push(old_builds());
    }
    if let Some(gib) = machine.ram_gib {
        defs.push(ram(gib));
    }
    defs
}

fn theme() -> Def {
    let options: Vec<_> = Scheme::ALL
        .iter()
        .map(|s| {
            (
                s.name().to_owned(),
                Some(Setting::Text(s.name().to_owned())),
            )
        })
        .collect();
    let recommended = Scheme::ALL
        .iter()
        .position(|s| *s == Scheme::Violet)
        .unwrap_or(0);
    Def {
        spot: Spot::View,
        title: "Colours of the live view",
        helps: "How `fastgate tui` looks. This screen draws in the theme you pick, so move \
                through them to see each. Costs nothing."
            .to_owned(),
        options,
        recommended,
    }
}

fn reserve() -> Def {
    let text = |t: &str| Some(Setting::Text(t.to_owned()));
    Def {
        spot: Spot::Global(Key {
            table: "reserve",
            name: "cpu",
        }),
        title: "Cores kept free for everything else",
        helps: "Test runs from every project and agent never use these cores, so your editor and \
                your agents stay quick while tests run. Keeping more free makes test runs slower."
            .to_owned(),
        options: vec![
            ("25%".to_owned(), text("25%")),
            ("50%".to_owned(), text("50%")),
            ("10%".to_owned(), text("10%")),
        ],
        recommended: 0,
    }
}

fn insights() -> Def {
    Def {
        spot: Spot::Global(Key {
            table: "general",
            name: "show-insights",
        }),
        title: "Tips after a run",
        helps: "After a run, fastgate says when a test became slower or a new slow test \
                appeared, and what to do about it. Costs a line or two, only when there is \
                something new."
            .to_owned(),
        options: on_off(),
        recommended: 0,
    }
}

fn passes() -> Def {
    let bytes = |n: i64| Some(Setting::Number(n));
    Def {
        spot: Spot::Global(Key {
            table: "retention",
            name: "max-pass-bytes",
        }),
        title: "Room for stored passes, per project",
        helps: "A stored pass lets a test that did not change answer at once, in every worktree. \
                More room keeps the passes of more branches and worktrees; less saves disk."
            .to_owned(),
        options: vec![
            ("512 MiB".to_owned(), bytes(512 * MIB)),
            ("2 GiB".to_owned(), bytes(2048 * MIB)),
            ("128 MiB".to_owned(), bytes(128 * MIB)),
        ],
        recommended: 0,
    }
}

fn old_builds() -> Def {
    Def {
        spot: Spot::Global(Key {
            table: "retention",
            name: "clean-old-builds",
        }),
        title: "Clean old Rust builds once a day",
        helps: "Removes the old versions that the Rust compiler keeps for incremental builds, \
                once no build used them for two days, never the newest ones of a crate. Saves many \
                gigabytes; a crate left alone that long builds a little longer once."
            .to_owned(),
        options: on_off(),
        recommended: 0,
    }
}

fn ram(gib: u64) -> Def {
    Def {
        spot: Spot::Global(Key {
            table: "ram",
            name: "budget",
        }),
        title: "Rust builds in memory",
        helps: format!(
            "Puts Rust build output on the memory disk: small edits build faster and the disk \
             wears less. Uses up to {gib} GiB of memory, which the queue counts, and the builds \
             are gone after a restart. `fastgate doctor` can size it from your runs."
        ),
        options: vec![
            ("off".to_owned(), None),
            (
                format!("{gib} GiB"),
                Some(Setting::Text(format!("{gib}GiB"))),
            ),
        ],
        recommended: 0,
    }
}

fn on_off() -> Vec<(String, Option<Setting>)> {
    vec![
        ("on".to_owned(), Some(Setting::Flag(true))),
        ("off".to_owned(), Some(Setting::Flag(false))),
    ]
}

/// The GiB of memory disk to offer for Rust builds: a quarter of its free room, at most 16 GiB,
/// and nothing when that is less than 2 GiB.
pub(super) fn ram_gib(tmpfs_free_bytes: u64) -> Option<u64> {
    let gib = (tmpfs_free_bytes / 4 / (1 << 30)).min(16);
    (gib >= 2).then_some(gib)
}

impl Def {
    /// The option that `now` names, adding it as an option of its own when it is none of them, so a
    /// value someone set is never lost by passing over its choice. A setting that is not set picks
    /// the option that means it: the recommended one.
    pub(super) fn pick(&mut self, now: Option<&Setting>) -> usize {
        let Some(now) = now else {
            return self.recommended;
        };
        if let Some(at) = self
            .options
            .iter()
            .position(|(_, v)| v.as_ref() == Some(now))
        {
            return at;
        }
        self.options
            .push((format!("{} (set now)", label(now)), Some(now.clone())));
        self.options.len() - 1
    }

    /// The screen's choice, picking `picked`.
    pub(super) fn choice(&self, picked: usize) -> Choice {
        Choice {
            key: self.spot.name(),
            title: self.title.to_owned(),
            helps: self.helps.clone(),
            options: self.options.iter().map(|(l, _)| l.clone()).collect(),
            recommended: self.recommended,
            picked,
            theme: self.spot == Spot::View,
        }
    }
}

/// A value as a person reads it.
pub(super) fn label(value: &Setting) -> String {
    match value {
        Setting::Text(text) => text.clone(),
        Setting::Flag(true) => "on".to_owned(),
        Setting::Flag(false) => "off".to_owned(),
        Setting::Number(n) => n.to_string(),
    }
}

//! The choices `fastgate setup` offers: where each is kept, its options, the one fastgate
//! recommends, and what each option means for the person, with a sketch of what it does on this
//! machine. The recommended option is always the value fastgate uses when nothing is set, so
//! taking every recommendation writes nothing.

mod each;

use fastgate_tui::setup::{Choice, Opt, Row, Sketch};
use fastgate_workspace::config::edit::Setting;

/// Where a choice is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spot {
    /// `theme` in `tui.toml` in the home.
    View,
    /// A key of `fastgate.yaml` in the home, with dots.
    Home(&'static str),
}

impl Spot {
    /// The name the JSON document and the plan use.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::View => "theme",
            Self::Home(key) => key,
        }
    }
}

/// One choice and its options.
#[derive(Debug, Clone)]
pub(super) struct Def {
    pub(super) spot: Spot,
    pub(super) title: &'static str,
    /// A word or two for the screen's row of steps.
    pub(super) short: &'static str,
    pub(super) helps: String,
    /// The head over the picked option's sketch.
    pub(super) shows: String,
    pub(super) options: Vec<Offer>,
    pub(super) recommended: usize,
    /// The label of a value someone set that is none of the options.
    names: fn(&Setting, &Machine) -> String,
    /// The sketch and meaning of a value someone set that is none of the options.
    own: fn(&Setting, &Machine) -> Option<Sketch>,
}

/// One option: its label, the value it means (`None` means nothing set), what it means for the
/// person, and what it does on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Offer {
    pub(super) label: String,
    pub(super) value: Option<Setting>,
    pub(super) says: String,
    pub(super) sketch: Option<Sketch>,
    /// The row it shares with its neighbours on the screen, such as `manual`.
    pub(super) row: Option<Row>,
    /// Whether what it means is a warning, such as an option that turns a saving off.
    pub(super) warns: bool,
}

/// What this machine can offer and what it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Machine {
    pub(super) ci: bool,
    /// Whether old Rust builds can be cleaned here: Linux and macOS.
    pub(super) cleans_builds: bool,
    /// Whether Rust builds can keep files in memory here: Linux.
    pub(super) ram_builds: bool,
    /// The whole GiB of memory disk to suggest for Rust builds, when there is room for it.
    pub(super) ram_gib: Option<u64>,
    /// The most GiB recommended for Rust builds in memory, and 0 on a small computer. It only
    /// warns: every size can be picked. `None` when the memory could not be read.
    pub(super) ram_most_gib: Option<u64>,
    /// The threads tests may run on, when they could be counted.
    pub(super) threads: Option<u64>,
    pub(super) disk: Option<(u64, &'static str)>,
    /// The memory disk's free room in whole GiB, when it could be read.
    pub(super) room_gib: Option<u64>,
    /// All the machine's memory in bytes, when it could be read.
    pub(super) memory_bytes: Option<u64>,
    /// The memory in use now in whole GiB, when it could be read.
    pub(super) used_gib: Option<u64>,
    /// `reserve.cpu` as the home's file holds it now; `None` for fastgate's default.
    pub(super) reserve_cpu: Option<String>,
}

/// Every choice this machine offers, in the order the screen asks them.
pub(super) fn defs(machine: &Machine) -> Vec<Def> {
    let mut defs = vec![
        each::theme(),
        each::reserve(machine),
        each::memory_share(machine),
        each::idle_cores(machine),
        each::priority(),
        each::insights(),
        each::passes(),
        each::history_days(),
        each::cache_days(),
    ];
    if machine.cleans_builds {
        defs.push(each::old_builds_after());
        defs.push(each::old_builds_keep());
    }
    if machine.ram_builds {
        defs.push(each::ram(machine));
        defs.push(each::empty_after());
    }
    defs
}

/// The GiB of memory disk to suggest for Rust builds: a quarter of its free room, and
/// nothing when that is less than 2 GiB. A person can pick any size all the same.
pub(super) fn ram_gib(tmpfs_free_bytes: u64) -> Option<u64> {
    let gib = tmpfs_free_bytes / 4 / (1 << 30);
    (gib >= 2).then_some(gib)
}

impl Def {
    /// The option that `now` names, adding it as an option of its own when it is none of them, so a
    /// value someone set is never lost by passing over its choice. A setting that is not set picks
    /// the option that means it: the recommended one.
    pub(super) fn pick(&mut self, now: Option<&Setting>, machine: &Machine) -> usize {
        let Some(now) = now else {
            return self.recommended;
        };
        if let Some(at) = self
            .options
            .iter()
            .position(|o| o.value.as_ref() == Some(now))
        {
            return at;
        }
        // A value set by hand goes before a shared row, which stays last.
        let at = self
            .options
            .iter()
            .position(|o| o.row.is_some())
            .unwrap_or(self.options.len());
        let mut sketch = (self.own)(now, machine);
        if let Some(Sketch::Meter(m)) = &mut sketch
            && m.marks.is_none()
            && let Some(Sketch::Meter(normal)) = &self.options[self.recommended].sketch
        {
            m.marks.clone_from(&normal.marks);
        }
        let warning = match (&self.spot, &sketch) {
            (Spot::Home("ram.budget"), _) => each::advice(now, machine),
            (_, Some(Sketch::Meter(m))) if m.marks.as_ref().is_some_and(|(n, _)| m.filled > *n) => {
                Some("Other programs may slow down.".to_owned())
            }
            _ => None,
        };
        self.options.insert(
            at,
            Offer {
                label: format!("{} (set now)", (self.names)(now, machine)),
                value: Some(now.clone()),
                warns: warning.is_some(),
                says: warning.unwrap_or_else(|| "What your settings hold now.".to_owned()),
                sketch,
                row: None,
            },
        );
        at
    }

    /// The screen's choice, picking `picked`.
    pub(super) fn choice(&self, picked: usize) -> Choice {
        Choice {
            key: self.spot.name().to_owned(),
            title: self.title.to_owned(),
            short: self.short.to_owned(),
            helps: self.helps.clone(),
            shows: self.shows.clone(),
            options: self
                .options
                .iter()
                .map(|o| Opt {
                    label: o.label.clone(),
                    says: o.says.clone(),
                    sketch: o.sketch.clone(),
                    row: o.row.clone(),
                    warns: o.warns,
                })
                .collect(),
            recommended: self.recommended,
            picked,
            theme: self.spot == Spot::View,
        }
    }
}

/// A value as a person reads it, whatever the machine.
fn plain(value: &Setting, _: &Machine) -> String {
    label(value)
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

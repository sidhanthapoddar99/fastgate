//! Rust builds that could keep compiler files in RAM and did not: the computer has a RAM budget
//! that a project never uses, or it has none though its builds write much. The runs say where
//! their builds went and why. What the computer's config says now comes from the caller.

use crate::compare::FEW;
use crate::findings::since;
use crate::numbers::phase;
use crate::summary::groups;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::local_time::Day;
use fastgate_base::format::bytes;
use fastgate_base::ram_builds as said;
use fastgate_diag::codes::run::{RAM_BUDGET_UNSET, RAM_BUDGET_UNUSED};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Less than this is not worth a change of the config, as with the other advice about writes.
const WORTH: u64 = 1_000_000_000;
/// A budget takes memory from every other program, so its line is higher. In the weeks that were
/// looked at, the builds of a project with five runs or more wrote either less than 4 GB in all or
/// more than 11 GB.
const MUCH: u64 = 10_000_000_000;
/// RAM took 55 to 65 % of what the builds of one large workspace wrote.
const SAVED_PERCENT: u64 = 50;

/// What the computer's config says of Rust builds in RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RamBudget {
    Set,
    /// Nobody chose yet, and so many GiB suit the computer.
    Unset {
        suits_gib: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RamAdvice {
    pub code: &'static str,
    /// The project whose builds wrote the most of it.
    pub project: String,
    /// The runs that built Rust tests without RAM.
    pub runs: usize,
    pub first_ms: i64,
    pub written_bytes: u64,
    /// Why no RAM was used, as the runs say it. `None` when no budget is set.
    pub reason: Option<String>,
    /// What to write in `~/.fastgate/fastgate.yaml`, when no budget is set.
    pub config: Option<String>,
    /// How much less the builds may write. An estimate, for the same case.
    pub may_save_bytes: Option<u64>,
    pub message: String,
    pub next: Vec<String>,
    /// The short form, for a person.
    #[serde(skip)]
    pub title: String,
    #[serde(skip)]
    pub action: String,
}

/// A target of a run whose build compiled something.
struct Build<'a> {
    run: &'a Command,
    place: &'a str,
    reason: &'a str,
    written: u64,
}

/// Some builds together.
#[derive(Default)]
struct Seen<'a> {
    runs: BTreeSet<&'a str>,
    first_ms: Option<i64>,
    written: u64,
}

/// What to change for the builds of these runs, oldest first. `None` for the budget: the owner
/// turned RAM off, the computer is too small for it, or nobody can say.
pub fn ram_advice(runs: &[&Command], days: &[Day], budget: Option<RamBudget>) -> Vec<RamAdvice> {
    let projects = groups(runs, |run| run.project.clone()).into_iter();
    let projects = projects.map(|(project, runs)| (project, builds(&runs)));
    let mut rows: Vec<RamAdvice> = match budget {
        None => Vec::new(),
        Some(RamBudget::Set) => projects
            .filter_map(|(project, builds)| unused(&project, &builds, days))
            .collect(),
        Some(RamBudget::Unset { suits_gib }) => {
            let projects: Vec<_> = projects.collect();
            unset(&projects, days, suits_gib).into_iter().collect()
        }
    };
    rows.sort_by_key(|row| std::cmp::Reverse(row.written_bytes));
    rows
}

fn builds<'a>(runs: &[&'a Command]) -> Vec<Build<'a>> {
    let of_run = |run: &'a Command| run.targets.iter().filter_map(|t| Build::of(run, t));
    runs.iter().flat_map(|run| of_run(run)).collect()
}

/// The budget is set, and every build of the project went past it.
fn unused(project: &str, builds: &[Build<'_>], days: &[Day]) -> Option<RamAdvice> {
    if builds.iter().any(Build::used_ram) {
        return None;
    }
    let mut reasons: BTreeMap<&str, Seen<'_>> = BTreeMap::new();
    for build in builds {
        if let Some(why) = build.why_no_ram() {
            reasons.entry(why).or_default().add(build);
        }
    }
    let (why, seen) = reasons
        .into_iter()
        .max_by_key(|(_, seen)| (seen.runs.len(), seen.written))?;
    if seen.runs.len() < FEW || seen.written < WORTH {
        return None;
    }
    let what = seen.told(days);
    let setting = setting(why).map_or_else(String::new, |setting| format!(" {setting}"));
    Some(RamAdvice {
        title: format!("Rust builds used no RAM in {what}, though `ram.budget` is set"),
        action: format!("The runs say: {why}.{setting}"),
        message: format!(
            "`ram.budget` is set on this computer, and the Rust builds of this project used none of it in {what}. They wrote {}. The runs say: {why}.{setting}",
            bytes(seen.written)
        ),
        reason: Some(why.to_owned()),
        ..seen.advice(&RAM_BUDGET_UNUSED, project)?
    })
}

/// No budget is set, and the builds that one would serve wrote much. All projects share a budget.
fn unset(projects: &[(String, Vec<Build<'_>>)], days: &[Day], suits_gib: u64) -> Option<RamAdvice> {
    // Somebody had a budget and took it out again.
    if projects.iter().flat_map(|(_, b)| b).any(Build::used_ram) {
        return None;
    }
    let (all, project) = served(projects)?;
    if all.runs.len() < FEW || all.written < MUCH {
        return None;
    }
    let what = all.told(days);
    let saves = all.written / 100 * SAVED_PERCENT;
    let config = format!("ram: {{ budget: {suits_gib}GiB }}");
    let action = format!(
        "The owner of this computer can write `{config}` in `~/.fastgate/fastgate.yaml`. It may save about half, so some {} (an estimate).",
        bytes(saves)
    );
    Some(RamAdvice {
        title: format!("Rust builds wrote so much in {what}, and no `ram.budget` is set"),
        message: format!(
            "Rust builds wrote {} in {what}, and this computer has no `ram.budget` that keeps their compiler files in RAM. {action}",
            bytes(all.written)
        ),
        action,
        config: Some(config),
        may_save_bytes: Some(saves),
        next: ["fastgate", "doctor"].map(str::to_owned).to_vec(),
        ..all.advice(&RAM_BUDGET_UNSET, project)?
    })
}

/// The builds that a budget would serve, and the project whose builds wrote the most of it.
fn served<'a>(projects: &'a [(String, Vec<Build<'a>>)]) -> Option<(Seen<'a>, &'a str)> {
    let mut all = Seen::default();
    let mut most: Option<(u64, &str)> = None;
    for (project, builds) in projects {
        // A run with other kinds of check does not say that the config keeps a build out of RAM, and another run does.
        if builds.iter().any(Build::is_kept_out) {
            continue;
        }
        let mut own = Seen::default();
        for build in builds.iter().filter(|build| build.lacks_a_budget()) {
            own.add(build);
            all.add(build);
        }
        most = most.max(Some((own.written, project)));
    }
    Some((all, most?.1))
}

/// Whether a build of this run kept compiler files in RAM, which disproves every finding here.
pub fn used_ram(run: &Command) -> bool {
    let builds = run.targets.iter().filter_map(|t| Build::of(run, t));
    builds.into_iter().any(|build| build.used_ram())
}

impl<'a> Build<'a> {
    fn of(run: &'a Command, target: &'a TargetCost) -> Option<Self> {
        let (place, reason) = target.placement.as_ref()?;
        let built = phase(target, |phases| phases.build)?;
        let reason = reason.as_deref().unwrap_or_default();
        (!built.is_zero() && reason != said::NOT_CARGO).then(|| Self {
            run,
            place,
            reason,
            written: target.writes.as_ref().map_or(0, |(bytes, _)| *bytes),
        })
    }

    fn used_ram(&self) -> bool {
        matches!(self.place, "ram" | "mixed")
    }

    /// What kept it out of RAM though there was a budget. `None` when the run does not say it, or
    /// had no budget then.
    fn why_no_ram(&self) -> Option<&'a str> {
        let after = |mark| self.reason.split_once(mark).map(|(_, why)| why);
        // Of several reasons the first is the most frequent one, each with its count behind it.
        let of_crates = after(said::CRATES_ON_DISK).and_then(|why| why.split(" (").next());
        let why = of_crates
            .or_else(|| after(said::NO_RAM))
            .or_else(|| (self.place == "disk").then_some(self.reason))?;
        let budget = [said::NO_BUDGET, said::ZERO_BUDGET].contains(&why);
        (!why.is_empty() && !budget).then_some(why)
    }

    /// Whether a budget is all that it lacks, as far as the run says.
    fn lacks_a_budget(&self) -> bool {
        self.place == "lane" || self.reason.contains(said::NO_BUDGET)
    }

    /// Whether the project's or Cargo's own settings keep it out of RAM with any budget.
    fn is_kept_out(&self) -> bool {
        [
            said::FOLDER_OUTSIDE,
            said::FOLDER_LINK,
            said::FOLDER_FROM_SHELL,
            said::WRAPPED,
            said::CARGO_CHOSE,
            said::WORKSPACE_ELSEWHERE,
            said::OWN_COMPILER,
        ]
        .iter()
        .any(|why| self.reason.contains(why))
    }
}

impl<'a> Seen<'a> {
    fn add(&mut self, build: &Build<'a>) {
        self.runs.insert(&build.run.id);
        self.written = self.written.saturating_add(build.written);
        let at = build.run.started_ms;
        self.first_ms = Some(self.first_ms.map_or(at, |first| first.min(at)));
    }

    /// So many runs, and since when.
    fn told(&self, days: &[Day]) -> String {
        let since = self.first_ms.map_or_else(String::new, |at| since(days, at));
        format!("{} runs{since}", self.runs.len())
    }

    /// The numbers. The words are the caller's.
    fn advice(&self, code: &fastgate_diag::Code, project: &str) -> Option<RamAdvice> {
        Some(RamAdvice {
            code: code.id,
            project: project.to_owned(),
            runs: self.runs.len(),
            first_ms: self.first_ms?,
            written_bytes: self.written,
            reason: None,
            config: None,
            may_save_bytes: None,
            message: String::new(),
            next: ["fastgate", "explain", code.id].map(str::to_owned).to_vec(),
            title: String::new(),
            action: String::new(),
        })
    }
}

/// Which setting is in the way, for a reason that has one.
fn setting(why: &str) -> Option<&'static str> {
    Some(match why {
        said::FOLDER_OUTSIDE => {
            "Let `target-dir`, or the setting in `.cargo/config.toml`, name a folder inside the checkout."
        }
        said::FOLDER_LINK => {
            "Put a real folder in place of the link, or let `target-dir` name another folder inside the checkout."
        }
        said::FOLDER_FROM_SHELL => {
            "That is `CARGO_TARGET_DIR` or `CARGO_BUILD_TARGET_DIR`. Unset it, or name a folder inside the checkout as `target-dir` in `.fastgate/languages/rust.yaml`."
        }
        said::WRAPPED => {
            "That is its `wrap`. Write `wrap: []` on the Rust groups that can do without it."
        }
        said::CARGO_CHOSE => {
            "That is `CARGO_BUILD_BUILD_DIR`, `CARGO_BUILD_TARGET`, or `build-dir` or `target` in a `.cargo/config.toml`. Take the setting out."
        }
        said::OWN_COMPILER => {
            "That is `rustc`, `rustc-wrapper` or `rustc-workspace-wrapper` in Cargo's settings, or a variable such as `RUSTC_WRAPPER`. Take it out where the tests can do without it."
        }
        said::FIRST_BUILD => {
            "So no build left such files. Check whether something deletes the build folder between the runs, or turns such files off, as `CARGO_INCREMENTAL=0` and `build-type: release` do."
        }
        _ if why.contains("ram.budget") => "A larger `ram.budget` gives them room.",
        _ => return None,
    })
}

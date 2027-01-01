//! Rust packages that Cargo compiled again and again with the packages that use them: after edits
//! of the package, or only because it watches Git. A build has one cause, so it counts for one of
//! the two findings.

use fastgate_analytics::commands::Command;
use fastgate_base::format::{bytes, duration};
use fastgate_base::rebuilt::{Cause, Rebuilt};
use fastgate_diag::codes::run::{BUILT_FOR_GIT, REBUILT_PROGRAMS};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// Less is not worth a change of the project, as with the other advice about writes.
const WORTH: u64 = 1_000_000_000;
/// As much, where the computer does not count what a build writes.
const WORTH_MS: u64 = 60_000;
const EDITS: usize = 5;
/// Each of these builds did only needless work, so few show that it comes back.
const GIT_RUNS: usize = 3;

#[derive(Debug, Serialize)]
pub struct RebuildAdvice {
    pub code: &'static str,
    pub project: String,
    pub package: String,
    /// The runs that built it again.
    pub runs: usize,
    /// The different edits, for FG6924.
    pub edits: Option<usize>,
    /// The workspace packages that use it, directly or through others, for FG6924.
    pub users: Option<u32>,
    /// The files of Git that it watches, for FG6930.
    pub watches: Vec<String>,
    /// The other packages that watch Git in the same builds, for FG6930.
    pub also: Vec<String>,
    /// The most packages that one of these builds compiled.
    pub packages: u32,
    pub written_bytes: Option<u64>,
    /// For each edit, or for each run of FG6930.
    pub average_bytes: Option<u64>,
    pub time_ms: u64,
    pub average_ms: u64,
    /// The test programs that the edits built again, for FG6924.
    pub programs: Vec<ProgramSize>,
    pub message: String,
    pub next: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ProgramSize {
    pub name: String,
    pub total_bytes: u64,
}

/// The builds of one package for one reason.
#[derive(Default)]
struct Group<'a> {
    runs: BTreeSet<&'a str>,
    edits: BTreeSet<&'a str>,
    users: u32,
    watches: BTreeSet<&'a str>,
    also: BTreeSet<&'a str>,
    packages: u32,
    written: Option<u64>,
    time_ms: u64,
    programs: BTreeMap<&'a str, u64>,
}

type Groups<'a> = BTreeMap<(&'a str, &'a str), Group<'a>>;

/// The caller supplies the same seven days as the other Improve comparisons.
pub fn recurring_builds(runs: &[&Command]) -> Vec<RebuildAdvice> {
    let (mut edited, mut git) = (Groups::new(), Groups::new());
    for run in runs {
        for build in run.targets.iter().flat_map(|target| &target.rebuilt) {
            match &build.cause {
                Some(Cause::Edit {
                    package,
                    users,
                    content,
                }) if build.packages > 1 && build.written_bytes.is_some() => {
                    let group = edited.entry((&run.project, package)).or_default();
                    group.add(run, build);
                    group.edits.insert(content);
                    group.users = group.users.max(*users);
                    group.add_programs(build);
                }
                Some(Cause::Git { watches }) => add_git(&mut git, run, build, watches),
                _ => {}
            }
        }
    }
    let edited = edited
        .into_iter()
        .filter_map(|(at, group)| group.edited(at));
    let git = git.into_iter().filter_map(|(at, group)| group.git(at));
    let mut rows: Vec<_> = edited.chain(git).collect();
    rows.sort_by_key(|row| Reverse((row.written_bytes, row.time_ms)));
    rows
}

/// A build that several packages made counts for each of them, because no one repair ends it.
fn add_git<'a>(
    groups: &mut Groups<'a>,
    run: &'a Command,
    build: &'a Rebuilt,
    watches: &'a BTreeMap<String, Vec<String>>,
) {
    for (package, files) in watches {
        let group = groups.entry((&run.project, package)).or_default();
        group.add(run, build);
        group.watches.extend(files.iter().map(String::as_str));
        let others = watches.keys().filter(|other| *other != package);
        group.also.extend(others.map(String::as_str));
    }
}

impl<'a> Group<'a> {
    fn add(&mut self, run: &'a Command, build: &Rebuilt) {
        self.runs.insert(&run.id);
        self.packages = self.packages.max(build.packages);
        self.time_ms = self.time_ms.saturating_add(build.wall_ms);
        if let Some(written) = build.written_bytes {
            self.written = Some(self.written.unwrap_or(0).saturating_add(written));
        }
    }

    fn add_programs(&mut self, build: &'a Rebuilt) {
        for (name, size) in &build.programs {
            let total = self.programs.entry(name).or_default();
            *total = total.saturating_add(*size);
        }
    }

    /// To split a package helps only when several others use it, so it takes two users.
    fn edited(self, (project, package): (&str, &str)) -> Option<RebuildAdvice> {
        let edits = self.edits.len();
        if edits < EDITS || self.users < 2 {
            return None;
        }
        let average = self.written? / edits as u64;
        if average < WORTH {
            return None;
        }
        let mut programs: Vec<_> = self
            .programs
            .iter()
            .map(|(name, total)| ProgramSize {
                name: (*name).to_owned(),
                total_bytes: *total,
            })
            .collect();
        programs.sort_by_key(|program| Reverse(program.total_bytes));
        let row = RebuildAdvice {
            edits: Some(edits),
            users: Some(self.users),
            programs,
            ..self.row(REBUILT_PROGRAMS.id, (project, package), edits)
        };
        Some(row.described(|row| row.edits_told(edits, self.users, average)))
    }

    fn git(self, at: (&str, &str)) -> Option<RebuildAdvice> {
        let much = self.written.is_some_and(|written| written >= WORTH) || self.time_ms >= WORTH_MS;
        if self.runs.len() < GIT_RUNS || !much {
            return None;
        }
        let owned = |names: &BTreeSet<&str>| names.iter().map(|name| (*name).to_owned()).collect();
        let row = RebuildAdvice {
            watches: owned(&self.watches),
            also: owned(&self.also),
            ..self.row(BUILT_FOR_GIT.id, at, self.runs.len())
        };
        Some(row.described(RebuildAdvice::git_told))
    }

    /// What both findings have. `count` is how many edits or runs the averages are for.
    fn row(
        &self,
        code: &'static str,
        (project, package): (&str, &str),
        count: usize,
    ) -> RebuildAdvice {
        RebuildAdvice {
            code,
            project: project.to_owned(),
            package: package.to_owned(),
            runs: self.runs.len(),
            edits: None,
            users: None,
            watches: Vec::new(),
            also: Vec::new(),
            packages: self.packages,
            written_bytes: self.written,
            average_bytes: self.written.map(|written| written / count as u64),
            time_ms: self.time_ms,
            average_ms: self.time_ms / count as u64,
            programs: Vec::new(),
            message: String::new(),
            next: ["fastgate", "explain", code].map(str::to_owned).to_vec(),
        }
    }
}

impl RebuildAdvice {
    fn described(self, message: impl Fn(&Self) -> String) -> Self {
        Self {
            message: message(&self),
            ..self
        }
    }

    /// The package as `it`, and how many others one build compiled with it at most.
    pub(crate) fn it_and_others(&self) -> String {
        match self.packages.saturating_sub(1) {
            0 => "it".to_owned(),
            1 => "it and up to 1 other package".to_owned(),
            n => format!("it and up to {n} other packages"),
        }
    }

    /// Git's files that it watches, for a sentence.
    pub(crate) fn watched(&self) -> String {
        let names = self.watches.iter().map(|name| format!("`{name}`"));
        names.collect::<Vec<_>>().join(", ")
    }

    fn edits_told(&self, edits: usize, users: u32, average: u64) -> String {
        let largest = self.programs.iter().take(3);
        let largest: Vec<_> = largest
            .map(|program| format!("{} ({})", program.name, bytes(program.total_bytes)))
            .collect();
        let programs = match largest.as_slice() {
            [] => String::new(),
            names => format!(
                " Of the test programs that they made again, these take the most space in all: {}.",
                names.join(", ")
            ),
        };
        format!(
            "{users} workspace packages use {package}, directly or through others. In seven days {edits} edits of it made Cargo build {built} again. Each edit wrote {} and took {} of building on average.{programs} Move what changes often into a package of its own that few others use.",
            bytes(average),
            duration(self.average_ms),
            package = self.package,
            built = self.it_and_others(),
        )
    }

    fn git_told(&self) -> String {
        let written = self.written_bytes.map_or_else(String::new, |written| {
            format!(" and wrote {}", bytes(written))
        });
        let also = match self.also.as_slice() {
            [] => String::new(),
            names => format!(
                " These builds also made {} again, and each of them watches Git too, so change them all.",
                names.join(", ")
            ),
        };
        format!(
            "{package} watches Git's {watched}. In {runs} runs of the last seven days Cargo built {built} again, and no file of the project had changed. These builds took {}{written}.{also} {GIT_REPAIR}",
            duration(self.time_ms),
            package = self.package,
            runs = self.runs,
            watched = self.watched(),
            built = self.it_and_others(),
        )
    }
}

pub(crate) const GIT_REPAIR: &str = "Give test builds a fixed value, the same in every build that shares the folder, or keep the stamp in a small package that only the final program uses.";

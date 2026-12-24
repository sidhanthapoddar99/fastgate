//! All that is known of a build that served more than one target, for the mouse over it, and how a
//! wait for one reads.

use super::some;
use crate::fmt;
use crate::pages::said::Tip;
use fastgate_status::{BuildUser, CommandRun, SharedBuild, outcome};

/// The shared build at this place of the run's record.
pub(crate) fn shared_build(run: &CommandRun, at: usize) -> Option<Tip> {
    let build = run.graph.as_ref()?.builds.as_ref()?.get(at)?;
    let (sign, word) = match build.status == outcome::PASSED {
        true => ("✓", "passed"),
        false => ("✗", "failed"),
    };
    let cores = build.cpu_ms.filter(|_| build.wall_ms > 0);
    let cores = cores.map(|cpu| {
        let busy = fmt::threads(cpu as f64 / build.wall_ms as f64);
        format!("{busy} busy on average, {} in all", fmt::took(cpu))
    });
    let user = |user: &BuildUser| match user.waited_ms {
        ..WORTH_MS => user.target.clone(),
        ms => format!("{}, which waited {}", user.target, fmt::took(ms)),
    };
    let users: Vec<String> = build.users.iter().map(user).collect();
    let users: Vec<&str> = users.iter().map(String::as_str).collect();
    let packages: Vec<&str> = build.packages.iter().map(String::as_str).collect();
    let title = format!("{sign} build of {} {word}", build.title());
    let tip = Tip::new(title)
        .fact("Took", fmt::took(build.wall_ms))
        .fact(
            "Started",
            format!("{} into the run", fmt::took(build.start_ms)),
        )
        .maybe("Threads", cores)
        .maybe("Packages", (packages.len() > 2).then(|| some(&packages)));
    Some(
        tip.fact("Made by", format!("{}, in its time", build.made_by))
            .fact("Used by", some(&users)),
    )
}

/// Times under this are not worth a word.
const WORTH_MS: u64 = 1_000;

/// The shared build that `target` had to wait for longest, and for how long.
pub(crate) fn waited<'a>(run: &'a CommandRun, target: &str) -> Option<(&'a SharedBuild, u64)> {
    let builds = run.graph.as_ref()?.builds.as_ref()?.iter();
    let waited = |build: &'a SharedBuild| {
        let user = build.users.iter().find(|user| user.target == target)?;
        Some((build, user.waited_ms))
    };
    let longest = builds.filter_map(waited).max_by_key(|(_, ms)| *ms);
    longest.filter(|(_, ms)| *ms >= WORTH_MS)
}

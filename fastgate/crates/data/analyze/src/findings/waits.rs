//! Waiting for threads or for memory. What counts of each run is its wait in line.

use super::{Claim, Found, Next, Part, Rule, Sure, count, id, said};
use fastgate_analytics::commands::{Command, for_what};

pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let things = [
        ("threads", Rule::WaitedForThreads),
        ("memory", Rule::WaitedForMemory),
    ];
    let found = things.into_iter();
    found
        .filter_map(|(thing, rule)| of(thing, rule, runs))
        .collect()
}

fn of<'a>(thing: &'static str, rule: Rule, runs: &[&'a Command]) -> Option<Found<'a>> {
    let words = format!("for {thing}");
    let waited = |run: &&'a Command| {
        let kind = run.wait_kind.as_deref().and_then(for_what)?;
        let waited = run.parts.as_ref().ok()?.waited;
        (kind == words && !waited.is_zero()).then_some(Claim {
            run,
            part: Part::InLine,
            time: waited,
        })
    };
    let claims: Vec<Claim<'a>> = runs.iter().filter_map(waited).collect();
    let longest = claims.iter().max_by_key(|claim| claim.time)?;
    let n = claims.len();
    Some(Found {
        rule,
        about: None,
        title: format!("{thing}: {} waited in line", count(n, "run")),
        message: Box::new(move |time| format!("{} waited {time} for {thing}", count(n, "run"))),
        evidence: format!(
            "that is {}% of the runs, and the longest of these waits took {}",
            n * 100 / runs.len(),
            said(longest.time)
        ),
        sure: Sure::Measured,
        why: format!(
            "a wait counts whole for what held it the longest. Fewer runs at once, or narrower ones, wait less for {thing}"
        ),
        next: Next::Run(id(longest.run)),
        claims,
    })
}

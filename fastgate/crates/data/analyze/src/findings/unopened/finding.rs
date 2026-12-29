//! Renders one [`UnopenedCause`] into a `fastgate analyze` / `fastgate improve` finding.

use super::{Acc, TargetAdvice, UnopenedTarget, to_cause};
use crate::findings::{Found, Next, Rule, Sure, count, id, said};
use fastgate_analytics::commands::Command;
use fastgate_base::format::duration;
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) fn build<'a>(
    project: &str,
    recipe: &'a str,
    acc: Acc<'a>,
    runs: &[&'a Command],
    improve: bool,
) -> Found<'a> {
    let summary = to_cause(project, recipe, &acc, runs);
    let group_names = format_groups(&summary.targets);
    let groups_label = count(summary.targets.len(), "group");
    let title =
        format!("recipe {recipe}: {groups_label} ({group_names}) ran again on unopened files");
    let title = if improve {
        format!(
            "{}  {title}",
            fastgate_analytics::insights::UNOPENED_INPUTS_CODE
        )
    } else {
        title
    };
    let recipe_owned = recipe.to_owned();
    let proven = summary.proven_runs;
    let total = summary.total_runs;
    let names_for_msg = group_names.clone();
    let rec_for_msg = summary.recommendation.clone();
    let message = Box::new(move |time: &str| {
        let base = format!(
            "In {proven} of {}, recipe `{recipe_owned}` changed files that {names_for_msg} never opened. Reuse could have saved at most {time}",
            count(total, "run")
        );
        if rec_for_msg.is_empty() {
            format!("{base}. Check which outputs these groups need before changing the recipe.")
        } else {
            format!("{base}. {rec_for_msg}")
        }
    });
    let evidence = format_evidence(&summary);
    let next = match acc.latest_run {
        Some((run, target)) => Next::Why {
            target: target.to_owned(),
            run: id(run),
        },
        None => Next::Target {
            project: project.to_owned(),
            target: summary
                .targets
                .first()
                .map_or_else(String::new, |t| t.target.clone()),
        },
    };
    Found {
        rule: Rule::UnopenedRecipe,
        about: None,
        claims: acc.claims,
        title,
        message,
        evidence,
        sure: Sure::AtMost,
        why: format!(
            "so much earlier the runs had ended if {group_names} had reused their passes when recipe `{recipe}` changed unopened files"
        ),
        next,
    }
}

fn format_groups(targets: &[UnopenedTarget]) -> String {
    let shown: Vec<&str> = targets.iter().take(4).map(|t| t.target.as_str()).collect();
    if targets.len() > 4 {
        format!("{}, +{} more", shown.join(", "), targets.len() - 4)
    } else {
        shown.join(", ")
    }
}

fn format_evidence(summary: &super::UnopenedCause) -> String {
    let mut parts = Vec::new();
    let per_target: Vec<String> = summary
        .targets
        .iter()
        .map(|t| format!("{} ({}/{})", t.target, t.proven_runs, t.total_runs))
        .collect();
    parts.push(format!("proven unopened: {}", per_target.join(", ")));
    if summary.target_ms > summary.wall_ms {
        parts.push(format!(
            "combined group time: {}",
            said(Duration::from_millis(summary.target_ms))
        ));
    }
    if summary.set_end_runs > 0 {
        parts.push(format!(
            "set the end of {} of {} proven runs",
            summary.set_end_runs, summary.proven_runs
        ));
    }
    parts.join(". ")
}

pub(super) fn reads_yaml(patterns: &[String]) -> String {
    let items: Vec<String> = patterns
        .iter()
        .map(|p| {
            if p.contains(['*', '?', '[', '{', ' ', ':', '#', '\'']) {
                format!("'{}'", p.replace('\'', "''"))
            } else {
                p.clone()
            }
        })
        .collect();
    format!("reads: [{}]", items.join(", "))
}

pub(super) fn recommendation(
    recipe: &str,
    per_target: &BTreeMap<String, TargetAdvice>,
    top_listed_targets: &[&str],
    wide_targets: &[&str],
    no_build_targets: &[&str],
    (replay_runs, replay_kept, replay_saved_ms): (usize, usize, u64),
) -> String {
    let mut parts = Vec::new();
    let reads_lines: Vec<String> = per_target
        .iter()
        .filter_map(|(target, adv)| match adv {
            TargetAdvice::Reads { line, .. } => Some(format!("{target}: {line}")),
            _ => None,
        })
        .collect();
    if !reads_lines.is_empty() {
        let saved = duration(replay_saved_ms);
        parts.push(format!(
            "Try {}; in the {} kept {} this line would have saved about {} ({} reused). Change a file that the tests need and see them run.",
            reads_lines.join("; "),
            replay_kept,
            if replay_kept == 1 { "run" } else { "runs" },
            saved,
            replay_runs,
        ));
    }
    if !top_listed_targets.is_empty() {
        parts.push(format!(
            "No narrower `reads:` line for {} because the top folder of recipe `{recipe}` was listed; have recipe `{recipe}` copy less.",
            top_listed_targets.join(", ")
        ));
    }
    if !wide_targets.is_empty() {
        parts.push(format!(
            "No narrower `reads:` line for {} saved any kept run; have recipe `{recipe}` copy less.",
            wide_targets.join(", ")
        ));
    }
    if !no_build_targets.is_empty() {
        parts.push(format!(
            "No `reads:` line shown for {} because build inputs are not recorded for that runner. Verify those inputs before narrowing the recipe.",
            no_build_targets.join(", ")
        ));
    }
    parts.join(" ")
}

//! One tracked inventory, with independently validated passes for its command launches.

use super::{Credit, Hit, Pending, Plan, Source, TreeHit, recipe, sample_key, validate_entries};
use crate::commands::run::per_file::{Assignment, inventory};
use fastgate_config::{Loaded, RunKind};
use fastgate_tree::Digest;

pub(super) fn enabled_for(loaded: &Loaded, target: &str) -> bool {
    matches!(loaded.config.runs[target].kind, RunKind::PerFile(_))
}

pub(super) fn lookup(source: &Source<'_, '_>, target: &str) -> Plan {
    choose(source, target).unwrap_or_else(super::unavailable)
}

fn choose(source: &Source<'_, '_>, target: &str) -> Result<Plan, String> {
    let files = inventory(source.work.loaded, target)?;
    if files.is_empty() {
        return Ok(Plan::Run(Pending::default()));
    }
    let mut hit = Vec::new();
    let mut rerun = Vec::new();
    let mut why = None;
    for (index, answer) in answers(source, target, &files)?.into_iter().enumerate() {
        match answer {
            Ok(credit) if sample_key(source, weak(&credit)?)? => rerun.push(index),
            Ok(credit) => hit.push((index, credit)),
            Err(reason) => {
                why.get_or_insert(reason);
            }
        }
    }
    if hit.len() == files.len() {
        unchanged_inventory(source, target, &files)?;
        return Ok(Plan::Hit(Hit {
            credit: group(hit.into_iter().map(|(_, hit)| hit).collect())?,
            fallthrough: Pending::default(),
        }));
    }
    let snapshot = snapshot(hit.iter().map(|(_, hit)| hit))?;
    let credited = hit.into_iter().map(|(index, _)| index).collect();
    let files = Assignment::new(&files, credited, rerun, snapshot)?;
    let why = why.unwrap_or_else(|| "a file pass was sampled for a rerun".into());
    Ok(Plan::Run(Pending {
        tree: Some(why),
        files: Some(files),
        ..Pending::default()
    }))
}

pub(super) fn unchanged_inventory(
    source: &Source<'_, '_>,
    target: &str,
    files: &[String],
) -> Result<(), String> {
    if inventory(source.work.loaded, target)? != files {
        return Err("the tracked test inventory changed during pass validation".into());
    }
    Ok(())
}

fn answers(
    source: &Source<'_, '_>,
    target: &str,
    files: &[String],
) -> Result<Vec<Result<Credit, String>>, String> {
    let recipes = prepare(source, target, files)?;
    let entries: Vec<_> = recipes.iter().map(|prepared| (target, prepared)).collect();
    match validate_entries(source, &entries) {
        Ok(answers) => Ok(answers
            .into_iter()
            .map(|answer| {
                answer.and_then(|credit| {
                    if credit.single_pass() {
                        Ok(credit)
                    } else {
                        Err("a file pass has the wrong case count".into())
                    }
                })
            })
            .collect()),
        Err(why) => Ok(files.iter().map(|_| Err(why.clone())).collect()),
    }
}

pub(super) fn prepare(
    source: &Source<'_, '_>,
    target: &str,
    files: &[String],
) -> Result<Vec<recipe::Prepared>, String> {
    files
        .iter()
        .map(|file| recipe::prepare_file(source, target, file))
        .collect()
}

pub(super) fn snapshot_for(
    source: &Source<'_, '_>,
    target: &str,
    files: &[String],
) -> Result<([u8; 32], Vec<String>), String> {
    let answers = answers(source, target, files)?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let origins = answers
        .iter()
        .flat_map(Credit::speculative_origins)
        .map(str::to_owned)
        .collect();
    Ok((snapshot(answers.iter())?, origins))
}

fn snapshot<'a>(credits: impl IntoIterator<Item = &'a Credit>) -> Result<[u8; 32], String> {
    let mut bytes = Vec::new();
    for credit in credits {
        let strong = credit
            .tree
            .as_ref()
            .and_then(|hit| hit.strong)
            .ok_or("a file pass has no input key")?;
        bytes.extend_from_slice(&strong.0);
    }
    Ok(Digest::of(&bytes).0)
}

fn weak(credit: &Credit) -> Result<Digest, String> {
    let tree = credit.tree.as_ref().ok_or("a file pass has no recipe")?;
    let [key] = tree.keys.as_slice() else {
        return Err("a file pass has no exact recipe".into());
    };
    Ok(*key)
}

pub(super) fn group(credits: Vec<Credit>) -> Result<Credit, String> {
    let mut credits = credits.into_iter();
    let mut first = credits
        .next()
        .ok_or("the per-file target has no tracked test cases")?;
    if !first.single_pass() {
        return Err("a file pass has the wrong case count".into());
    }
    let tree = first
        .tree
        .as_mut()
        .ok_or("a file pass has no tree recipe")?;
    tree.strong = None;
    for credit in credits {
        if !credit.single_pass() {
            return Err("a file pass has the wrong case count".into());
        }
        let next: TreeHit = credit.tree.ok_or("a file pass has no tree recipe")?;
        tree.keys.extend(next.keys);
        tree.speculative.extend(next.speculative);
        tree.validate += next.validate;
        first.counts.passed = first.counts.passed.saturating_add(1);
    }
    Ok(first)
}

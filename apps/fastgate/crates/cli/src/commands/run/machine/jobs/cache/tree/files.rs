//! One tracked inventory, with independently validated passes for its command launches.

use super::{Credit, Hit, Pending, Plan, Source, TreeHit, recipe, sample_key, validate_entries};
use crate::commands::run::per_file::{Assignment, inventory};
use crate::commands::worktree_cache::Recipe as Hedge;
use fastgate_config::{Loaded, RunKind};
use fastgate_tree::{Digest, Lane};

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
    let (hit, rerun, why) = assign(source, answers(source, target, &files)?)?;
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

type AssignmentAnswer = (Vec<(usize, Credit)>, Vec<(usize, crate::commands::worktree_cache::Sampled)>, Option<String>);

fn assign(source: &Source<'_, '_>, answers: Vec<Result<Credit, String>>) -> Result<AssignmentAnswer, String> {
    let mut eligible = Vec::new();
    let mut why = None;
    for (index, answer) in answers.into_iter().enumerate() {
        match answer {
            Ok(credit) => eligible.push((index, hedge(&credit)?, credit)),
            Err(reason) => { why.get_or_insert(reason); }
        }
    }
    let draw = landing_sample(source, &eligible)?;
    let mut hit = Vec::new();
    let mut rerun = Vec::new();
    for (index, recipe, credit) in eligible {
        let sampled = if source.work.landing_reuse { draw.contains(&index) } else { sample_key(source, recipe)? };
        if sampled {
            rerun.push((index, recipe.sampled()));
        } else {
            hit.push((index, credit));
        }
    }
    Ok((hit, rerun, why))
}

fn landing_sample(source: &Source<'_, '_>, eligible: &[(usize, Hedge, Credit)]) -> Result<std::collections::BTreeSet<usize>, String> {
    if !source.work.landing_reuse || eligible.is_empty() {
        return Ok(Default::default());
    }
    let ages = eligible.iter().map(|(index, recipe, _)| (*index, recipe.finished_ms)).collect();
    let mut random = super::rust_lookup::entropy().ok_or("file hedge randomness is unavailable")?;
    Ok(fastgate_cut::landing_sample(ages, &mut random).into_iter().collect())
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

pub(super) struct Rechecked {
    pub snapshot: [u8; 32],
    pub origins: Vec<String>,
    pub cross_checkout_credits: usize,
}

pub(super) fn snapshot_for(
    source: &Source<'_, '_>,
    target: &str,
    files: &[String],
) -> Result<Rechecked, String> {
    let answers = answers(source, target, files)?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let origins = answers
        .iter()
        .flat_map(Credit::speculative_origins)
        .map(str::to_owned)
        .collect();
    Ok(Rechecked {
        snapshot: snapshot(answers.iter())?,
        origins,
        cross_checkout_credits: answers.iter().map(Credit::cross_checkout_credits).sum(),
    })
}

fn snapshot<'a>(credits: impl IntoIterator<Item = &'a Credit>) -> Result<[u8; 32], String> {
    let mut bytes = Vec::new();
    for credit in credits {
        let strong = credit
            .tree
            .as_ref()
            .and_then(|hit| hit.strong)
            .ok_or("a file pass has no input key")?;
        let recipe = hedge(credit)?;
        bytes.extend_from_slice(&strong.0);
        bytes.extend_from_slice(&recipe.generation.to_le_bytes());
        bytes.push(u8::from(recipe.elevated));
        bytes.push(u8::from(recipe.cross_key.is_some()));
        bytes.push(u8::from(recipe.producer.is_some()));
        bytes.extend_from_slice(&recipe.producer.unwrap_or_default().0);
    }
    Ok(Digest::of(&bytes).0)
}

fn hedge(credit: &Credit) -> Result<Hedge, String> {
    let tree = credit.tree.as_ref().ok_or("a file pass has no recipe")?;
    let [recipe] = tree.recipes.as_slice() else {
        return Err("a file pass has no exact recipe".into());
    };
    Ok(*recipe)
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
        tree.recipes.extend(next.recipes);
        tree.speculative.extend(next.speculative);
        // Each hit measures elapsed time from the same batch start.
        tree.validate = tree.validate.max(next.validate);
        // The target uses the least strict proof needed by any of its files.
        match (&tree.lane, next.lane) {
            (Lane::Operational(_), _) => {}
            (_, lane @ Lane::Operational(_)) | (Lane::StrictCertified, lane @ Lane::StrictRaw) => {
                tree.lane = lane;
            }
            _ => {}
        }
        first.counts.passed = first.counts.passed.saturating_add(1);
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::{Credit, Digest, Hedge, TreeHit, group, snapshot};
    use fastgate_cache::ordinary::PassCounts;
    use fastgate_tree::Lane;
    use std::{num::NonZeroUsize, time::Duration};

    #[test]
    fn a_file_group_reports_the_batch_elapsed_time_once() {
        let credits = [11_u8, 17, 23].map(|millis| Credit {
            target: "files".to_owned(),
            origin: "0-0-0".to_owned(),
            declared: false,
            counts: PassCounts {
                passed: NonZeroUsize::MIN,
                skipped: 0,
            },
            tree: Some(TreeHit {
                validate: Duration::from_millis(u64::from(millis)),
                lane: if millis == 17 {
                    Lane::operational("no read lease").unwrap()
                } else {
                    Lane::StrictRaw
                },
                recipes: vec![Hedge {
                    weak: Digest::of(&[millis]),
                    cross_key: None,
                    elevated: false,
                    strong: Digest::of(&[millis]),
                    producer: None,
                    counts: (1, 0),
                    generation: 0,
                    finished_ms: 0,
                    duration_ms: 0,
                    landing_calibrated: false,
                }],
                strong: None,
                speculative: Vec::new(),
            }),
        });
        let credit = group(Vec::from(credits)).unwrap();
        assert_eq!(credit.counts.passed.get(), 3);
        let tree = credit.tree.unwrap();
        assert_eq!(tree.validate, Duration::from_millis(23));
        assert_eq!(tree.lane, Lane::operational("no read lease").unwrap());
    }

    #[test]
    fn a_file_snapshot_binds_the_producer_and_hedge_of_the_exact_key() {
        let strong = Digest::of(b"same portable pass");
        let local = Digest::of(b"local checkout");
        let mut credit = Credit {
            target: "suite".into(),
            origin: "run".into(),
            declared: false,
            counts: PassCounts {
                passed: NonZeroUsize::MIN,
                skipped: 0,
            },
            tree: Some(TreeHit {
                recipes: vec![Hedge {
                    weak: Digest::of(b"recipe"),
                    cross_key: None,
                    elevated: false,
                    strong,
                    producer: Some(local),
                    counts: (1, 0),
                    generation: 1,
                    finished_ms: 0,
                    duration_ms: 0,
                    landing_calibrated: false,
                }],
                lane: Lane::StrictCertified,
                strong: Some(strong),
                validate: Duration::ZERO,
                speculative: Vec::new(),
            }),
        };
        let selected = snapshot([&credit]).unwrap();
        let recipe = &mut credit.tree.as_mut().unwrap().recipes[0];
        recipe.producer = Some(Digest::of(b"foreign checkout"));
        recipe.cross_key = Some(strong);
        recipe.elevated = true;
        assert_ne!(snapshot([&credit]).unwrap(), selected);
    }
}

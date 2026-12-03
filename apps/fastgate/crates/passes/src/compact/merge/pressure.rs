//! Under pressure, size several self-contained outputs against the one project budget.

use super::{
    Context, Graph, Input, Maintained, Pass, Plan, Replacement, has_refusals, install, load,
};
use crate::compact::{inventory, millis};
use crate::disk::ids;
use fastgate_segment::SegmentId;
use fastgate_tree::Digest;
use std::io;

type Rank = (Option<u64>, u64, Digest);

struct Group<'a> {
    inputs: &'a [Input],
    graph: Graph,
    id: SegmentId,
}

struct Selection<'a, 'g> {
    group: &'g Group<'g>,
    plan: Plan<'a, 'g>,
    passes: Vec<&'g Pass>,
}

pub(in crate::compact) fn under_pressure(
    context: &Context<'_>,
    inputs: &[Input],
    budget: u64,
    maximum: u64,
    out: &mut Maintained,
) -> io::Result<()> {
    let groups = partitions(inputs, maximum)
        .into_iter()
        .map(|inputs| {
            Ok(Group {
                inputs,
                graph: load(context, inputs)?,
                id: SegmentId(ids::random_id()?),
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let keep_history = has_refusals(context.store, context.mode)?;
    let selection = selections(context, &groups, keep_history)?;
    let outputs = fit(&selection, budget, maximum)?;
    for (selection, replacement) in selection.iter().zip(outputs) {
        context.mode.checkpoint()?;
        if let Some(replacement) = replacement {
            let group = selection.group;
            install(
                context,
                group.id,
                group.inputs,
                &replacement,
                out,
                &mut |_| {},
            )?;
        }
    }
    Ok(())
}

fn partitions(mut inputs: &[Input], maximum: u64) -> Vec<&[Input]> {
    let mut groups = Vec::new();
    while let Some((first, rest)) = inputs.split_first() {
        let mut bytes = first.bytes;
        let len = 1 + rest
            .iter()
            .take_while(|entry| {
                bytes = bytes.saturating_add(entry.bytes);
                bytes <= maximum
            })
            .count();
        let (group, rest) = inputs.split_at(len);
        groups.push(group);
        inputs = rest;
    }
    groups
}

fn selections<'a, 'g>(
    context: &'a Context<'a>,
    groups: &'g [Group<'g>],
    keep_history: bool,
) -> io::Result<Vec<Selection<'a, 'g>>> {
    groups
        .iter()
        .map(|group| {
            Ok(Selection {
                group,
                plan: Plan {
                    context,
                    graph: &group.graph,
                    keep_history,
                    id: group.id,
                },
                passes: group.graph.ranked(
                    context.store,
                    context.seals,
                    context.now_ms,
                    context.mode,
                )?,
            })
        })
        .collect()
}

fn fit<'g>(
    selections: &[Selection<'_, 'g>],
    budget: u64,
    maximum: u64,
) -> io::Result<Vec<Option<Replacement<'g>>>> {
    let (full, size) = measure(selections, None, maximum)?;
    if size <= budget {
        return Ok(full);
    }
    let mut ranked = selections
        .iter()
        .flat_map(|selection| {
            selection
                .passes
                .iter()
                .map(|pass| rank(selection.plan.context, pass))
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable();
    ranked.dedup();
    let Some(worst) = ranked.last() else {
        return Ok(full);
    };
    let (mut best, bytes) = measure(selections, Some(worst), maximum)?;
    if bytes > budget {
        return Ok(best);
    }
    let (mut low, mut high) = (0, ranked.len() - 1);
    while low < high {
        let mid = low + (high - low) / 2;
        let (candidate, bytes) = measure(selections, Some(&ranked[mid]), maximum)?;
        if bytes > budget {
            low = mid + 1;
        } else {
            best = candidate;
            high = mid;
        }
    }
    Ok(best)
}

fn measure<'g>(
    selections: &[Selection<'_, 'g>],
    cutoff: Option<&Rank>,
    maximum: u64,
) -> io::Result<(Vec<Option<Replacement<'g>>>, u64)> {
    let mut size = 0u64;
    let mut results = Vec::with_capacity(selections.len());
    for selection in selections {
        let context = selection.plan.context;
        context.mode.checkpoint()?;
        let dropped = cutoff.map_or(0, |cutoff| {
            selection
                .passes
                .partition_point(|pass| rank(context, pass) <= *cutoff)
        });
        let planned = selection.plan.measure(&selection.passes[dropped..])?;
        let original = inventory::bytes(selection.group.inputs);
        if planned.bytes <= original.min(maximum) {
            size = size.saturating_add(planned.bytes);
            results.push(Some(planned));
        } else {
            size = size.saturating_add(original);
            results.push(None);
        }
    }
    Ok((results, size))
}

fn rank(context: &Context<'_>, pass: &Pass) -> Rank {
    let record = &pass.record;
    (
        context.seals.get(&record.key).copied().map(millis),
        record.finished_ms,
        record.key,
    )
}

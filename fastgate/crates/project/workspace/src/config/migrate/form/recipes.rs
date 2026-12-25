//! `[step.<name>]` becomes a recipe. The old steps of a target ran one after another in the order
//! of their names; blocks run side by side, so each block names the ones whose files it reads. A
//! step that does not say what it reads or writes waits for the one before it, as it always did.

use super::braces;
use super::draft::Draft;
use super::groups::Waits;
use super::note::NoteKind;
use super::plan::cover::Globs;
use crate::config::form::yaml::{Field, Map, Yaml, commands};
use crate::config::keys::target::StepDef;
use crate::config::tree::source::Source;
use std::collections::{BTreeMap, BTreeSet};

const BLOCK: [&str; 7] = [
    "description",
    "depends-on",
    "run",
    "reads",
    "writes",
    "env",
    "limit",
];

pub(super) fn write(draft: &mut Draft<'_>, waits: &mut Waits) {
    let before = before(draft);
    let mut files = BTreeSet::new();
    for steps in joined(&before) {
        if let [step] = steps.as_slice() {
            let page = block(draft, step, &[]);
            waits.steps.insert(step.clone(), step.clone());
            waits.blocks.insert(step.clone(), 1);
            files.insert(step.clone());
            draft.page(path(step), Vec::new(), page);
            continue;
        }
        let file = free("prepare", &files);
        files.insert(file.clone());
        let names = short(&steps);
        let mut blocks = Map::open();
        for (step, name) in steps.iter().zip(&names) {
            let needs = steps
                .iter()
                .zip(&names)
                .filter(|(other, _)| before[step].contains(*other));
            let needs: Vec<String> = needs.map(|(_, name)| name.clone()).collect();
            blocks.put(name, block(draft, step, &needs));
            waits.steps.insert(step.clone(), format!("{file}.{name}"));
        }
        waits.blocks.insert(file.clone(), steps.len());
        let mut page = Map::open();
        shared(draft, &file, &mut page, &mut blocks);
        page.put("blocks", blocks);
        draft.page(path(&file), Vec::new(), page);
    }
}

/// Moves up what more than half of the blocks have: `env` name by name, and `limit` when all have
/// the same.
fn shared(draft: &mut Draft<'_>, file: &str, page: &mut Map, blocks: &mut Map) {
    let wide = common_env(blocks);
    for wanted in &wide.fields {
        let new = lifted(blocks, wanted);
        if !new.is_empty() {
            let new: Vec<_> = new
                .iter()
                .map(|block| format!("`{file}.{block}`"))
                .collect();
            let text = format!(
                "`{}` stands at the top of `{file}` now, because most of its blocks have it. So it \
                 reaches these too: {}",
                wanted.key,
                new.join(", ")
            );
            draft.note(NoteKind::Changed, &Source::Default, text);
        }
    }
    page.put_full("env", wide);
    let limits: Vec<Option<Yaml>> = values(blocks, "limit");
    if let Some(Some(first)) = limits.first()
        && limits
            .iter()
            .all(|limit| limit.as_ref().is_some_and(|limit| limit.same(first)))
    {
        page.put("limit", first.clone());
        for block in maps(blocks) {
            block.1.take("limit");
        }
    }
}

fn maps(blocks: &mut Map) -> impl Iterator<Item = (&String, &mut Map)> {
    blocks
        .fields
        .iter_mut()
        .filter_map(|field| match &mut field.value {
            Yaml::Map(map) => Some((&field.key, map)),
            _ => None,
        })
}

/// What each block says for `key`.
fn values(blocks: &Map, key: &str) -> Vec<Option<Yaml>> {
    let of = |field: &Field| match &field.value {
        Yaml::Map(block) => block.get(key).cloned(),
        _ => None,
    };
    blocks.fields.iter().map(of).collect()
}

/// The variables that more than half of the blocks have with one value.
fn common_env(blocks: &Map) -> Map {
    let envs = values(blocks, "env");
    let mut wide = Map::default();
    for env in envs.iter().flatten() {
        let Yaml::Map(env) = env else { continue };
        for field in &env.fields {
            let has = |other: &&Option<Yaml>| match other {
                Some(Yaml::Map(other)) => {
                    other.get(&field.key).is_some_and(|v| v.same(&field.value))
                }
                _ => false,
            };
            let count = envs.iter().filter(has).count();
            if 2 * count > envs.len() && wide.get(&field.key).is_none() {
                wide.put(&field.key, field.value.clone());
            }
        }
    }
    wide
}

/// Takes the variable out of each block that has it. Gives back the blocks that it now reaches
/// for the first time.
fn lifted(blocks: &mut Map, wanted: &Field) -> Vec<String> {
    let mut new = Vec::new();
    for (name, block) in maps(blocks) {
        let own = block
            .map_mut("env")
            .and_then(|env| env.get(&wanted.key).cloned());
        match own {
            None => new.push(name.clone()),
            Some(own) if own.same(&wanted.value) => {
                if let Some(env) = block.map_mut("env") {
                    env.take(&wanted.key);
                }
            }
            Some(_) => {}
        }
        if block
            .map_mut("env")
            .is_some_and(|env| env.fields.is_empty())
        {
            block.take("env");
        }
    }
    new
}

fn path(name: &str) -> String {
    format!(".fastgate/recipes/{name}.yaml")
}

fn free(name: &str, taken: &BTreeSet<String>) -> String {
    let more = (2..).map(|n| format!("{name}-{n}"));
    let mut names = std::iter::once(name.to_owned()).chain(more);
    names.find(|name| !taken.contains(name)).unwrap_or_default()
}

/// For each step, the ones that must be done before it.
fn before(draft: &Draft<'_>) -> BTreeMap<String, BTreeSet<String>> {
    let steps = &draft.old.project.step;
    let mut before: BTreeMap<String, BTreeSet<String>> = steps
        .keys()
        .map(|name| (name.clone(), BTreeSet::new()))
        .collect();
    for target in draft.old.project.target.values() {
        let wanted: BTreeSet<&String> = target.value.needs.iter().map(|need| &need.value).collect();
        let wanted: Vec<_> = wanted
            .into_iter()
            .filter(|name| steps.contains_key(*name))
            .collect();
        for (at, step) in wanted.iter().enumerate() {
            for (distance, earlier) in wanted[..at].iter().rev().enumerate() {
                if waits(&steps[*earlier].value, &steps[*step].value, distance == 0)
                    && let Some(set) = before.get_mut(*step)
                {
                    set.insert((*earlier).clone());
                }
            }
        }
    }
    before
}

/// Whether a step reads what an earlier one writes. When one of them does not say it, it waits for
/// the one right before it.
fn waits(earlier: &StepDef, step: &StepDef, next: bool) -> bool {
    let globs = |list: &[crate::config::de::Sourced<String>]| {
        Globs::new(
            list.iter()
                .map(|glob| glob.value.as_str())
                .collect::<Vec<_>>(),
        )
    };
    if earlier.outputs.is_empty() || step.inputs.is_empty() {
        return next;
    }
    globs(&earlier.outputs).may_meet(&globs(&step.inputs))
}

/// The steps in sets that hang together, each in the order of the names.
fn joined(before: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    let mut sets: Vec<BTreeSet<String>> = Vec::new();
    for (step, earlier) in before {
        let mut set: BTreeSet<String> = earlier.iter().cloned().collect();
        set.insert(step.clone());
        let (touching, rest): (Vec<_>, Vec<_>) =
            sets.into_iter().partition(|other| !other.is_disjoint(&set));
        set.extend(touching.into_iter().flatten());
        sets = rest;
        sets.push(set);
    }
    let mut sets: Vec<Vec<String>> = sets
        .into_iter()
        .map(|set| set.into_iter().collect())
        .collect();
    sets.sort();
    sets
}

/// The names without the letter or number that only put them in order, such as `a-registry`.
fn short(steps: &[String]) -> Vec<String> {
    let cut = |name: &String| match name.split_once('-') {
        Some((order, rest)) if order.len() == 1 || order.parse::<u32>().is_ok() => rest.to_owned(),
        _ => name.clone(),
    };
    let names: Vec<String> = steps.iter().map(cut).collect();
    let once: BTreeSet<_> = names.iter().collect();
    if once.len() == names.len() {
        names
    } else {
        steps.to_vec()
    }
}

fn block(draft: &mut Draft<'_>, step: &str, needs: &[String]) -> Map {
    let old = &draft.old.project.step[step];
    let def = &old.value;
    let at = |key| ["step", step, key];
    let mut map = Map::open();
    draft.copy(&mut map, "description", &at("description"));
    map.put_full("depends-on", needs.to_vec());
    let wrap = def.wrap.iter().flat_map(|wrap| &wrap.value);
    let words: Vec<String> = wrap.chain(&def.command.value).cloned().collect();
    let run = commands(vec![Yaml::Words(braces::words(&words))]);
    draft.put(&mut map, "run", run, &at("command"));
    for (key, old, list) in [
        ("reads", "inputs", &def.inputs),
        ("writes", "outputs", &def.outputs),
    ] {
        let list = draft.list(list);
        draft.put(&mut map, key, list, &at(old));
    }
    let mut env = Map::default();
    for (name, value) in &def.env {
        env.put(name, braces::word(&value.value));
    }
    draft.put(&mut map, "env", env, &at("env"));
    draft.copy(&mut map, "limit", &at("timeout"));
    if def.outputs.is_empty() {
        let text = format!(
            "the recipe of `{step}` runs every time, as the step did, because it does not say what \
             it makes. Write `reads` and `writes`, and it runs only when something changed"
        );
        draft.note(NoteKind::ByHand, &old.source, text);
    }
    let above = draft.comments.take(&old.source);
    if let (Some(first), false) = (map.fields.first_mut(), above.is_empty()) {
        let own = std::mem::replace(&mut first.comment, above.all_above());
        first.comment.join(own);
    }
    map.sort(&BLOCK);
    map
}

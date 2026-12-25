//! A value that most groups share stands once, at the top of the boundary or under `checks:` of
//! the project. A group writes its own only where it differs, so what holds for each one stays.

use super::Leaf;
use super::common::NORMAL;
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Field, Map, Yaml};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::languages::{Languages, most};
use crate::config::migrate::form::note::NoteKind;
use crate::config::migrate::form::plan::Plan;
use crate::config::tree::source::Source;
use std::collections::BTreeMap;

/// Each value with the old key that it had.
const KEYS: [(&str, &str); 6] = [
    ("when", "selection"),
    ("limit", "timeout"),
    ("case-limit", "budget"),
    ("parallel", "parallel"),
    ("reuse", "cache-inputs"),
    ("wrap", "wrap"),
];

pub(super) fn write(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    leaves: &mut [Leaf],
    pages: &mut [Map],
    languages: &mut Languages,
) -> Map {
    let mut checks = Map::lines();
    for key in KEYS {
        value(draft, plan, leaves, (pages, &mut checks, languages), key);
    }
    let env = env(draft, plan, leaves, pages);
    checks.put_full("env", env);
    checks
}

fn normal(key: &str) -> Yaml {
    let word = NORMAL.iter().find(|(name, _)| *name == key);
    match (word, key) {
        (Some((_, word)), _) => (*word).into(),
        (None, "wrap") => Yaml::Words(Vec::new()),
        (None, _) => true.into(),
    }
}

/// The places in `leaves` of each boundary that has some with this key.
fn by_boundary(leaves: &[Leaf], boundaries: usize, key: &str) -> Vec<Vec<usize>> {
    let of = |at: usize| {
        let mine = leaves.iter().enumerate();
        let mine = mine.filter(|(_, leaf)| leaf.at == at && leaf.values.contains_key(key));
        mine.map(|(place, _)| place).collect::<Vec<_>>()
    };
    (0..boundaries).map(of).collect()
}

fn value(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    leaves: &mut [Leaf],
    (pages, checks, languages): (&mut [Map], &mut Map, &mut Languages),
    (key, old): (&'static str, &str),
) {
    let mine = by_boundary(leaves, pages.len(), key);
    let values = |places: &[usize]| -> Vec<Yaml> {
        places
            .iter()
            .map(|place| leaves[*place].values[key].clone())
            .collect()
    };
    let common = |values: &[Yaml]| match values {
        [one] => Some(one.clone()),
        values => most(values),
    };
    let tops: Vec<Option<Yaml>> = mine.iter().map(|places| common(&values(places))).collect();
    let known: Vec<Yaml> = tops.iter().flatten().cloned().collect();
    if known.is_empty() && key == "case-limit" {
        // No group takes it yet, but the next one that somebody writes does.
        if let Some(entry) = draft.entry(&["test", old]) {
            let value = draft.value(&entry.node);
            checks.put(key, value);
        }
        return;
    }
    let mut project = most(&known)
        .filter(|_| key != "when")
        .unwrap_or_else(|| normal(key));
    let mut of_language = BTreeMap::new();
    if key == "case-limit" {
        of_language = case_limits(plan, &tops);
        project = match of_language.values().next().cloned() {
            Some(first) if of_language.values().all(|other| other.same(&first)) => first,
            _ => normal(key),
        };
        of_language.retain(|_, limit| !limit.same(&project));
        for (language, limit) in &of_language {
            languages.named(language).put(key, limit.clone());
        }
    }
    if !project.same(&normal(key)) {
        checks.put(key, project.clone());
    }
    for (at, places) in mine.iter().enumerate() {
        let language = plan.boundaries[at].language.map(Language::word);
        let of_language = language.and_then(|language| of_language.get(language));
        let project = of_language.unwrap_or(&project);
        let mut holds = project.clone();
        // One group alone keeps its value, unless it has nothing else to say.
        let bare = |place: &usize| leaves[*place].map.is_empty() && !leaves[*place].custom;
        // At the top it would also hold for a command that says nothing about its threads.
        let silent = |leaf: &Leaf| leaf.at == at && leaf.custom && leaf.map.get(key).is_none();
        let wide = places.len() > 1 || places.iter().all(bare);
        let wide = wide && !(key == "parallel" && leaves.iter().any(silent));
        if let Some(top) = tops[at].clone().filter(|top| wide && !top.same(project)) {
            pages[at].put(key, top.clone());
            holds = top;
        }
        for place in places {
            let leaf = &mut leaves[*place];
            let own = leaf.values[key].clone();
            if !own.same(&holds) {
                draft.put_any(&mut leaf.map, key, own, &["target", &leaf.old, old]);
            }
        }
    }
}

/// How long one test of each language may take: what most of its boundaries say, or the one there is.
fn case_limits(plan: &Plan<'_>, tops: &[Option<Yaml>]) -> BTreeMap<&'static str, Yaml> {
    let mut all: BTreeMap<&'static str, Vec<Yaml>> = BTreeMap::new();
    for (boundary, top) in plan.boundaries.iter().zip(tops) {
        if let (Some(language), Some(top)) = (boundary.language, top) {
            all.entry(language.word()).or_default().push(top.clone());
        }
    }
    let common = |values: &[Yaml]| match values {
        [one] => one.clone(),
        values => most(values).unwrap_or_else(|| normal("case-limit")),
    };
    all.into_iter()
        .map(|(language, values)| (language, common(&values)))
        .collect()
}

/// `env` of the project, of each boundary and of each leaf. Gives back the project's.
fn env(draft: &mut Draft<'_>, plan: &Plan<'_>, leaves: &mut [Leaf], pages: &mut [Map]) -> Map {
    let mut project = Map::default();
    let boundaries = pages.len();
    let tops: Vec<Vec<Field>> = (0..boundaries).map(|at| shared(leaves, at)).collect();
    let busy = (0..boundaries)
        .filter(|at| leaves.iter().any(|leaf| leaf.at == *at))
        .count();
    for field in tops.iter().flatten() {
        let holds = |top: &&Vec<Field>| top.iter().any(|other| same(other, field));
        let count = tops.iter().filter(holds).count();
        if count >= 2 && 2 * count > busy && own_words(field) && project.get(&field.key).is_none() {
            project.put_with(&field.key, field.value.clone(), field.comment.clone());
        }
    }
    for field in &project.fields {
        also_reaches(draft, plan, leaves, field);
    }
    for (at, page) in pages.iter_mut().enumerate() {
        let mine = leaves.iter().filter(|leaf| leaf.at == at).count();
        let mut top = Map::default();
        for field in tops[at]
            .iter()
            .filter(|field| !project.fields.iter().any(|p| same(p, field)))
        {
            if mine > 1 {
                top.put_with(&field.key, field.value.clone(), field.comment.clone());
            }
        }
        for leaf in leaves.iter_mut().filter(|leaf| leaf.at == at) {
            let mut own = Map::default();
            let wide = |field: &Field| {
                project
                    .fields
                    .iter()
                    .chain(&top.fields)
                    .any(|w| same(w, field))
            };
            for field in leaf.env.iter().filter(|field| !wide(field)) {
                own.put_with(&field.key, field.value.clone(), field.comment.clone());
            }
            leaf.map.put_full("env", own);
        }
        page.put_full("env", top);
    }
    project
}

/// The variables that every leaf of a boundary has with one value.
fn shared(leaves: &[Leaf], at: usize) -> Vec<Field> {
    let mut mine = leaves.iter().filter(|leaf| leaf.at == at);
    let Some(first) = mine.next() else {
        return Vec::new();
    };
    let rest: Vec<_> = mine.collect();
    let all = |field: &&Field| {
        let has = |leaf: &&Leaf| leaf.env.iter().any(|other| same(other, field));
        rest.iter().all(has)
    };
    first.env.iter().filter(all).cloned().collect()
}

fn same(one: &Field, other: &Field) -> bool {
    one.key == other.key && one.value.same(&other.value)
}

/// Whether the value names nothing that only a group with a service has.
fn own_words(field: &Field) -> bool {
    let text = field.value.plain().to_string();
    let text = text
        .replace("{project}", "")
        .replace("{{", "")
        .replace("}}", "");
    !text.contains('{')
}

/// Says where a variable of the whole project was not set before.
fn also_reaches(draft: &mut Draft<'_>, plan: &Plan<'_>, leaves: &[Leaf], field: &Field) {
    let without = leaves
        .iter()
        .filter(|leaf| leaf.env.iter().all(|own| own.key != field.key));
    let without: Vec<_> = without
        .map(|leaf| format!("`{}.{}`", plan.boundaries[leaf.at].name, leaf.name))
        .collect();
    if !without.is_empty() {
        let text = format!(
            "`{}` stands under `checks.env` now, because most boundaries have it. So it reaches \
             these too: {}",
            field.key,
            without.join(", ")
        );
        draft.note(NoteKind::Changed, &Source::Default, text);
    }
}

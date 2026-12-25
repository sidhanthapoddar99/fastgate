//! `lint`, `format` and `typecheck`: they come with the language, so a boundary says only what
//! differs. An old unit gives its flags to every boundary that it read, and a check that the old
//! config did not have is switched off, so nothing new runs.

mod except;
mod present;
mod tools;

use super::draft::Draft;
use super::groups::Waits;
use super::languages::{Languages, most};
use super::note::NoteKind;
use super::plan::cover::Globs;
use super::plan::role::CheckKind;
use super::plan::units::{self, Unit};
use super::plan::{Plan, Planned, names};
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Map, Yaml};
use crate::config::keys::target::Selection;

/// The languages that bring checks, with the kinds they bring.
fn kinds(language: Language) -> &'static [CheckKind] {
    match language {
        Language::Rust | Language::Python | Language::TypeScript => &CheckKind::ALL,
        Language::JavaScript => &[CheckKind::Lint, CheckKind::Format],
        Language::Go | Language::C | Language::CSharp => &[],
    }
}

/// Writes the checks of every boundary into `pages`, which stand in the order of the plan.
pub(super) fn write(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    waits: &Waits,
    (pages, languages): (&mut [Map], &mut Languages),
) {
    for language in Language::ALL {
        for kind in kinds(language) {
            one_kind(draft, (plan, waits), (pages, languages), (language, *kind));
        }
    }
    tools::write(draft, plan, languages);
    named(draft, plan);
}

fn one_kind(
    draft: &mut Draft<'_>,
    (plan, waits): (&Plan<'_>, &Waits),
    (pages, languages): (&mut [Map], &mut Languages),
    (language, kind): (Language, CheckKind),
) {
    let mine = |boundary: &Planned<'_>| boundary.language == Some(language);
    let at: Vec<usize> = (0..plan.boundaries.len())
        .filter(|at| mine(&plan.boundaries[*at]))
        .collect();
    let states: Vec<Yaml> = at
        .iter()
        .map(|at| {
            state(
                draft,
                (plan, waits),
                &plan.boundaries[*at],
                (language, kind),
            )
        })
        .collect();
    let normal = most(&states).filter(|normal| can_stand_wide(normal, &states));
    if let Some(normal) = normal.as_ref().filter(|normal| !on(normal)) {
        languages.of(language).put(kind.key(), normal.clone());
    }
    for (at, state) in at.into_iter().zip(states) {
        let boundary = &plan.boundaries[at];
        let own = own(state, normal.as_ref());
        let own = except::add(draft, plan, boundary, kind, own);
        if let Some(own) = own {
            pages[at].put(kind.key(), own);
        }
    }
}

/// The check is on, with nothing to say.
fn on(state: &Yaml) -> bool {
    matches!(state, Yaml::Map(map) if map.is_empty())
}

/// What the boundary writes itself, below `normal` of its language.
fn own(state: Yaml, normal: Option<&Yaml>) -> Option<Yaml> {
    match normal {
        Some(normal) if normal.same(&state) => None,
        Some(normal) if on(&state) && !on(normal) => Some(true.into()),
        _ if on(&state) => None,
        _ => Some(state),
    }
}

/// Whether every boundary can still say its own beside `normal`: a setting that it does not name
/// itself would come from the language's file.
fn can_stand_wide(normal: &Yaml, states: &[Yaml]) -> bool {
    let Yaml::Map(normal) = normal else {
        return true;
    };
    let whole = |state: &Yaml| match state {
        Yaml::Map(own) => {
            let named = |key: &String| own.get(key).is_some();
            normal.fields.iter().all(|field| named(&field.key))
        }
        _ => true,
    };
    states.iter().all(whole)
}

/// `false`, or the settings of the check in one boundary, empty when it is as every other.
fn state(
    draft: &mut Draft<'_>,
    (plan, waits): (&Plan<'_>, &Waits),
    boundary: &Planned<'_>,
    (language, kind): (Language, CheckKind),
) -> Yaml {
    let units = units_of(draft, plan, boundary, (language, kind));
    let Some((first, rest)) = first(&units) else {
        let comes = present::comes(draft.old, plan, language, kind);
        return if comes {
            false.into()
        } else {
            Map::lines().into()
        };
    };
    let mut map = units::settings(first);
    let mut also = Map::lines();
    for unit in rest {
        let more = units::plain(&units::settings(unit));
        if !more.same(&units::plain(&map)) {
            also.put(&names::also(first.name, unit.name), more);
        }
    }
    if kind == CheckKind::Typecheck {
        let needs = units.iter().flat_map(|unit| &unit.target.value.needs);
        map.put_full("recipes", waits.recipes(draft, needs));
    }
    map.put_full("also", also);
    map.into()
}

/// The call that names no other system comes first, and of several the one with the shortest name.
fn first<'a, 'b>(units: &[&'b Unit<'a>]) -> Option<(&'b Unit<'a>, Vec<&'b Unit<'a>>)> {
    let mut units = units.to_vec();
    units.sort_by_key(|unit| {
        let elsewhere = units::settings(unit).get("platform").is_some();
        (elsewhere, unit.name.len(), unit.name)
    });
    let first = *units.first()?;
    Some((first, units.split_off(1)))
}

/// The old units that checked code of the boundary.
fn units_of<'a, 'b>(
    draft: &Draft<'_>,
    plan: &'b Plan<'a>,
    boundary: &Planned<'_>,
    (language, kind): (Language, CheckKind),
) -> Vec<&'b Unit<'a>> {
    let wanted = plan
        .units
        .iter()
        .filter(|unit| unit.kind == kind && present::speaks(language, unit.language));
    let there = |files: &Globs| draft.old.paths.iter().any(|path| files.holds(path));
    if there(&boundary.files) {
        let reads = |unit: &&Unit<'_>| {
            let both = |path: &String| boundary.files.holds(path) && unit.files.holds(path);
            draft.old.paths.iter().any(both)
        };
        return wanted.filter(reads).collect();
    }
    let wanted: Vec<_> = wanted.collect();
    let own = |unit: &&&Unit<'_>| unit.boundary == boundary.old;
    let mine: Vec<_> = wanted.iter().filter(own).copied().collect();
    if !mine.is_empty() {
        return mine;
    }
    let meets = |unit: &&Unit<'_>| unit.files.may_meet(&boundary.files);
    wanted.into_iter().filter(meets).collect()
}

/// Says under which names each old unit runs now, and what of it has no place.
fn named(draft: &mut Draft<'_>, plan: &Plan<'_>) {
    for unit in &plan.units {
        let mut names = Vec::new();
        for boundary in &plan.boundaries {
            let Some(language) = boundary.language else {
                continue;
            };
            if units_of(draft, plan, boundary, (language, unit.kind))
                .iter()
                .any(|other| other.name == unit.name)
            {
                names.push(format!("{}.{}", boundary.name, unit.kind.key()));
            }
        }
        if names.is_empty() {
            draft.note(
                NoteKind::ByHand,
                &unit.target.source,
                format!(
                    "no boundary with `language: {}` owns the files that `{}` checked; give the \
                     files to one, or write the call under `custom`",
                    unit.language.word(),
                    unit.name
                ),
            );
        }
        draft.names.insert(unit.name.to_owned(), names);
        lost(draft, unit);
    }
}

/// The settings of a unit that `lint`, `format` and `typecheck` have no word for.
fn lost(draft: &mut Draft<'_>, unit: &Unit<'_>) {
    let gone = [
        (
            "env",
            "a check of a tool takes no variables of its own; put them in `checks.env`",
        ),
        (
            "needs",
            "`recipes` stands under `typecheck` only; lint and format wait for nothing",
        ),
        (
            "selection",
            "lint, format and type check run whenever one of their files changed; write \
          the call under `custom` with `when: asked` to keep it apart",
        ),
        ("tier", "goes, because `limit` is enough"),
    ];
    let affected = unit.target.value.selection != Selection::OptIn;
    for (key, text) in gone {
        if (key == "needs" && unit.kind == CheckKind::Typecheck) || (key == "selection" && affected)
        {
            continue;
        }
        let kind = if key == "tier" {
            NoteKind::Dropped
        } else {
            NoteKind::ByHand
        };
        draft.note_at(kind, &["target", unit.name, key], text);
    }
    let dropped = [
        (
            "follows",
            "goes: a check always follows the files of its boundary",
        ),
        ("covered-by", "goes, because nothing used it"),
        ("reaches", "goes, because nothing used it"),
        (
            "timeout",
            "goes: `checks.limit` holds for lint, format and type check",
        ),
    ];
    for (key, text) in dropped {
        draft.note_at(NoteKind::Dropped, &["target", unit.name, key], text);
    }
}

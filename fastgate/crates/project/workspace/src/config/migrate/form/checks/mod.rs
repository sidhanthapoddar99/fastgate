//! `lint`, `format` and `typecheck`: they come with the language, so a boundary says only what
//! differs. An old unit gives its flags to every boundary that it read, and a check that the old
//! config did not have is switched off, so nothing new runs.

mod except;
mod present;
mod projects;
mod tools;

use super::draft::Draft;
use super::languages::{Languages, most};
use super::note::NoteKind;
use super::plan::role::CheckKind;
use super::plan::units::{self, Unit};
use super::plan::{Plan, Planned, names};
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Map, Yaml};
use crate::config::keys::target::Selection;

/// The languages that bring checks, with the kinds they bring.
fn kinds(language: Language) -> &'static [CheckKind] {
    match language {
        Language::Rust | Language::TypeScript => &CheckKind::ALL,
        Language::Python => &[CheckKind::Lint, CheckKind::Typecheck],
        Language::JavaScript => &[CheckKind::Lint, CheckKind::Format],
        Language::Go | Language::C | Language::CSharp => &[],
    }
}

/// Writes the checks of every boundary into `pages`, which stand in the order of the plan.
pub(super) fn write(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    (pages, languages): (&mut [Map], &mut Languages),
) {
    for language in Language::ALL {
        for kind in kinds(language) {
            one_kind(draft, plan, (pages, languages), (language, *kind));
        }
    }
    except::unused(draft, plan);
    tools::write(draft, plan, languages);
    named(draft, plan);
}

fn one_kind(
    draft: &mut Draft<'_>,
    plan: &Plan<'_>,
    (pages, languages): (&mut [Map], &mut Languages),
    (language, kind): (Language, CheckKind),
) {
    let mine = |boundary: &Planned<'_>| boundary.language == Some(language);
    let at: Vec<usize> = (0..plan.boundaries.len())
        .filter(|at| mine(&plan.boundaries[*at]))
        .collect();
    let states: Vec<Yaml> = at
        .iter()
        .map(|at| state(draft, plan, &plan.boundaries[*at], (language, kind)))
        .collect();
    let normal = most(&states).filter(|normal| can_stand_wide(normal, &states));
    if let Some(normal) = normal.as_ref().filter(|normal| !on(normal)) {
        languages.of(language).put(kind.key(), normal.clone());
    }
    for (at, state) in at.into_iter().zip(states) {
        let boundary = &plan.boundaries[at];
        let own = own(state, normal.as_ref());
        // Files to leave out would switch it on where nobody asked for it.
        let asked = !units_of(draft, plan, boundary, (language, kind)).is_empty();
        let own = match own {
            None if !asked => None,
            own => except::add(draft, plan, boundary, kind, own),
        };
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
    plan: &Plan<'_>,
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
    projects::put(&mut map, draft, plan, (boundary, &units));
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
    let paths = &draft.old.paths;
    if !boundary.files.among(paths).is_empty() {
        let reads = |unit: &&Unit<'_>| boundary.files.meets(&unit.files, paths);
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
    if unit.target.value.selection == Selection::OptIn {
        let text = "lint, format and type check run whenever one of their files changed; write the \
                    call under `custom` with `when: asked` to keep it apart";
        draft.note_at(NoteKind::ByHand, &["target", unit.name, "selection"], text);
    }
    let dropped = [
        ("tier", "goes, because `limit` is enough"),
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

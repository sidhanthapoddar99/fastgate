//! Lint, format and type check of the boundaries. Boundaries of one project that ask for the same
//! run of a tool share it, so a tool never reads the same code twice.

mod absent;
mod paths;
mod projects;
mod run;
mod settings;
mod tools;
mod wish;

use super::Model;
use super::custom::rung;
use super::lane::Lane;
use super::out::placed;
use crate::config::form::keys::words::{Language, Text};
pub use absent::{Absent, Lack};
use run::Run;
pub(crate) use tools::named as known_tool;
pub(crate) use wish::Kind;

pub(crate) fn lower(model: &mut Model<'_>, lanes: &[Lane<'_>]) {
    let mut runs = once(asked(model, lanes));
    let lints: Vec<Option<usize>> = runs.iter().map(|run| lint_of(run, &runs)).collect();
    for (at, lint) in lints.iter().enumerate() {
        if let Some(lint) = *lint {
            let (first, rest) = if lint < at {
                let (left, right) = runs.split_at_mut(at);
                (&mut left[lint], &right[0])
            } else {
                let (left, right) = runs.split_at_mut(lint);
                (&mut right[0], &left[at])
            };
            first.cover(rest);
        }
    }
    let mut names = Vec::<String>::new();
    for (run, lint) in runs.iter().zip(&lints) {
        names.push(match lint {
            Some(_) => String::new(),
            None => run.name(&names),
        });
    }
    let mut kinds = Vec::new();
    for (at, run) in runs.into_iter().enumerate() {
        run.known_as(model, &names[lints[at].unwrap_or(at)]);
        run.leaves_out(model);
        if lints[at].is_none() {
            kinds.extend(run.answers());
            run.put(model, &names[at]);
        }
    }
    gate(model, &kinds);
}

/// Every run that some boundary asks for. Boundaries that ask for the same share it.
fn asked<'a>(model: &mut Model<'_>, lanes: &'a [Lane<'a>]) -> Vec<Run<'a>> {
    let mut runs: Vec<Run<'_>> = Vec::new();
    for lane in lanes {
        let Some(language) = lane.language else {
            wish::without_language(model, lane);
            continue;
        };
        for kind in Kind::ALL {
            let wishes = wish::of(model, lane, language.value, kind).unwrap_or_else(|why| {
                unchecked(model, kind, &lane.boundary().paths);
                if kind == Kind::Typecheck
                    && matches!(why, None | Some(Lack::Project(_)))
                    && let Some(runner) = tools::project_checker(language.value)
                {
                    let roots = lane.roots.iter().map(|root| root.value.clone()).collect();
                    model.type_roots.push((lane.name.to_owned(), runner, roots));
                }
                if let Some(why) = why {
                    absent::keep(model, lane, kind, why);
                }
                Vec::new()
            });
            for wish in wishes {
                match runs.iter_mut().find(|run| run.wish.same_run(&wish)) {
                    Some(run) => run.join(lane, wish),
                    None => runs.push(Run::new(lane, wish)),
                }
            }
        }
    }
    runs
}

/// `runs` without each one that makes the same call as an earlier one, which then answers for both.
fn once<'a>(runs: Vec<Run<'a>>) -> Vec<Run<'a>> {
    let mut kept: Vec<Run<'a>> = Vec::new();
    for run in runs {
        match kept.iter_mut().find(|held| held.wish.same_call(&run.wish)) {
            Some(held) => held.answer_for(run),
            None => kept.push(run),
        }
    }
    kept
}

/// The lint among `runs` that does the work of this type check. Clippy checks the types on its way,
/// so a type check of its own would do that twice.
fn lint_of(run: &Run<'_>, runs: &[Run<'_>]) -> Option<usize> {
    let holds = |other: &Run<'_>| {
        other.wish.kind == Kind::Lint
            && run.wish.is_in_lint(&other.wish)
            && run.is_part_of(other)
            && (!run.wish.alone || other.is_part_of(run))
    };
    let types = run.wish.kind == Kind::Typecheck;
    types.then(|| runs.iter().position(holds)).flatten()
}

/// The gate asks for a check of each changed file. It asks for none where the config says that
/// there is none, or where the project has no such tool.
fn unchecked(model: &mut Model<'_>, kind: Kind, paths: &[Text]) {
    if kind == Kind::Format {
        return;
    }
    let held = model.waived.entry(kind.word()).or_default();
    let new = paths.iter().filter(|at| !at.value.starts_with('!'));
    for at in new {
        if held.iter().all(|known| known.value != at.value) {
            held.push(at.clone());
        }
    }
}

/// What the gate does without: the files that no check looks at, and each kind of check that no
/// boundary has although `gate.without` doesn't say so.
fn gate(model: &mut Model<'_>, checked: &[Kind]) {
    let project = &model.form.project;
    let without = &project.value.gate.without;
    let mut empty = Vec::<Text>::new();
    let customs = model.form.boundaries.values();
    let customs = customs.flat_map(|at| at.value.custom.values());
    let customs: Vec<&str> = customs.map(|at| rung(at.value.kind.value)).collect();
    for kind in [Kind::Lint, Kind::Typecheck] {
        let word = kind.word();
        if !checked.contains(&kind)
            && !customs.contains(&word)
            && without.iter().all(|at| at.value.name() != word)
        {
            empty.push(placed(project, word.to_owned()));
        }
        if let Some(paths) = model.waived.get(word) {
            model.out.list(&["gate", "unchecked", word], paths);
        }
    }
    model.out.list(&["gate", "empty"], &empty);
}

/// A folder as a part of a name, or `main` for the main folder.
pub(super) fn word_of(folder: &str, main: &str) -> String {
    if folder.is_empty() {
        return main.to_owned();
    }
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || c == '_' {
            c
        } else {
            '-'
        }
    };
    let word: String = folder.chars().map(plain).collect();
    word.trim_matches('-').to_owned()
}

/// Whether the language has a check of this kind at all.
fn built(language: Language, kind: Kind) -> bool {
    match language {
        Language::Rust | Language::TypeScript => true,
        Language::Python => kind != Kind::Format,
        Language::JavaScript => kind != Kind::Typecheck,
        Language::Go | Language::C | Language::CSharp => false,
    }
}

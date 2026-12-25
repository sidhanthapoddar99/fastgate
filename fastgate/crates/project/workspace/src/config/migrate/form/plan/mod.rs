//! Which new boundary each old target goes to. An old boundary may hold two languages or only
//! checks over the files of others; a new one has one language, and its checks come with it.

pub(super) mod cover;
pub(super) mod names;
pub(super) mod role;
pub(super) mod units;

use crate::config::de::Sourced;
use crate::config::form::keys::words::Language;
use crate::config::keys::target::{BoundaryDef, TargetDef};
use crate::config::migrate::form::old::Old;
use cover::Globs;
use role::{Role, endings, language, role};
use units::{Unit, units};

/// One group of tests or command of a new boundary, by its old target.
pub(super) struct Member<'a> {
    pub name: String,
    pub old: &'a str,
    pub target: &'a Sourced<TargetDef>,
    /// A command of the project's own, not tests of the language.
    pub custom: bool,
}

pub(super) struct Planned<'a> {
    pub name: String,
    /// The old boundary.
    pub old: &'a str,
    pub def: &'a Sourced<BoundaryDef>,
    pub language: Option<Language>,
    pub files: Globs,
    pub members: Vec<Member<'a>>,
    /// Made for a further language of its old boundary.
    pub split: bool,
}

impl Planned<'_> {
    pub(crate) fn path(&self) -> String {
        format!(".fastgate/boundaries/{}.yaml", self.name)
    }

    pub(crate) fn has_tests(&self) -> bool {
        self.members.iter().any(|member| !member.custom)
    }
}

pub(super) struct Plan<'a> {
    pub boundaries: Vec<Planned<'a>>,
    pub units: Vec<Unit<'a>>,
    /// Old boundaries of which nothing is left, because they held only checks.
    pub gone: Vec<&'a str>,
}

pub(super) fn plan(old: &Old) -> Plan<'_> {
    let units = units(&old.project);
    let mut boundaries = Vec::new();
    let mut gone = Vec::new();
    for (name, def) in &old.project.boundary {
        let files = files_of(&def.value);
        let members = members(old, name);
        let languages = languages(old, &units, name, &files, &members);
        let checks = units.iter().any(|unit| unit.boundary == name);
        if languages.is_empty() && members.is_empty() && checks && covered(old, name, &files) {
            gone.push(name.as_str());
            continue;
        }
        boundaries.extend(split(name, def, languages, members));
    }
    Plan {
        boundaries,
        units,
        gone,
    }
}

pub(super) fn files_of(def: &BoundaryDef) -> Globs {
    let ignored: Vec<_> = def
        .ignore
        .iter()
        .map(|glob| format!("!{}", glob.value))
        .collect();
    let paths = def.paths.iter().map(|glob| glob.value.as_str());
    let back = def.include.iter().map(|glob| glob.value.as_str());
    Globs::new(paths.chain(ignored.iter().map(String::as_str)).chain(back))
}

/// The suites and commands of an old boundary. A `parts` target is only an order, so it is none.
fn members<'a>(old: &'a Old, boundary: &str) -> Vec<Member<'a>> {
    let mine = old.project.target.iter().filter(|(_, target)| {
        let own = target.value.boundary.as_ref();
        own.is_some_and(|own| own.value == boundary)
            && matches!(role(&target.value), Role::Suite | Role::Command)
    });
    let mine: Vec<_> = mine.collect();
    let targets: Vec<_> = mine.iter().map(|(name, _)| name.as_str()).collect();
    let names = names::groups(boundary, &targets);
    let member = |((old, target), name): ((&'a String, &'a Sourced<TargetDef>), String)| Member {
        custom: role(&target.value) == Role::Command,
        name,
        old,
        target,
    };
    mine.into_iter().zip(names).map(member).collect()
}

/// The languages of an old boundary, the one with the most tests first.
fn languages(
    old: &Old,
    units: &[Unit<'_>],
    boundary: &str,
    files: &Globs,
    members: &[Member<'_>],
) -> Vec<Language> {
    let suites = members.iter().filter(|member| !member.custom);
    let tested: Vec<_> = suites
        .filter_map(|m| language(m.target.value.runner))
        .collect();
    let mut found: Vec<(usize, Language)> = Vec::new();
    for language in Language::ALL {
        let tests = tested.iter().filter(|other| **other == language).count();
        let of_language = |unit: &&Unit<'_>| unit.language == language;
        let checked = units
            .iter()
            .filter(of_language)
            .any(|unit| reads(old, unit, boundary, files, members.is_empty()));
        if tests > 0 || checked {
            found.push((tests, language));
        }
    }
    found.sort_by_key(|(tests, _)| std::cmp::Reverse(*tests));
    found.into_iter().map(|(_, language)| language).collect()
}

/// Whether a tool checks code of this boundary. With the project's files at hand they tell; a
/// config on its own can only say so for the boundary's own tools.
fn reads(old: &Old, unit: &Unit<'_>, boundary: &str, files: &Globs, empty: bool) -> bool {
    let endings = endings(unit.language);
    let code = |path: &String| {
        let ending = path.rsplit_once('.').map_or("", |(_, ending)| ending);
        endings.contains(&ending)
    };
    if old.paths.iter().any(code) {
        let theirs = unit.files.among(&old.paths);
        let mut mine = files.among(&old.paths).iter();
        return mine.any(|at| theirs.binary_search(at).is_ok() && code(&old.paths[*at]));
    }
    let elsewhere = || {
        let others = old
            .project
            .boundary
            .iter()
            .filter(|(name, _)| *name != boundary);
        let mut others = others.map(|(_, def)| files_of(&def.value));
        others.any(|other| other.may_meet(&unit.files))
    };
    unit.boundary == boundary && unit.files.may_meet(files) && !(empty && elsewhere())
}

/// Whether other boundaries own every file of this one, or it owns none.
fn covered(old: &Old, boundary: &str, files: &Globs) -> bool {
    let others: Vec<_> = old
        .project
        .boundary
        .iter()
        .filter(|(name, _)| *name != boundary)
        .map(|(_, def)| files_of(&def.value))
        .collect();
    let mut mine = files.among(&old.paths).iter();
    mine.all(|at| others.iter().any(|other| other.holds(&old.paths[*at])))
        && (!old.paths.is_empty() && others.iter().any(|other| other.may_meet(files)))
}

fn split<'a>(
    name: &'a str,
    def: &'a Sourced<BoundaryDef>,
    languages: Vec<Language>,
    members: Vec<Member<'a>>,
) -> Vec<Planned<'a>> {
    let first = languages.first().copied();
    let mut all = vec![Planned {
        name: name.to_owned(),
        old: name,
        def,
        language: first,
        files: files_of(&def.value),
        members: Vec::new(),
        split: false,
    }];
    for language in languages.into_iter().skip(1) {
        all.push(Planned {
            name: format!("{name}-{}", language.word()),
            old: name,
            def,
            language: Some(language),
            files: files_of(&def.value),
            members: Vec::new(),
            split: true,
        });
    }
    for member in members {
        let own = language(member.target.value.runner);
        let at = all.iter().position(|b| own.is_some() && b.language == own);
        all[at.unwrap_or(0)].members.push(member);
    }
    all
}

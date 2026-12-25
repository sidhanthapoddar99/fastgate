//! `fastgate plan`: what a run would do and why. Each check with its reasons and its last time;
//! `--explain <path>` shows what one path selects.

use super::load_args::{CONFIG_VARS, load_args, set_arg};
use super::native_check::pick::{ChangedConfigs, changed_configs_of};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::usage_error::quote;
use crate::runview;
use crate::selection::unseen::{Seen, Sight};
use crate::selection::{self, Times, json, opt_in, text};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Hidden;
use fastgate_workspace::select::{
    Changes, Compiled, Fate, PathTrace, Place, Plan, Rung, SelectionKind, Target, explain,
    for_rung, full, select,
};
use std::path::Path;

pub(crate) const SPEC: Spec = Spec {
    name: "plan",
    group: Group::Start,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "plan",
        examples: &[
            Example {
                run: "fastgate plan",
                does: "The full run: each check that it takes, with its last time",
            },
            Example {
                run: "fastgate plan --changed main",
                does: "The tests that the changes since the merge base with main reach, and why",
            },
            Example {
                run: "fastgate plan --explain src/lib.rs --rung test --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false",
                does: "The tests that one path selects and why, from a named project file with options set over it",
            },
        ],
        failing: &[
            Example {
                run: "fastgate plan --changed no-such-ref",
                does: "Exit 2: the ref names no commit",
            },
            Example {
                run: "fastgate plan --config missing.yaml",
                does: "Exit 2: the project file does not exist",
            },
        ],
        related: &["check", "help selection"],
        exit_codes: &[
            (
                0,
                "the plan was made; the text and `run_exit` say what a run would exit",
            ),
            (2, "a config error, an unknown ref, or no merge base"),
            (
                3,
                "git failed, so the changes are unknown, or the full run has no test to take (FG4020)",
            ),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/plan.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

/// The command's long help.
const ABOUT: &str = "Show the checks that a run would take, each with the reasons that chose it (the \
    changed path, its boundary, and each boundary that `uses` it) and its last time. Cargo can \
    narrow a selected Rust check. Without --changed, the full run: every check but those with \
    `when: change` or `when: asked`. Nothing runs.";

fn command() -> Command {
    Command::new("plan")
        .about("Show what a run would check and why, without running anything")
        .long_about(ABOUT)
        .arg(
            Arg::new("changed")
                .long("changed")
                .value_name("REF")
                .conflicts_with("explain")
                .help("Select from the changes since the merge base of REF and HEAD, committed or not [default: none, the full run]"),
        )
        .arg(
            Arg::new("explain")
                .long("explain")
                .value_name("PATH")
                .help("Show what one path selects and why; a relative PATH is taken from the project root, and a path above it is outside the project"),
        )
        .arg(
            Arg::new("rung")
                .long("rung")
                .value_name("KIND")
                .value_parser(["test", "lint", "format", "typecheck", "check"])
                .default_value("test")
                .help("The kind of check to plan: the tests, or the lint, format, type check or own commands of the type `check` that the changes select"),
        )
        .args(load_args())
        .arg(set_arg())
}

/// The rung `--rung` names.
fn rung(m: &ArgMatches) -> Rung {
    match m.get_one::<String>("rung").map(String::as_str) {
        Some("lint") => Rung::Lint,
        Some("format") => Rung::Format,
        Some("typecheck") => Rung::Typecheck,
        Some("check") => Rung::Check,
        _ => Rung::Test,
    }
}

/// Whether `rung` has a check that a change can select, one that follows or reads something. The
/// test rung answers for itself.
fn plannable(compiled: &Compiled, rung: Rung) -> bool {
    let mut targets = compiled.model().targets.values();
    rung == Rung::Test
        || targets.any(|t| by_itself(t, rung) && (!t.follows.is_empty() || !t.reads.is_empty()))
}

fn by_itself(target: &Target, rung: Rung) -> bool {
    target.rung == rung && target.selection != SelectionKind::OptIn
}

/// Says that `rung` has nothing to check, because an empty plan alone would read as a pass.
fn nothing_to_check(rung: Rung) -> String {
    let kind = match rung {
        Rung::Test => "test",
        Rung::Lint => "lint",
        Rung::Format => "format check",
        Rung::Typecheck => "type check",
        Rung::Check => "command of the type `check`",
    };
    format!("nothing to check: the project has no {kind} that a change can select\n")
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    if !loaded.project.resource.is_empty() && m.contains_id("changed") && rung(m) == Rung::Test {
        // Prove the same launch environment the test command would use.
        super::run::session_environment::enter(&loaded.root, &loaded.config)?;
    }
    let compiled = &loaded.compiled;
    let mut warnings = loaded.warnings.clone();
    let word = m.get_one::<String>("rung").map_or("test", String::as_str);
    let mut declared = loaded.config.external.iter().flat_map(|root| &root.targets);
    let targets = &compiled.model().targets;
    let empty = !plannable(compiled, rung(m))
        && !declared.any(|name| targets.get(name).is_some_and(|t| by_itself(t, rung(m))));
    if let Some(path) = m.get_one::<String>("explain") {
        let place = place(&loaded.root, path)?;
        return Ok(explained(&loaded, path, &place, (rung(m), empty))?
            .field("root", &loaded.root)
            .field("rung", m.get_one::<String>("rung"))
            .diagnostics(warnings));
    }
    if empty && !m.contains_id("changed") {
        return Ok(without_checks(&loaded, rung(m), word)
            .field("root", &loaded.root)
            .field("rung", word)
            .diagnostics(warnings));
    }
    let mut made = made(&loaded, compiled, m)?;
    let names: Vec<_> = made.plan.run_names().map(str::to_owned).collect();
    warnings.extend(selection::boundaries::warnings(
        &loaded,
        &names,
        made.tracked.as_deref(),
        || fastgate_workspace::git::Repo::open_kept(&loaded.root),
    )?);
    warnings.extend(selection::follows::passed_over(
        &loaded,
        &made.plan,
        rung(m),
    ));
    if let Some(word) = m.get_one::<String>("rung").filter(|r| *r != "test") {
        made.header = format!("{}, {word} only", made.header);
    }
    let mut o = outcome(&loaded, &made, (rung(m), empty), word)
        .field("root", &loaded.root)
        .field("rung", m.get_one::<String>("rung"))
        .field("base", made.base)
        .diagnostics(warnings)
        .diagnostics(made.warnings);
    if let Some(first) = made.plan.paths.first() {
        o = o.next(follow_up(first, made.depth, word));
    }
    Ok(o)
}

/// A plan and what it was made from.
pub(crate) struct Made {
    pub(crate) plan: Plan,
    /// What the selection found out about the files that Git does not list, with --changed.
    pub(crate) seen: Option<Seen>,
    /// Reuse the index already read for a changed plan in the starter’s warnings.
    pub(crate) tracked: Option<Vec<String>>,
    pub(crate) header: String,
    /// The merge base, with --changed.
    pub(crate) base: Option<String>,
    pub(crate) rust_scopes: fastgate_lang_rust::cargo::Scopes,
    /// Whether the change is known and holds Go source alone.
    pub(crate) only_go_source: bool,
    /// Untracked paths `selection.ignore-untracked` left out, with --changed.
    skipped_untracked: Option<usize>,
    /// What the change set warns of, such as an index flag that can hide an edit from it.
    pub(crate) warnings: Vec<Diagnostic>,
    /// How many folders the project root sits below the git top level.
    depth: usize,
}

fn made(loaded: &Loaded, compiled: &Compiled, m: &ArgMatches) -> Result<Made, Failure> {
    if let Some(reference) = m.get_one::<String>("changed") {
        let repo = fastgate_workspace::git::Repo::open(&loaded.root)?;
        return changed(loaded, reference, rung(m), &repo, (None, Sight::ReadOnly));
    }
    Ok(Made {
        plan: for_rung(compiled, full(compiled)?, rung(m))?,
        seen: None,
        tracked: None,
        header: "with no change set".to_owned(),
        base: None,
        rust_scopes: Default::default(),
        only_go_source: false,
        skipped_untracked: None,
        warnings: Vec::new(),
        depth: 0,
    })
}

/// `--explain` for the first changed path, in the form `--explain` reads: relative to the project
/// root, on the same rung. A path outside the project is relative to the git top level, so it
/// climbs out first.
fn follow_up(first: &PathTrace, depth: usize, rung: &str) -> String {
    let outside = matches!(first.fate, Fate::OutsideRoot);
    let path = if outside {
        format!("{}{}", "../".repeat(depth), first.path)
    } else {
        first.path.clone()
    };
    let on = if rung == "test" {
        String::new()
    } else {
        format!(" --rung {rung}")
    };
    format!("fastgate plan --explain {}{on}", quote(&path))
}

/// Place a path relative to the project root. An absolute path outside the root stays outside.
fn place(root: &Path, input: &str) -> Result<Place, Failure> {
    let path = Path::new(input);
    let relative = if path.is_absolute() {
        let real = root.canonicalize().ok();
        let under = path
            .strip_prefix(root)
            .ok()
            .or_else(|| real.as_deref().and_then(|r| path.strip_prefix(r).ok()));
        match under {
            Some(rel) => rel.to_string_lossy().into_owned(),
            None => return Ok(Place::Outside(input.to_owned())),
        }
    } else {
        input.to_owned()
    };
    Place::of(&relative).ok_or_else(|| {
        Failure::from(Diagnostic::error(
            &cli_code::USAGE,
            format!("--explain `{input}` names the project root, not a path in it"),
        ))
    })
}

/// The plan for the changes since `reference` in `repo`, the checkout that holds the project
/// root. The tracked names come from the same copy of the index as the changed paths. When they
/// cannot be read the selection goes on without them, which only widens it.
pub(crate) fn changed(
    loaded: &Loaded,
    reference: &str,
    rung: Rung,
    repo: &fastgate_workspace::git::Repo,
    (limit, sight): (Option<&[String]>, Sight<'_>),
) -> Result<Made, Failure> {
    let (changed, tracked, configs) = {
        let _span = fastgate_base::trace::span("change_detection");
        crate::runview::keep_indexes(loaded, repo);
        changes_on(loaded, reference, rung, repo)?
    };
    let mut made = changed_from(
        loaded,
        reference,
        rung,
        repo,
        changed,
        tracked.as_deref(),
        (limit, &configs, sight),
    )?;
    made.tracked = tracked;
    Ok(made)
}

/// The changes since `reference`, the tracked names, and the checks whose tool reads a changed
/// settings file. As in the gate, those come back on every rung but the tests', which count such a
/// file by themselves.
fn changes_on(
    loaded: &Loaded,
    reference: &str,
    rung: Rung,
    repo: &fastgate_workspace::git::Repo,
) -> Result<
    (
        fastgate_workspace::git::Changed,
        Option<Vec<String>>,
        ChangedConfigs,
    ),
    Failure,
> {
    let skip = |path: &str| loaded.compiled.ignores_untracked(path);
    if rung == Rung::Test {
        let (changed, tracked) = repo.changed_tracked(reference, skip)?;
        return Ok((changed, tracked, ChangedConfigs::new()));
    }
    let (changed, inventory) = repo.changed_inventory(reference, skip)?;
    let configs = changed_configs_of(loaded, repo, &changed, &inventory)?;
    Ok((changed, Some(inventory.tracked), configs))
}

/// The units on `rungs` that the changes since `reference` pass over in their own boundary. A plan is
/// made only for a rung where the config allows that and a unit is not among those `picked` to run.
pub(super) fn passed_over(
    (loaded, repo): (&Loaded, &fastgate_workspace::git::Repo),
    (rungs, picked): (&[Rung], &[String]),
    reference: &str,
    (changed, inventory): (
        &fastgate_workspace::git::Changed,
        &fastgate_workspace::git::Inventory,
    ),
    sight: Sight<'_>,
) -> Result<Vec<Diagnostic>, Failure> {
    let mut found = Vec::new();
    let may = |rung: &&Rung| {
        let paths = changed.paths.iter().map(String::as_str);
        selection::follows::may_pass_over(loaded, **rung, paths, picked)
    };
    for &rung in rungs.iter().filter(may) {
        let configs = changed_configs_of(loaded, repo, changed, inventory)?;
        let tracked = Some(&inventory.tracked[..]);
        let from = (None, &configs, sight);
        let made = changed_from(
            loaded,
            reference,
            rung,
            repo,
            changed.clone(),
            tracked,
            from,
        )?;
        found.extend(selection::follows::passed_over(loaded, &made.plan, rung));
    }
    Ok(found)
}

pub(super) fn changed_from(
    loaded: &Loaded,
    reference: &str,
    rung: Rung,
    repo: &fastgate_workspace::git::Repo,
    changed: fastgate_workspace::git::Changed,
    tracked: Option<&[String]>,
    (limit, configs, sight): (Option<&[String]>, &ChangedConfigs, Sight<'_>),
) -> Result<Made, Failure> {
    let compiled = &loaded.compiled;
    let _span = fastgate_base::trace::span("selection");
    crate::runview::keep_cargo_answers(loaded, || Ok(repo.common_dir()?));
    let unsure = changed.unsure();
    let changes = Changes {
        paths: changed.paths,
        outside: changed.outside,
        untracked: changed.untracked,
    };
    let candidates = selection::unseen::Candidates::new(repo, &changed.links);
    // What nobody could compare, for a plan that a language may narrow.
    let (mut plan, unverified) = if let Some(reason) = unsure {
        (
            fastgate_workspace::select::every_automatic(compiled, &changes, rung, reason)?,
            None,
        )
    } else {
        let inputs = selection::inputs::unverified_with_tracked(
            loaded,
            tracked,
            &changes,
            &candidates,
            (rung == Rung::Test).then_some(changed.base.as_str()),
        );
        let mut plan = select(compiled, &changes)?;
        if rung != Rung::Test {
            plan = fastgate_lang_rust::cargo::widen(loaded, &changes, Some(&repo.top), plan, false);
        }
        (
            fastgate_workspace::select::for_rung_with_inputs_and_configs(
                compiled, plan, rung, &inputs, configs,
            )?,
            (rung == Rung::Test).then_some(inputs),
        )
    };
    // Resolve explicit names first. Unrelated targets must not trigger Cargo metadata or
    // affect the package scope of a test the user did request.
    if let Some(names) = limit {
        plan = fastgate_workspace::select::among(compiled, plan, names);
    }
    let unverified = unverified.filter(|_| !plan.run.is_empty());
    let only_go_source = unverified.as_ref().is_some_and(Vec::is_empty)
        && changed.skipped_untracked == 0
        && fastgate_lang_go::changes_only_source(&loaded.config, &changes);
    let (plan, mut rust_scopes) = match unverified {
        Some(unverified) => {
            let files = (tracked, &unverified[..]);
            fastgate_lang_rust::cargo::scope_changed(loaded, &changes, &repo.top, files, plan)
                .map_err(Failure)?
        }
        None => (plan, Default::default()),
    };
    let (plan, seen, none) = with_unseen(
        loaded,
        &candidates,
        &changes,
        (rung, limit, sight),
        plan,
        &mut rust_scopes,
    );
    let only_go_source = only_go_source && none;
    Ok(Made {
        plan,
        seen: Some(seen),
        tracked: None,
        header: format!("for the changes since {reference}"),
        base: Some(changed.base),
        rust_scopes,
        only_go_source,
        skipped_untracked: Some(changed.skipped_untracked),
        warnings: changed.hidden.iter().map(Hidden::warning).collect(),
        depth: repo.prefix.matches('/').count(),
    })
}

/// `plan` with each target that a file Git never lists reaches, what the look found, and whether
/// there was no such file for any target, named or not. Such a target runs whole, after narrowing,
/// and no tool's saved answer may stand in for what the change set does not show.
fn with_unseen(
    loaded: &Loaded,
    candidates: &selection::unseen::Candidates<'_>,
    changes: &Changes,
    (rung, limit, sight): (Rung, Option<&[String]>, Sight<'_>),
    plan: Plan,
    rust_scopes: &mut fastgate_lang_rust::cargo::Scopes,
) -> (Plan, Seen, bool) {
    let mut seen = selection::unseen::unseen(loaded, candidates, changes, sight);
    let mut unseen = seen.reasons();
    if rung == Rung::Test && !loaded.project.resource.is_empty() {
        unseen.extend(selection::resources::unproved(
            loaded,
            candidates.repo(),
            changes,
            limit,
            rust_scopes,
            (sight, &mut seen),
        ));
    }
    let none = unseen.is_empty();
    let by_package = |found: &_| selection::not_green::names_packages(&seen, found);
    let (by_package, unseen): (Vec<_>, Vec<_>) = unseen.into_iter().partition(by_package);
    // Rust narrows a part by itself, and a pass counts its files under the part's own name.
    for (name, _) in &unseen {
        rust_scopes.remove(name);
    }
    let asked = (rung, limit);
    let compiled = &loaded.compiled;
    let plan =
        fastgate_workspace::select::with_unseen(compiled, plan, asked, unseen, &seen.settled);
    rust_scopes.retain(|name, _| !plan.led.contains(name));
    let known = (&seen, by_package);
    let plan = selection::not_green::with_packages(loaded, plan, known, asked, rust_scopes);
    (plan, seen, none)
}

fn explained(
    loaded: &Loaded,
    path: &str,
    place: &Place,
    (rung, empty): (Rung, bool),
) -> Result<Outcome, Failure> {
    let compiled = &loaded.compiled;
    let plan = explain(compiled, place)?;
    let changes = match place {
        Place::Inside(path) => Changes {
            paths: vec![path.clone()],
            ..Changes::default()
        },
        Place::Outside(path) => Changes {
            outside: vec![path.clone()],
            ..Changes::default()
        },
    };
    let plan = if rung == Rung::Test {
        plan
    } else {
        fastgate_lang_rust::cargo::widen(loaded, &changes, None, plan, false)
    };
    let mut plan = for_rung(compiled, plan, rung)?;
    if let Ok(repo) = fastgate_workspace::git::Repo::open(&loaded.root) {
        let links = repo.tracked_links().unwrap_or_default();
        let candidates = selection::unseen::Candidates::new(&repo, &links);
        let listed = selection::unseen::listed(loaded, &candidates, &changes);
        let (run, found) = ((rung, None), listed.reasons());
        plan = fastgate_workspace::select::with_unseen(compiled, plan, run, found, &listed.settled);
    }
    let (times, mut warnings) = times_of(loaded, &plan);
    let names: Vec<_> = plan.run_names().map(str::to_owned).collect();
    warnings.extend(selection::boundaries::warnings(
        loaded,
        &names,
        None,
        || fastgate_workspace::git::Repo::open_kept(&loaded.root),
    )?);
    let mut body = text::trace(&plan.paths[0]);
    body.push('\n');
    let header = format!("for `{path}` alone");
    body.push_str(&planned(&times, &plan, &header, (rung, empty)));
    let mut o = Outcome::new().text(body).diagnostics(warnings);
    for (key, value) in json::plan(compiled, &times, &plan) {
        o = o.field(key, value);
    }
    Ok(o.field("base", None::<String>)
        .field("skipped_untracked", None::<usize>))
}

/// The plan as text, or that the project has nothing to plan on this rung.
fn planned(times: &Times, plan: &Plan, header: &str, (rung, empty): (Rung, bool)) -> String {
    match empty && plan.run.is_empty() {
        true => nothing_to_check(rung),
        false => text::plan(times, plan, header),
    }
}

/// The run times of every target the plan names, from the history.
fn times_of(loaded: &Loaded, plan: &Plan) -> (Times, Vec<Diagnostic>) {
    let names = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target));
    runview::last_times(loaded, names.map(|p| p.name.as_str()))
}

/// The full run of a rung that has nothing to check.
fn without_checks(loaded: &Loaded, rung: Rung, word: &str) -> Outcome {
    let left_out = opt_in::left_out(loaded, std::iter::empty(), rung);
    let mut body = nothing_to_check(rung);
    body.push_str(&opt_in::text(&left_out, word));
    let mut o = Outcome::new().text(body);
    for (key, value) in json::nothing() {
        o = o.field(key, value);
    }
    o.field("base", None::<String>)
        .field("skipped_untracked", None::<usize>)
        .field("opt_in", opt_in::json(&left_out))
}

fn outcome(loaded: &Loaded, made: &Made, (rung, empty): (Rung, bool), word: &str) -> Outcome {
    let compiled = &loaded.compiled;
    let (times, warnings) = times_of(loaded, &made.plan);
    let mut body = planned(&times, &made.plan, &made.header, (rung, empty));
    if let Some(n) = made.skipped_untracked.filter(|n| *n > 0) {
        body.push_str(&format!(
            "\n{n} untracked path(s) left out, because `.fastignore` names them\n"
        ));
    }
    let left_out = opt_in::left_out(loaded, made.plan.run_names(), rung);
    body.push_str(&opt_in::text(&left_out, word));
    let runs = made.plan.run.iter().map(|planned| planned.name.as_str());
    for told in super::recipes::always(loaded, runs) {
        body.push_str(&format!("\n{told}\n"));
    }
    let mut o = Outcome::new().text(body).diagnostics(warnings);
    for (key, value) in json::plan(compiled, &times, &made.plan) {
        o = o.field(key, value);
    }
    o.field("skipped_untracked", made.skipped_untracked)
        .field("opt_in", opt_in::json(&left_out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_follow_up_keeps_the_rung() {
        let trace = PathTrace {
            path: "apps/web/a.ts".into(),
            fate: Fate::Unowned,
            also_owned: Vec::new(),
            readers: Vec::new(),
            shadowed: Vec::new(),
        };
        assert_eq!(
            follow_up(&trace, 0, "lint"),
            "fastgate plan --explain apps/web/a.ts --rung lint"
        );
        assert_eq!(
            follow_up(&trace, 0, "test"),
            "fastgate plan --explain apps/web/a.ts"
        );
    }
    #[test]
    fn an_opt_in_checker_does_not_make_a_changed_plan_runnable() {
        use fastgate_diag::Location;
        use fastgate_workspace::select::{Model, Pattern};

        let source = Location::file(".fastgate/boundaries/web.yaml");
        let unit = Target {
            rung: Rung::Lint,
            selection: SelectionKind::OptIn,
            tier: Default::default(),
            reaches: Vec::new(),
            reads: vec![Pattern {
                glob: "web/**".into(),
                source: source.clone(),
            }],
            rewrites: Vec::new(),
            covered_by: Vec::new(),
            made_from: Vec::new(),
            follows: Vec::new(),
            description: None,
            source,
        };
        let model = Model {
            targets: [("explicit-lint".into(), unit)].into(),
            ..Model::default()
        };
        let compiled = Compiled::new(model).expect("valid check unit");
        assert!(!plannable(&compiled, Rung::Lint));
    }
}

#[cfg(test)]
mod resource_scope;

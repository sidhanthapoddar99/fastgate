//! `fastgate plan`: what a run would do and why. Each check with its reasons and its last time;
//! `--explain <path>` shows what one path selects.

use super::load_args::{CONFIG_VARS, load_args, set_arg};
use super::native_check::pick::{ChangedConfigs, changed_configs_of};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::usage_error::quote;
use crate::runview;
use crate::selection::step::{self, Step, listed};
use crate::selection::unseen::{Seen, Sight};
use crate::selection::{self, Times, json, opt_in, text};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Hidden;
use fastgate_workspace::select::{
    Changes, Compiled, Fate, PathTrace, Place, Plan, Rung, SelectionKind, Target, for_rung, full,
    select,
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
                does: "The whole project: each check that `fastgate run` takes, with its last time",
            },
            Example {
                run: "fastgate plan --delta main",
                does: "The checks that the changes since the merge base with main reach, and why",
            },
            Example {
                run: "fastgate plan --explain src/lib.rs --only tests --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false",
                does: "The tests that one path selects and why, from a named project file with options set over it",
            },
        ],
        failing: &[
            Example {
                run: "fastgate plan --delta no-such-ref",
                does: "Exit 2: the ref names no commit",
            },
            Example {
                run: "fastgate plan --config missing.yaml",
                does: "Exit 2: the project file does not exist",
            },
        ],
        related: &["run", "why --help", "help selection"],
        exit_codes: &[
            (
                0,
                "the plan was made; the text and `run_exit` say what a run would exit",
            ),
            (2, "a config error, an unknown ref, or no merge base"),
            (
                3,
                "git failed, so the changes are unknown, or the whole project has no test to take (FG4020)",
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
    narrow a selected Rust check. Without --delta, the whole project: every check but those with \
    `when: asked`. Nothing runs.";

fn command() -> Command {
    Command::new("plan")
        .about("Show what a run would check and why, without running anything")
        .long_about(ABOUT)
        .arg(
            Arg::new("changed")
                .long("delta")
                .visible_alias("changed")
                .value_name("REF")
                .conflicts_with("explain")
                .help("Select from the changes since the merge base of REF and HEAD, committed or not [default: none, the whole project]"),
        )
        .arg(
            Arg::new("explain")
                .long("explain")
                .value_name("PATH")
                .num_args(1..)
                .action(clap::ArgAction::Append)
                .help("Show what one or more paths select and why; each relative PATH is taken from the project root, and a path above it is outside the project"),
        )
        .arg(step::only("Plan only these kinds of check, such as `--only lint,types` [default: all four]"))
        .args(load_args())
        .arg(set_arg())
}

/// The kinds of check that a plan is asked for, and the rungs that hold them.
struct Kinds {
    steps: Vec<Step>,
    /// Whether `--only` chose them.
    only: bool,
    /// Those with a check that a change can select, or the first one when there is none.
    rungs: Vec<Rung>,
    /// Whether none of them has such a check.
    empty: bool,
}

impl Kinds {
    fn of(m: &ArgMatches, compiled: &Compiled) -> Self {
        let chosen = Step::chosen(m);
        let only = !chosen.is_empty();
        let steps: Vec<Step> = match only {
            true => chosen.into_iter().collect(),
            false => Step::ALL.into(),
        };
        let all: Vec<Rung> = steps
            .iter()
            .flat_map(|step| step.rungs())
            .copied()
            .collect();
        let plannable = all.iter().filter(|rung| plannable(compiled, **rung));
        let plannable: Vec<Rung> = plannable.copied().collect();
        let empty = plannable.is_empty();
        Self {
            steps,
            only,
            rungs: if empty { vec![all[0]] } else { plannable },
            empty,
        }
    }

    fn words(&self) -> Vec<&'static str> {
        self.steps.iter().map(|step| step.word()).collect()
    }

    /// ` --only lint,types`, or nothing for all four.
    fn flag(&self) -> String {
        match self.only {
            true => format!(" --only {}", self.words().join(",")),
            false => String::new(),
        }
    }

    /// Says that there is nothing to check, because an empty plan alone would read as a pass.
    fn nothing_to_check(&self) -> String {
        let words = self.words();
        let of = match (self.only, words.len()) {
            (true, 1) => format!(" of the kind {}", listed(&words)),
            (true, _) => format!(" of the kinds {}", listed(&words)),
            (false, _) => String::new(),
        };
        format!("nothing to check: the project has no check{of} that a change can select\n")
    }
}

/// Whether `rung` has a check that a change can select, one that follows or reads something. The
/// tests answer for themselves.
fn plannable(compiled: &Compiled, rung: Rung) -> bool {
    let mut targets = compiled.model().targets.values();
    rung == Rung::Test
        || targets.any(|t| by_itself(t, rung) && (!t.follows.is_empty() || !t.reads.is_empty()))
}

fn by_itself(target: &Target, rung: Rung) -> bool {
    target.rung == rung && target.selection != SelectionKind::OptIn
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let compiled = &loaded.compiled;
    let kinds = Kinds::of(m, compiled);
    if !loaded.project.resource.is_empty()
        && m.contains_id("changed")
        && kinds.rungs.contains(&Rung::Test)
    {
        // Prove the same launch environment the test command would use.
        super::run::session_environment::enter(&loaded.root, &loaded.config)?;
    }
    let mut warnings = loaded.warnings.clone();
    if let Some(paths) = m.get_many::<String>("explain") {
        let paths: Vec<String> = paths.cloned().collect();
        let places: Vec<Place> = paths
            .iter()
            .map(|p| place(&loaded.root, p))
            .collect::<Result<_, _>>()?;
        return Ok(explained(&loaded, &paths, &places, &kinds)?
            .field("root", &loaded.root)
            .field("kinds", kinds.words())
            .diagnostics(warnings));
    }
    if kinds.empty && !m.contains_id("changed") {
        return Ok(without_checks(&loaded, &kinds)
            .field("root", &loaded.root)
            .field("kinds", kinds.words())
            .diagnostics(warnings));
    }
    let mut made = made(&loaded, compiled, m, &kinds.rungs)?;
    let names: Vec<_> = made.plan.run_names().map(str::to_owned).collect();
    warnings.extend(selection::boundaries::warnings(
        &loaded,
        &names,
        made.tracked.as_deref(),
        || fastgate_workspace::git::Repo::open_kept(&loaded.root),
    )?);
    if kinds.only {
        made.header = format!("{}, {} only", made.header, listed(&kinds.words()));
    }
    let mut o = outcome(&loaded, &made, &kinds)
        .field("root", &loaded.root)
        .field("kinds", kinds.words())
        .field("base", made.base)
        .diagnostics(warnings)
        .diagnostics(made.warnings);
    if let Some(first) = made.plan.paths.first() {
        o = o.next(follow_up(first, made.depth, &kinds.flag()));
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
    pub(crate) wide: Option<selection::inputs::Wide>,
    /// Untracked paths `selection.ignore-untracked` left out, with --changed.
    skipped_untracked: Option<usize>,
    /// What the change set warns of, such as an index flag that can hide an edit from it.
    pub(crate) warnings: Vec<Diagnostic>,
    /// How many folders the project root sits below the git top level.
    depth: usize,
}

impl Made {
    /// This one with what `other` takes, which the same changes made for another kind of check.
    fn and(mut self, other: Self) -> Self {
        self.plan = self.plan.and(other.plan);
        self.wide = self.wide.or(other.wide);
        for warning in other.warnings {
            if !self.warnings.contains(&warning) {
                self.warnings.push(warning);
            }
        }
        self
    }
}

fn made(
    loaded: &Loaded,
    compiled: &Compiled,
    m: &ArgMatches,
    rungs: &[Rung],
) -> Result<Made, Failure> {
    if let Some(reference) = m.get_one::<String>("changed") {
        let repo = fastgate_workspace::git::Repo::open(&loaded.root)?;
        return changed(loaded, reference, rungs, &repo, (None, Sight::ReadOnly));
    }
    let whole = full(compiled)?;
    Ok(Made {
        plan: joined(
            rungs,
            |rung| Ok(for_rung(compiled, whole.clone(), rung)?),
            Plan::and,
        )?,
        seen: None,
        tracked: None,
        header: "with no change set".to_owned(),
        base: None,
        rust_scopes: Default::default(),
        only_go_source: false,
        wide: None,
        skipped_untracked: None,
        warnings: Vec::new(),
        depth: 0,
    })
}

/// What `of` makes for each of `rungs`, in one. There is always at least one.
fn joined<T>(
    rungs: &[Rung],
    of: impl FnMut(Rung) -> Result<T, Failure>,
    and: impl Fn(T, T) -> T,
) -> Result<T, Failure> {
    let mut each = rungs.iter().copied().map(of);
    let first = each.next().expect("a kind of check")?;
    each.try_fold(first, |all, next| Ok(and(all, next?)))
}

/// `--explain` for the first changed path, in the form `--explain` reads: relative to the project
/// root, for the kinds that `only` names. A path outside the project is relative to the git top level, so it
/// climbs out first.
fn follow_up(first: &PathTrace, depth: usize, only: &str) -> String {
    let outside = matches!(first.fate, Fate::OutsideRoot);
    let path = if outside {
        format!("{}{}", "../".repeat(depth), first.path)
    } else {
        first.path.clone()
    };
    format!("fastgate plan --explain {}{only}", quote(&path))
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
    rungs: &[Rung],
    repo: &fastgate_workspace::git::Repo,
    (limit, sight): (Option<&[String]>, Sight<'_>),
) -> Result<Made, Failure> {
    let (changed, tracked, configs) = {
        let _span = fastgate_base::trace::span("change_detection");
        crate::runview::keep_indexes(loaded, repo);
        changes_on(loaded, reference, rungs, repo)?
    };
    let of = |rung| {
        changed_from(
            loaded,
            reference,
            rung,
            repo,
            changed.clone(),
            tracked.as_deref(),
            (limit, &configs, sight),
        )
    };
    let mut made = joined(rungs, of, Made::and)?;
    made.tracked = tracked;
    Ok(made)
}

/// The changes since `reference`, the tracked names, and the checks whose tool reads a changed
/// settings file. Those come back for every kind but the tests, which count such a file by
/// themselves.
fn changes_on(
    loaded: &Loaded,
    reference: &str,
    rungs: &[Rung],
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
    if rungs == [Rung::Test] {
        let (changed, tracked) = repo.changed_tracked(reference, skip)?;
        return Ok((changed, tracked, ChangedConfigs::new()));
    }
    let (changed, inventory) = repo.changed_inventory(reference, skip)?;
    let configs = changed_configs_of(loaded, repo, &changed, &inventory)?;
    Ok((changed, Some(inventory.tracked), configs))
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
        content_only: changed.content_only,
    };
    let candidates = selection::unseen::Candidates::new(repo, &changed.links);
    // What nobody could compare, for a plan that a language may narrow.
    let (mut plan, unverified) = if let Some(reason) = unsure {
        (
            fastgate_workspace::select::every_automatic(compiled, &changes, rung, reason)?,
            None,
        )
    } else {
        let inputs =
            selection::inputs::unverified_with_tracked(loaded, tracked, &changes, &candidates);
        let mut plan = select(compiled, &changes)?;
        if rung != Rung::Test {
            plan = fastgate_lang_rust::cargo::widen(loaded, &changes, Some(&repo.top), plan, false);
        }
        (
            fastgate_workspace::select::for_rung_with_inputs_and_configs(
                compiled,
                plan,
                rung,
                &inputs.all,
                configs,
            )?,
            (rung == Rung::Test).then_some(inputs),
        )
    };
    // Resolve explicit names first. Unrelated targets must not trigger Cargo metadata or
    // affect the package scope of a test the user did request.
    if let Some(names) = limit {
        plan = fastgate_workspace::select::among(compiled, plan, names);
    }
    let mut unverified = unverified.filter(|_| !plan.run.is_empty());
    let only_go_source = unverified
        .as_ref()
        .is_some_and(|inputs| inputs.all.is_empty())
        && changed.skipped_untracked == 0
        && fastgate_lang_go::changes_are_only_source(&changes);
    let mut warnings = changed.hidden.iter().map(Hidden::warning).collect();
    let wide = unverified.as_mut().and_then(|inputs| inputs.wide.take());
    let (plan, mut rust_scopes) = match unverified {
        Some(unverified) => fastgate_lang_rust::cargo::scope_changed(
            loaded,
            &changes,
            &repo.top,
            unverified.without_recipes(),
            tracked,
            plan,
            &mut warnings,
        )?,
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
    let wide = wide.filter(|hint| {
        !rust_scopes.contains_key(&hint.target) && plan.run_names().any(|name| name == hint.target)
    });
    Ok(Made {
        plan,
        seen: Some(seen),
        tracked: None,
        header: format!("for the changes since {reference}"),
        base: Some(changed.base),
        rust_scopes,
        only_go_source,
        wide,
        skipped_untracked: Some(changed.skipped_untracked),
        warnings,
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
    paths: &[String],
    places: &[Place],
    kinds: &Kinds,
) -> Result<Outcome, Failure> {
    let compiled = &loaded.compiled;
    let mut changes = Changes::default();
    for place in places {
        match place {
            Place::Inside(path) => changes.paths.push(path.clone()),
            Place::Outside(path) => changes.outside.push(path.clone()),
        }
    }
    let repo = fastgate_workspace::git::Repo::open(&loaded.root).ok();
    let plan = plan_of(loaded, &changes, repo.as_ref(), &kinds.rungs)?;
    let (times, mut warnings) = times_of(loaded, &plan);
    let names: Vec<_> = plan.run_names().map(str::to_owned).collect();
    warnings.extend(selection::boundaries::warnings(
        loaded,
        &names,
        None,
        || fastgate_workspace::git::Repo::open_kept(&loaded.root),
    )?);
    let mut body = String::new();
    for trace in &plan.paths {
        body.push_str(&text::explained_trace(trace, &plan));
    }
    body.push('\n');
    let header = match paths {
        [one] => format!("for `{one}` alone"),
        many => format!("for {} paths", many.len()),
    };
    body.push_str(&planned(loaded, &times, &plan, (&header, kinds)));
    let mut o = Outcome::new().text(body).diagnostics(warnings);
    for (key, value) in json::plan(compiled, &times, &plan) {
        o = o.field(key, value);
    }
    Ok(o.field("base", None::<String>)
        .field("skipped_untracked", None::<usize>))
}

/// What `changes` reach by themselves, whatever the checkout holds besides.
fn plan_of(
    loaded: &Loaded,
    changes: &Changes,
    repo: Option<&fastgate_workspace::git::Repo>,
    rungs: &[Rung],
) -> Result<Plan, Failure> {
    let compiled = &loaded.compiled;
    let selected = select(compiled, changes)?;
    let inputs = selection::inputs::for_explained(loaded, repo, changes);
    let links = repo.map(|repo| repo.tracked_links().unwrap_or_default());
    let candidates = repo.zip(links.as_ref());
    let candidates =
        candidates.map(|(repo, links)| selection::unseen::Candidates::new(repo, links));
    let listed = candidates
        .as_ref()
        .map(|candidates| selection::unseen::listed(loaded, candidates, changes));
    let of = |rung| {
        let mut plan = selected.clone();
        if rung != Rung::Test {
            let top = repo.map(|repo| repo.top.as_path());
            plan = fastgate_lang_rust::cargo::widen(loaded, changes, top, plan, false);
        }
        let plan = fastgate_workspace::select::for_rung_with_inputs_and_configs(
            compiled,
            plan,
            rung,
            &inputs,
            &Default::default(),
        )?;
        Ok(match &listed {
            Some(listed) => fastgate_workspace::select::with_unseen(
                compiled,
                plan,
                (rung, None),
                listed.reasons(),
                &listed.settled,
            ),
            None => plan,
        })
    };
    joined(rungs, of, Plan::and)
}

/// The plan as text, or that the project has nothing to plan of these kinds.
fn planned(loaded: &Loaded, times: &Times, plan: &Plan, (header, kinds): (&str, &Kinds)) -> String {
    match kinds.empty && plan.run.is_empty() {
        true => kinds.nothing_to_check(),
        false => text::plan(loaded.compiled.model(), times, plan, header),
    }
}

/// The run times of every target the plan names, from the history.
fn times_of(loaded: &Loaded, plan: &Plan) -> (Times, Vec<Diagnostic>) {
    runview::last_times(loaded, plan.run_names())
}

/// The whole project when it has nothing to check.
fn without_checks(loaded: &Loaded, kinds: &Kinds) -> Outcome {
    let left_out = opt_in::left_out(loaded, std::iter::empty(), &kinds.steps);
    let mut body = kinds.nothing_to_check();
    body.push_str(&opt_in::text(&left_out, &kinds.flag()));
    let mut o = Outcome::new().text(body);
    for (key, value) in json::nothing() {
        o = o.field(key, value);
    }
    o.field("base", None::<String>)
        .field("skipped_untracked", None::<usize>)
        .field("opt_in", opt_in::json(&left_out))
}

fn outcome(loaded: &Loaded, made: &Made, kinds: &Kinds) -> Outcome {
    let compiled = &loaded.compiled;
    let (times, warnings) = times_of(loaded, &made.plan);
    let mut body = planned(loaded, &times, &made.plan, (&made.header, kinds));
    if let Some(n) = made.skipped_untracked.filter(|n| *n > 0) {
        body.push_str(&format!(
            "\n{n} untracked path(s) left out, because `.fastignore` names them\n"
        ));
    }
    let left_out = opt_in::left_out(loaded, made.plan.run_names(), &kinds.steps);
    body.push_str(&opt_in::text(&left_out, &kinds.flag()));
    let runs = made.plan.run.iter().map(|planned| planned.name.as_str());
    for told in super::recipes::always(loaded, runs) {
        body.push_str(&format!("\n{told}\n"));
    }
    if let Some(wide) = &made.wide {
        body.push_str(&format!("\n{}\n", wide.reason));
    }
    let mut o = Outcome::new().text(body).diagnostics(warnings);
    if let Some(wide) = &made.wide {
        o = o.field("wide_selection", &wide.reason);
    }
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
    fn the_follow_up_keeps_the_kinds() {
        let trace = PathTrace {
            path: "apps/web/a.ts".into(),
            fate: Fate::Unowned,
            also_owned: Vec::new(),
            readers: Vec::new(),
        };
        assert_eq!(
            follow_up(&trace, 0, " --only lint"),
            "fastgate plan --explain apps/web/a.ts --only lint"
        );
        assert_eq!(
            follow_up(&trace, 0, ""),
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
            reads: vec![Pattern {
                glob: "web/**".into(),
                source: source.clone(),
            }],
            looks: Vec::new(),
            rewrites: Vec::new(),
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

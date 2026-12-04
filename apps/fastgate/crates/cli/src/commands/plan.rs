//! `fastgate plan`: what a run would do and why. Each target with its reasons, its tier and its
//! last time; `--explain <path>` shows what one path selects.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::frame::usage_error::quote;
use crate::runview;
use crate::selection::{self, Times, json, text};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code, codes::lint as lint_code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{
    Changes, Compiled, Fate, PathTrace, Place, Plan, Rung, explain, for_rung, full, select,
};
use std::path::{Path, PathBuf};

pub const SPEC: Spec = Spec {
    name: "plan",
    group: Group::Start,
    command,
    run,
    docs: &[Doc {
        path: "plan",
        examples: &[
            Example {
                run: "fastgate plan",
                does: "The full run: every default target, with its tier and last time",
            },
            Example {
                run: "fastgate plan --changed main",
                does: "The targets the changes since the merge base with main reach, and why",
            },
            Example {
                run: "fastgate plan --explain src/lib.rs --rung test --config fastgate.toml --tier heavy --budget 1m",
                does: "The test targets one path selects and why, from a named project file with options set over it",
            },
        ],
        failing: &[
            Example {
                run: "fastgate plan --changed no-such-ref",
                does: "Exit 2: the ref names no commit",
            },
            Example {
                run: "fastgate plan --config missing.toml",
                does: "Exit 2: the project file does not exist",
            },
            Example {
                run: "fastgate plan --rung lint",
                does: "Exit 3: the project loads no lint unit that follows a target or group, so no plan could be made",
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
                "git failed, so the changes are unknown; the plan must run every default target and the config has none (FG4020); or a lint, format or typecheck rung has no unit that follows a target or group (FG9014)",
            ),
        ],
        schema: Some(include_str!("../../../../schemas/commands/plan.json")),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

/// The command's long help.
const ABOUT: &str = "Show the targets a run would check, each with the reasons that chose it (the changed \
    path, the rule with its place in the file, the owner and each `reaches` step), its \
    tier and its last time. Cargo metadata can add Rust targets the rules miss. Without --changed, \
    the full run: every default target. No test or check target runs.";

fn command() -> Command {
    Command::new("plan")
        .about("Show what a run would check and why, without running anything")
        .long_about(ABOUT)
        .arg(
            Arg::new("changed")
                .long("changed")
                .value_name("REF")
                .conflicts_with_all(["explain", "paths-from"])
                .help("Select from the changes since the merge base of REF and HEAD, committed or not [default: none, the full run]"),
        )
        .arg(
            Arg::new("explain")
                .long("explain")
                .value_name("PATH")
                .conflicts_with("paths-from")
                .help("Show what one path selects and why; a relative PATH is taken from the project root, and a path above it is outside the project"),
        )
        .arg(
            Arg::new("paths-from")
                .long("paths-from")
                .value_name("FILE")
                .value_parser(clap::value_parser!(PathBuf))
                .hide(true)
                .help("Select from the paths in FILE, one per line, relative to the project root"),
        )
        .arg(
            Arg::new("rung")
                .long("rung")
                .value_name("RUNG")
                .value_parser(["test", "lint", "format", "typecheck"])
                .default_value("test")
                .help("The gate rung to plan: the test targets, or the lint, format or typecheck units that follow what the changes select"),
        )
        .args(load_args())
}

/// The rung `--rung` names.
fn rung(m: &ArgMatches) -> Rung {
    match m.get_one::<String>("rung").map(String::as_str) {
        Some("lint") => Rung::Lint,
        Some("format") => Rung::Format,
        Some("typecheck") => Rung::Typecheck,
        _ => Rung::Test,
    }
}

/// `Err` when a check rung has no unit that follows or reads anything: no change could select one,
/// and the empty plan would read as a pass.
fn plannable(compiled: &Compiled, rung: Rung, word: &str) -> Result<(), Failure> {
    let selectable = compiled.model().targets.values().any(|t| {
        t.rung == rung
            && t.selection != fastgate_workspace::select::SelectionKind::OptIn
            && (!t.follows.is_empty() || !t.reads.is_empty())
    });
    if rung == Rung::Test || selectable {
        return Ok(());
    }
    let why = format!("the config loads no selectable {word} unit with `follows` or `reads`");
    Err(Failure::from(Diagnostic::error(
        &lint_code::NO_CHECK_CONFIG,
        why,
    )))
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let compiled = &loaded.compiled;
    let warnings = loaded.warnings.clone();
    let word = m.get_one::<String>("rung").map_or("test", String::as_str);
    let declared = loaded
        .config
        .external
        .iter()
        .flat_map(|root| &root.targets)
        .any(|name| {
            compiled.model().targets.get(name).is_some_and(|target| {
                target.rung == rung(m)
                    && target.selection != fastgate_workspace::select::SelectionKind::OptIn
            })
        });
    if !declared {
        plannable(compiled, rung(m), word)?;
    }
    if let Some(path) = m.get_one::<String>("explain") {
        let place = place(&loaded.root, path, "--explain")?;
        return Ok(explained(&loaded, path, &place, rung(m))?
            .field("root", &loaded.root)
            .field("rung", m.get_one::<String>("rung"))
            .diagnostics(warnings));
    }
    let mut made = made(&loaded, compiled, m)?;
    if let Some(word) = m.get_one::<String>("rung").filter(|r| *r != "test") {
        made.header = format!("{}, {word} units only", made.header);
    }
    let mut o = outcome(&loaded, &made)
        .field("root", &loaded.root)
        .field("rung", m.get_one::<String>("rung"))
        .field("base", made.base)
        .diagnostics(warnings);
    if let Some(first) = made.plan.paths.first() {
        o = o.next(follow_up(first, made.depth, word));
    }
    Ok(o)
}

/// A plan and what it was made from.
pub(crate) struct Made {
    pub(crate) plan: Plan,
    pub(crate) header: String,
    /// The merge base, with --changed.
    pub(crate) base: Option<String>,
    pub(crate) rust_scopes: selection::cargo::Scopes,
    /// Untracked paths `selection.ignore-untracked` left out, with --changed.
    skipped_untracked: Option<usize>,
    /// How many folders the project root sits below the git top level.
    depth: usize,
}

fn made(loaded: &Loaded, compiled: &Compiled, m: &ArgMatches) -> Result<Made, Failure> {
    if let Some(reference) = m.get_one::<String>("changed") {
        return changed(loaded, compiled, reference, rung(m));
    }
    let (plan, header) = if let Some(file) = m.get_one::<PathBuf>("paths-from") {
        let changes = paths_from(&loaded.root, file)?;
        let header = format!("for the paths in {}", file.display());
        let plan = selection::cargo::widen(
            loaded,
            &changes,
            None,
            select(compiled, &changes)?,
            rung(m) == Rung::Test,
        );
        (for_rung(compiled, plan, rung(m))?, header)
    } else {
        (
            for_rung(compiled, full(compiled)?, rung(m))?,
            "with no change set".to_owned(),
        )
    };
    Ok(Made {
        plan,
        header,
        base: None,
        rust_scopes: Default::default(),
        skipped_untracked: None,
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

/// A path given by `flag` placed against the project root. An absolute path is made relative to
/// the root first; one that is not under it is outside.
fn place(root: &Path, input: &str, flag: &str) -> Result<Place, Failure> {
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
            format!("{flag} `{input}` names the project root, not a path in it"),
        ))
    })
}

/// The plan for the changes since `reference`.
pub(crate) fn changed(
    loaded: &Loaded,
    compiled: &Compiled,
    reference: &str,
    rung: Rung,
) -> Result<Made, Failure> {
    let repo = fastgate_workspace::git::Repo::open(&loaded.root)?;
    let changed = repo.changed(reference, |p| compiled.ignores_untracked(p))?;
    let tracked = changed
        .tracked_link
        .is_none()
        .then(|| repo.tracked().ok())
        .flatten();
    changed_from(
        loaded,
        compiled,
        reference,
        rung,
        &repo,
        changed,
        tracked.as_deref(),
    )
}

pub(super) fn changed_from(
    loaded: &Loaded,
    compiled: &Compiled,
    reference: &str,
    rung: Rung,
    repo: &fastgate_workspace::git::Repo,
    changed: fastgate_workspace::git::Changed,
    tracked: Option<&[String]>,
) -> Result<Made, Failure> {
    let changes = Changes {
        paths: changed.paths,
        outside: changed.outside,
    };
    let (plan, rust_scopes) = if let Some(link) = &changed.tracked_link {
        (
            fastgate_workspace::select::for_changed_link(compiled, &changes, rung, link)?,
            Default::default(),
        )
    } else {
        let inputs = selection::inputs::unverified_with_tracked(loaded, tracked, &changes);
        let plan = select(compiled, &changes)?;
        let (plan, scopes) = if rung == Rung::Test && inputs.is_empty() {
            selection::cargo::scope_changed(loaded, &changes, &repo.top, plan)
        } else {
            (
                selection::cargo::widen(
                    loaded,
                    &changes,
                    Some(&repo.top),
                    plan,
                    rung == Rung::Test,
                ),
                Default::default(),
            )
        };
        (
            fastgate_workspace::select::for_rung_with_inputs(compiled, plan, rung, &inputs)?,
            scopes,
        )
    };
    Ok(Made {
        plan,
        header: format!("for the changes since {reference}"),
        base: Some(changed.base),
        rust_scopes,
        skipped_untracked: Some(changed.skipped_untracked),
        depth: repo.prefix.matches('/').count(),
    })
}

/// The paths in `file`, one per line, each placed as `--explain` places one: a path above the
/// root, or an absolute one outside it, is outside the project.
fn paths_from(root: &Path, file: &PathBuf) -> Result<Changes, Failure> {
    let text = std::fs::read_to_string(file).map_err(|e| {
        Diagnostic::error(
            &cli_code::USAGE,
            format!("--paths-from {} could not be read: {e}", file.display()),
        )
    })?;
    let mut changes = Changes {
        paths: Vec::new(),
        outside: Vec::new(),
    };
    for line in text.lines().filter(|l| !l.is_empty()) {
        match place(root, line, "--paths-from")? {
            Place::Inside(p) => changes.paths.push(p),
            Place::Outside(p) => changes.outside.push(p),
        }
    }
    Ok(changes)
}

fn explained(loaded: &Loaded, path: &str, place: &Place, rung: Rung) -> Result<Outcome, Failure> {
    let compiled = &loaded.compiled;
    let plan = explain(compiled, place)?;
    let changes = match place {
        Place::Inside(path) => Changes {
            paths: vec![path.clone()],
            outside: Vec::new(),
        },
        Place::Outside(path) => Changes {
            paths: Vec::new(),
            outside: vec![path.clone()],
        },
    };
    let plan = selection::cargo::widen(loaded, &changes, None, plan, rung == Rung::Test);
    let plan = for_rung(compiled, plan, rung)?;
    let (times, warnings) = times_of(loaded, &plan);
    let mut body = text::trace(&plan.paths[0]);
    body.push('\n');
    body.push_str(&text::plan(
        compiled,
        &times,
        &plan,
        &format!("for `{path}` alone"),
    ));
    let mut o = Outcome::new().text(body).diagnostics(warnings);
    for (key, value) in json::plan(compiled, &times, &plan) {
        o = o.field(key, value);
    }
    Ok(o.field("base", None::<String>)
        .field("skipped_untracked", None::<usize>))
}

/// The run times of every target the plan names, from the history.
fn times_of(loaded: &Loaded, plan: &Plan) -> (Times, Vec<Diagnostic>) {
    let names = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target));
    runview::last_times(loaded, names.map(|p| p.name.as_str()))
}

fn outcome(loaded: &Loaded, made: &Made) -> Outcome {
    let compiled = &loaded.compiled;
    let (times, warnings) = times_of(loaded, &made.plan);
    let mut body = text::plan(compiled, &times, &made.plan, &made.header);
    if let Some(n) = made.skipped_untracked.filter(|n| *n > 0) {
        body.push_str(&format!(
            "\n{n} untracked path(s) left out, because `selection.ignore-untracked` matches them\n"
        ));
    }
    let mut o = Outcome::new().text(body).diagnostics(warnings);
    for (key, value) in json::plan(compiled, &times, &made.plan) {
        o = o.field(key, value);
    }
    o.field("skipped_untracked", made.skipped_untracked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_follow_up_keeps_the_rung() {
        let trace = PathTrace {
            path: "apps/web/a.ts".into(),
            fate: Fate::Unowned,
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
        use fastgate_workspace::select::{Model, Pattern, SelectionKind, Target};

        let source = Location::file("fastgate.toml");
        let unit = Target {
            rung: Rung::Lint,
            selection: SelectionKind::OptIn,
            tier: Default::default(),
            reaches: Vec::new(),
            reads: vec![Pattern {
                glob: "web/**".into(),
                source: source.clone(),
            }],
            covered_by: Vec::new(),
            follows: Vec::new(),
            description: None,
            source,
        };
        let model = Model {
            targets: [("explicit-lint".into(), unit)].into(),
            ..Model::default()
        };
        let compiled = Compiled::new(model).expect("valid check unit");
        assert!(plannable(&compiled, Rung::Lint, "lint").is_err());
    }
}

//! Explain the current selection or a recorded run for a single target.

use super::load_args::{CONFIG_VARS, load_args};
use super::named_run;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::{
    runview::{self, explain},
    selection::{self, asked::Asked},
};
use clap::{Arg, ArgMatches, Command};
use fastgate_cache::ordinary::ChangedFolders;
use fastgate_workspace::config::Loaded;
use serde::Deserialize as _;
use std::fmt::Write;
use std::path::Path;

pub(crate) const SPEC: Spec = Spec {
    name: "why",
    group: Group::Results,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "why",
        examples: &[
            Example {
                run: "fastgate why api.unit --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m",
                does: "Say whether a full run takes `api.unit`, and why it last ran or was reused",
            },
            Example {
                run: "fastgate why api.unit --delta HEAD",
                does: "Name the changed path that leads to `api.unit`, when one does",
            },
            Example {
                run: "fastgate why api.unit --run 4f2a9c01d7be",
                does: "Explain `api.unit` from what that run kept, or say that nothing is kept",
            },
        ],
        failing: &[Example {
            run: "fastgate why no-such-check",
            does: "Exit 2: no check has that name",
        }],
        related: &["run", "plan", "queue why"],
        schema: Some(include_str!("../../../../../schemas/commands/why.json")),
        ..Doc::EMPTY
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("why")
        .about("Explain why a check was selected, ran, was reused, or waited")
        .arg(
            Arg::new("target")
                .value_name("CHECK")
                .required(true)
                .help("The check to explain, such as `api.unit`"),
        )
        .arg(
            Arg::new("changed")
                .long("delta")
                .visible_alias("changed")
                .value_name("REF")
                .help("Explain selection since this ref"),
        )
        .arg(
            Arg::new("run")
                .long("run")
                .value_name("ID")
                .conflicts_with("changed")
                .help("Read the explanation that this run kept: its ID, or the first 6 characters or more"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let asked = m.get_one::<String>("target").expect("required target");
    let run = m.get_one::<String>("run");
    let resolved = resolve_why_target(&loaded, asked, run.is_some())?;
    let name = resolved.as_str();
    let run = run.map(|asked| internal(&loaded, asked)).transpose()?;
    let source = if run.is_some() { "recorded" } else { "current" };
    let target = match &run {
        Some(run) => {
            let project = runview::project_id(&loaded)?;
            explain::recorded(&loaded.root, &project, run, name)
        }
        None => {
            let changed = m.get_one::<String>("changed").map(String::as_str);
            let check = loaded.config.checks.get(name);
            let selection = if changed.is_some() || check.is_none() {
                current_selection(&loaded, name, changed)?
            } else {
                None
            };
            let mut current = selection.map(|selection| explain::Target {
                selection,
                execution: None,
                cache: None,
                waits: Vec::new(),
            });
            if let Some(check) = check {
                return unit(&loaded, name, check.unit.tool, current);
            }
            if let Some(target) = &mut current {
                target.cache = latest_cache(&loaded, name);
            }
            current
        }
    };
    let mut text = target.as_ref().map_or_else(
        || format!("{name}: no explanation was recorded for this check in this checkout\n"),
        |target| describe(&loaded, name, target),
    );
    let mut warnings = loaded.warnings.clone();
    if target.as_ref().is_some_and(|target| target.cache.is_some()) {
        warnings.extend(fastgate_run::verdict_cache::platform_warning());
    }
    let mut outcome = Outcome::new();
    if run.is_none() {
        warnings.extend(fastgate_run::verdict_cache::hidden_by(&loaded, name));
        if let Some(note) = slot_note(&loaded, name) {
            let _ = writeln!(text, "{note}");
            outcome = outcome.field("own_slots", note);
        }
    }
    Ok(outcome
        .text(text)
        .field("target", name)
        .field("source", source)
        .field("run_id", run)
        .field("explanation", target)
        .diagnostics(warnings))
}

fn slot_note(loaded: &Loaded, name: &str) -> Option<String> {
    use fastgate_analytics::local_time::minute;
    use fastgate_store::{Area, CacheShare};
    let home = fastgate_store::locate().ok()?;
    let root = Area::Cache.path(&home.path);
    let project = root.join(runview::project_id(loaded).ok()?.folder_name());
    let share = project.join(CacheShare::Builds.name());
    let note = fastgate_lang_rust::builds::notes::SlotNote::new(&share, loaded, name);
    let (_, end) = note.active(fastgate_base::time::now_ms())?;
    let end = minute(end as i64).ok()?;
    Some(format!(
        "No extra tests. This ends on {end} or when the group settings change. A green run that uses \
         about half of the memory it may have puts the end off."
    ))
}

/// Explains why `name` is selected or left out now, on its own rung, so a project without any
/// default test target still answers for its checks.
fn current_selection(
    loaded: &fastgate_workspace::config::Loaded,
    name: &str,
    changed: Option<&str>,
) -> Result<Option<explain::Selection>, Failure> {
    let Some(target) = loaded.config.model.targets.get(name) else {
        return Ok(None);
    };
    if let Some(reference) = changed {
        let opened = crate::commands::queue::project::Checkout::new(&loaded.root);
        if !loaded.project.resource.is_empty() {
            // Prove the same launch environment the test command and plan use.
            super::run::session_environment::enter(&loaded.root, &loaded.config)?;
        }
        let made = crate::commands::plan::changed(
            loaded,
            reference,
            &[target.rung],
            opened.repo()?,
            (None, crate::selection::unseen::Sight::ReadOnly),
        )?;
        let asked = Asked::project(Some(reference));
        let pick = runview::from_changed(loaded, &asked, made);
        return Ok(explain::Selection::from_pick(&pick, name));
    }
    use fastgate_workspace::select::{Reason, SelectionKind, Why};
    let selection = match target.selection {
        SelectionKind::Default | SelectionKind::Affected => {
            let reason = Reason {
                path: None,
                why: Why::FullRun,
            };
            explain::Selection {
                selected: true,
                because: crate::selection::text::reason(&reason),
                reasons: vec![crate::selection::json::reason(&reason)],
            }
        }
        SelectionKind::OptIn => explain::Selection {
            selected: false,
            because: "`when: asked`: runs only by name or with `fastgate run --all`".into(),
            reasons: Vec::new(),
        },
    };
    Ok(Some(selection))
}

fn resolve_why_target(
    loaded: &fastgate_workspace::config::Loaded,
    asked: &str,
    recorded: bool,
) -> Result<String, Failure> {
    if loaded.config.checks.contains_key(asked) || loaded.config.runs.contains_key(asked) {
        return Ok(asked.to_owned());
    }
    let known: Vec<String> = if recorded {
        loaded.config.runs.keys().cloned().collect()
    } else {
        loaded
            .config
            .checks
            .keys()
            .chain(loaded.config.runs.keys())
            .cloned()
            .collect()
    };
    match runview::resolve_name(asked, &known) {
        Ok(name) => Ok(name),
        Err(_) if recorded => Ok(asked.to_owned()),
        Err(fault) => Err((*fault).into()),
    }
}

/// The internal ID of the run that `asked` names, under which it left its explanation.
fn internal(loaded: &fastgate_workspace::config::Loaded, asked: &str) -> Result<String, Failure> {
    let run = named_run::of_project(loaded, asked)?;
    Ok(run.map_or_else(|| asked.to_owned(), |run| run.id))
}

fn latest_cache(
    loaded: &fastgate_workspace::config::Loaded,
    target: &str,
) -> Option<serde_json::Value> {
    let location = fastgate_store::locate().ok()?;
    if !location.path.is_dir() {
        return None;
    }
    let home = fastgate_store::Home::open(&location).ok()?;
    let project = runview::project_id(loaded).ok()?;
    let store = fastgate_cache::ordinary::Results::open_read_only(&home, &project).ok()?;
    let mut note = store.verdict_note(&loaded.root, target)?;
    fastgate_run::verdict_cache::DeferredPass::explain_stop(
        &store,
        &loaded.root,
        target,
        &mut note.why,
    );
    // The last decision still describes the run, but a later rule may settle its advice.
    // A request for a specific run uses its original report instead.
    loaded.project.fastignore.refresh_hints(&mut note.why);
    serde_json::to_value(note).ok()
}

/// The explanation of a lint, format or type-check unit: the last decision about its pass and, for
/// TypeScript, which program checks it. A change set also explains the current selection.
fn unit(
    loaded: &Loaded,
    name: &str,
    tool: fastgate_workspace::check::Tool,
    explanation: Option<explain::Target>,
) -> Result<Outcome, Failure> {
    let mut outcome = Outcome::new();
    let mut text = if tool.checks_typescript() {
        let mut chosen = crate::selection::checkers(&mut loaded.clone(), &[name.to_owned()])?;
        let checker = chosen.checkers.remove(name).unwrap_or_default();
        let text = format!("{name}: a TypeScript type check\nchecker: {checker}\n");
        outcome = outcome.field("checker", checker).diagnostics(chosen.notes);
        text
    } else {
        format!("{name}: a check with {}\n", tool.name())
    };
    if let Some(target) = &explanation {
        text.push_str(&describe(loaded, name, target));
    }
    let cache = latest_cache(loaded, name);
    match &cache {
        Some(cache) => describe_cache(loaded, &mut text, cache),
        None => text.push_str("cache: no run of it is recorded in this checkout\n"),
    }
    Ok(outcome
        .text(text)
        .field("target", name)
        .field("source", "current")
        .field("run_id", None::<String>)
        .field("explanation", explanation)
        .field("cache", cache))
}

fn describe(loaded: &Loaded, name: &str, target: &explain::Target) -> String {
    let state = if target.selection.selected {
        "selected"
    } else {
        "left out"
    };
    let mut text = format!("{name}: {state} ({})\n", target.selection.because);
    if let Some(execution) = &target.execution {
        let _ = writeln!(
            text,
            "execution: {}",
            execution["state"]
                .as_str()
                .or_else(|| execution["status"].as_str())
                .unwrap_or("unknown")
        );
    }
    if let Some(cache) = &target.cache {
        describe_cache(loaded, &mut text, cache);
    }
    let unwatched = target
        .cache
        .as_ref()
        .and_then(|cache| cache["unwatched"].as_array());
    if let Some(unwatched) = unwatched {
        let names: Vec<_> = unwatched
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let _ = writeln!(
            text,
            "  ignored folders and files that no change is looked for in: {}. If a test reads one, \
             name it in the check's `reads`",
            names.join(", ")
        );
    }
    for wait in &target.waits {
        if let Some(detail) = wait["last"]["detail"].as_str() {
            let _ = writeln!(text, "wait: {detail}");
        }
    }
    text
}

/// The last decision about a stored pass, and what changed since the one before, or since the last
/// one in another worktree when this checkout had none.
fn describe_cache(loaded: &Loaded, text: &mut String, cache: &serde_json::Value) {
    let _ = writeln!(
        text,
        "cache: {}",
        cache["why"].as_str().unwrap_or("unknown")
    );
    if let Some(origin) = cache["origin"].as_str() {
        let _ = writeln!(text, "  origin run {origin}");
    }
    if let Some(others) = cache["built_with"]
        .as_array()
        .filter(|others| !others.is_empty())
    {
        let names: Vec<_> = others
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let _ = writeln!(
            text,
            "  The last pass used a build with packages from {}.",
            names.join(", ")
        );
    }
    if let Some(count) = cache["protected_unwatched"].as_u64() {
        let entries = if count == 1 {
            "entry is"
        } else {
            "entries are"
        };
        let _ = writeln!(
            text,
            "  {count} protected ignored {entries} outside the pass key"
        );
    }
    let programs = cache["programs"].as_array().into_iter().flatten();
    for line in programs.filter_map(serde_json::Value::as_str) {
        let _ = writeln!(text, "  {}", line.escape_debug());
    }
    if let Some(detail) = cache.get("changed_ignored") {
        describe_ignored(text, detail);
    }
    if let Some(recipes) = cache["rerun_cause"]["recipes"].as_array() {
        describe_recipes(loaded, text, recipes);
    }
    if let Some(changed) = cache["changed"].as_array() {
        let names: Vec<String> = changed
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(|part| {
                if part == "environment" {
                    match cache.get("changed_environment") {
                        Some(serde_json::Value::Array(vars)) => {
                            let vars: Vec<_> =
                                vars.iter().filter_map(serde_json::Value::as_str).collect();
                            if vars.is_empty() {
                                "environment (unknown)".into()
                            } else {
                                format!("environment ({})", vars.join(", "))
                            }
                        }
                        Some(serde_json::Value::Null) => "environment (unknown)".into(),
                        _ => part.to_owned(),
                    }
                } else {
                    part.to_owned()
                }
            })
            .collect();
        if !names.is_empty() {
            let since = match cache["compared_with"].as_str() {
                Some(other) => {
                    // Control characters stay escaped; a Windows path keeps its single backslashes.
                    let shown = other.escape_debug().to_string().replace(r"\\", r"\");
                    format!("differs from the last run in {shown}")
                }
                None => "changed since the previous cache decision".to_owned(),
            };
            let _ = writeln!(text, "  {since}: {}", names.join(", "));
        }
    }
    describe_folders(text, cache);
}

/// The folders of the search path that changed, where the reason in the first line does not say it.
fn describe_folders(text: &mut String, cache: &serde_json::Value) {
    let Ok(folders) = ChangedFolders::deserialize(&cache["changed_search_path"]) else {
        return;
    };
    let mut changed = cache["changed"].as_array().into_iter().flatten();
    if !folders.is_empty() && cache["state"] == "fresh" && !changed.any(|part| part == "tools") {
        text.push_str(
            "  no known program changed, but PATH can affect commands inside the check\n",
        );
    }
    let why = cache["why"].as_str().unwrap_or_default();
    if let Some(words) = folders.words().filter(|words| !why.contains(words)) {
        let _ = writeln!(text, "  {words}");
    }
}

/// A stored comparison names modified outputs only. Added and removed files have a count.
fn describe_recipes(loaded: &Loaded, text: &mut String, recipes: &[serde_json::Value]) {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    for recipe in recipes {
        let Some(name) = recipe["recipe"].as_str() else {
            continue;
        };
        let modified = recipe["changed_count"].as_u64().unwrap_or_default();
        let other = recipe["added_or_removed"].as_u64().unwrap_or_default();
        if modified == 0 && other == 0 {
            continue;
        }
        let _ = writeln!(text, "  outputs of recipe {}:", name.escape_debug());
        let mut shown = 0;
        for path in recipe["changed"].as_array().into_iter().flatten() {
            if let Some(path) = path.as_str()
                && let Some(visible) = redactor.visible_ignored(Path::new(path))
            {
                let _ = writeln!(text, "    modified {}", visible.escape_debug());
                shown += 1;
            }
        }
        if modified > shown {
            let _ = writeln!(text, "    modified but not shown: {}", modified - shown);
        }
        if other > 0 {
            let _ = writeln!(text, "    added or removed: {other}");
        }
    }
}

fn describe_ignored(text: &mut String, detail: &serde_json::Value) {
    let Some(origin) = detail["origin"].as_str() else {
        return;
    };
    let _ = writeln!(
        text,
        "  ignored inputs since verified pass {}:",
        origin.escape_debug()
    );
    for entry in detail["paths"].as_array().into_iter().flatten() {
        if let (Some(change), Some(path)) = (entry["change"].as_str(), entry["path"].as_str()) {
            let _ = writeln!(
                text,
                "    {} {}",
                change.escape_debug(),
                path.escape_debug()
            );
        }
    }
    let at_least = if detail["partial"] == true {
        "at least "
    } else {
        ""
    };
    for (key, kind, change) in [
        ("removed", "ignored", "removed"),
        ("protected", "protected", "changed"),
    ] {
        if let Some(count) = detail[key].as_u64() {
            let files = if count == 1 { "file" } else { "files" };
            let _ = writeln!(text, "    {at_least}{count} {kind} {files} {change}");
        }
    }
    if detail["partial"] == true {
        text.push_str("    Some or all differing paths are unavailable or omitted.\n");
    }
}

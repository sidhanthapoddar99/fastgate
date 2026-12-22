//! A resource file as data: the commands that give what the database gave.

use super::HELPER_PATH;
use super::definition::Definition;
use crate::config::build::database::docker_size;
use crate::config::keys::database::{DbSection, HookDef, HookExpansion};
use fastgate_base::hook_args::HookArgs;
use std::collections::BTreeMap;

/// One command with its variables, and the comments that stand above it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Step {
    pub above: Vec<String>,
    pub run: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Copies {
    /// The copies of one kept server that live at once.
    AtMost(u32),
    /// The runner's copy and one for each worker, as many as the machine has room for.
    Batch { max: u32 },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Recipe {
    pub above: Vec<String>,
    pub inputs: (Vec<String>, Vec<String>),
    pub identity: Step,
    /// What the resource may use, where the machine set it.
    pub memory: Option<String>,
    pub prepare: Vec<Step>,
    pub release: Vec<Step>,
    /// How many copies there may be, with the comments above it.
    pub copies: Option<(Vec<String>, Copies)>,
    pub start: Vec<Step>,
    pub ready: Vec<Step>,
    pub stop: Vec<Step>,
}

/// The placeholders that the helper script fills.
const FILLED: [&str; 9] = [
    "url",
    "urls",
    "base-url",
    "schema",
    "database",
    "container",
    "root",
    "owner-pid",
    "owner-birth",
];
/// The variables that the helper script sets for every copy.
const SET: [&str; 7] = [
    "DATABASE_URL",
    "PGHOST",
    "PGPORT",
    "PGDATABASE",
    "PGUSER",
    "PGPASSWORD",
    "PGOPTIONS",
];
/// What each hook must know, because the broker started it from what its test's launch starts from.
const HOOK_ENV: [&str; 2] = [
    "# This hook no longer gets the variables of the target or of your shell.",
    "# Set each one it reads in this step's `env`.",
];
/// What a hook that ran in the project must know once it is a `stop` step.
const STOP_FOLDER: [&str; 2] = [
    "# This hook runs in a private copy of the files under `inputs`, and no longer in the project.",
    "# List each file it reads there. What it writes beside them is lost.",
];
/// The connections PostgreSQL keeps for its superuser when a server sets none.
const RESERVED: u32 = 3;

/// One kept server, and a copy of its template for each test.
pub(super) fn copies(db: &Definition, machine: Option<&DbSection>) -> Result<Recipe, String> {
    let max = connections(machine);
    let each = db.values.connections_per_case();
    // One more connection than a test may hold, for the copy's own setup.
    let room = max.saturating_sub(RESERVED) / (each + 1);
    if room == 0 {
        return Err(format!(
            "`database.{}`: a test may hold {each} connections, and the server allows {max}",
            db.name
        ));
    }
    let mut recipe = base(db, machine)?;
    recipe.prepare = built(db, machine)?;
    recipe.release = vec![verb(&["release"])];
    let comments = db.comments(&["connections-per-case"]);
    recipe.copies = Some((comments, Copies::AtMost(room)));
    let given = given(&db.values.env, &db.name)?;
    let limit = ("CONNECTIONS".to_owned(), each.to_string());
    recipe.start = match hook(db, "before-rename", &db.values.before_rename, &given)? {
        None => vec![copy("copy", &given, vec![limit])],
        Some(before) => vec![
            copy("clone", &[], vec![limit]),
            before,
            copy("open", &given, Vec::new()),
        ],
    };
    let made = recipe.start.last_mut().expect("a copy step");
    made.above.extend(db.comments(&["env"]));
    recipe
        .start
        .extend(hook(db, "after-copy", &db.values.after_copy, &given)?);
    recipe.ready = vec![verb(&["ready"])];
    if let Some(mut before) = hook(db, "before-drop", &db.values.before_drop, &given)? {
        before.above.extend(STOP_FOLDER.map(str::to_owned));
        // A transaction the test left prepared would hold its locks against the hook.
        recipe.stop = vec![verb(&["settle"]), before];
    }
    recipe.stop.push(verb(&["drop"]));
    Ok(recipe)
}

/// A server for the runner and one for each of its workers, all of them private to one run. The
/// broker started fewer workers where the machine had less room, so the file gives a range.
pub(super) fn pool(
    db: &Definition,
    machine: Option<&DbSection>,
    workers: u32,
    variable: &str,
) -> Result<Recipe, String> {
    let mut recipe = base(db, machine)?;
    if let Some(why) = db.values.worker_error(variable) {
        return Err(format!("`database.{}` {why}", db.name));
    }
    let max = workers.saturating_add(1);
    recipe.copies = Some((Vec::new(), Copies::Batch { max }));
    recipe.start = built(db, machine)?;
    // The broker sets a pool's `DATABASE_URL` itself, whatever `env` says.
    let mut env = db.values.env.clone();
    env.remove("DATABASE_URL");
    let given = given(&env, &db.name)?;
    // A pool's servers serve one test command, so the broker never applied the limit of a case.
    let mut made = copy("copy", &given, vec![("CREATEDB".into(), "workers".into())]);
    made.above = db.comments(&["connections-per-case", "env"]);
    recipe.start.push(made);
    let names = env.keys().map(String::as_str);
    let words: Vec<&str> = ["workers", variable].into_iter().chain(names).collect();
    recipe.ready = vec![verb(&words)];
    recipe.stop = vec![verb(&["release"])];
    Ok(recipe)
}

/// The limit that the machine set for its servers, in the form of a resource's `memory`. None where
/// it kept the default, which the helper keeps too.
pub(super) fn own_memory(machine: Option<&DbSection>) -> Result<Option<String>, String> {
    let default = DbSection::default().memory;
    let Some(own) = machine
        .map(|own| &own.memory)
        .filter(|own| **own != default)
    else {
        return Ok(None);
    };
    let (count, unit) = docker_size(own).map_err(|why| format!("`db.memory`: {why}"))?;
    Ok(Some(match unit {
        'g' => format!("{count}GiB"),
        'm' => format!("{count}MiB"),
        'k' => format!("{count}KiB"),
        _ => format!("{}KiB", count.div_ceil(1024)),
    }))
}

fn base(db: &Definition, machine: Option<&DbSection>) -> Result<Recipe, String> {
    let values = &db.values;
    let at = format!("`database.{}`", db.name);
    if values.shards.value != 1 {
        return Err(format!(
            "{at}: `shards` spreads copies over {} servers, and a resource keeps one; remove it first",
            values.shards.value
        ));
    }
    if values.inputs.value.is_empty() {
        return Err(format!(
            "{at} names no `inputs`; run `fastgate check` first"
        ));
    }
    let mut above = db.above.clone();
    above.extend(db.comments(&["description"]));
    let text = values.description.iter().flat_map(|text| text.lines());
    above.extend(text.map(|line| format!("# {line}").trim_end().to_owned()));
    let mut inputs = values.inputs.value.clone();
    inputs.push(HELPER_PATH.to_owned());
    let words = ["docker", "image", "inspect", "--format", "{{.Id}}"].map(str::to_owned);
    Ok(Recipe {
        above,
        inputs: (db.comments(&["inputs"]), inputs),
        identity: Step {
            above: db.comments(&["image"]),
            run: words
                .into_iter()
                .chain([values.image.value.clone()])
                .collect(),
            env: Vec::new(),
        },
        memory: own_memory(machine)?,
        ..Recipe::default()
    })
}

fn connections(machine: Option<&DbSection>) -> u32 {
    machine.map_or(DbSection::default().max_connections, |db| {
        db.max_connections
    })
}

/// The steps from nothing to a sealed template.
fn built(db: &Definition, machine: Option<&DbSection>) -> Result<Vec<Step>, String> {
    let values = &db.values;
    let mut server = verb(&["server"]);
    // The image as the identity command names it: the one place where the core fills a brace.
    server.run.push(IDENTITY.to_owned());
    let max = format!("max_connections={}", connections(machine));
    for setting in values.settings.iter().chain([&max]) {
        server.run.extend(["-c".to_owned(), setting.clone()]);
    }
    server.above = db.comments(&["settings", "initdb-args", "schemas", "shards"]);
    if own_memory(machine)?.is_none() {
        let memory = DbSection::default().memory;
        server.above.extend([
            format!("# This server may use {memory} of memory. The queue holds `container-memory` of the global"),
            "# config for it, 1GiB when unset. Set `memory` in this file, and both are that size.".into(),
        ]);
    }
    let mut env = vec![("SCHEMAS".to_owned(), values.schemas.value.join(" "))];
    if !values.initdb_args.is_empty() {
        env.push(("INITDB".into(), values.initdb_args.join(" ")));
    }
    if let Some(machine) = machine.filter(|own| **own != DbSection::default()) {
        server.above.push("# These limits come from [db] in the global config of the machine that converted this file.".into());
        env.push(("DATA".into(), machine.tmpfs.clone()));
        env.push(("IDLE".into(), (machine.idle_stop_minutes * 60).to_string()));
    }
    server.env = env;
    let mut build = verb(&["each"]);
    build.above = db.comments(&["build-template", "build-env"]);
    build.run.extend(pairs(&values.build_env, &db.name)?);
    build
        .run
        .extend(command(&values.build_template.value, &db.name)?);
    Ok(vec![server, build, verb(&["seal"])])
}

/// Stands for the core's own `{identity}`, which no text of a project can hold.
pub(super) const IDENTITY: &str = "\0identity";

fn verb(words: &[&str]) -> Step {
    let run = ["sh", HELPER_PATH].iter().chain(words);
    Step {
        run: run.map(|word| (*word).to_owned()).collect(),
        ..Step::default()
    }
}

fn copy(name: &str, given: &[String], env: Vec<(String, String)>) -> Step {
    let mut step = verb(&[name]);
    step.run.extend(given.iter().cloned());
    step.env = env;
    step
}

/// The variables that each test gets, as the helper's `NAME=text` words.
fn given(env: &BTreeMap<String, String>, name: &str) -> Result<Vec<String>, String> {
    let mut seen: Vec<String> = SET.iter().map(|own| (*own).to_owned()).collect();
    for key in env.keys() {
        let upper = key.to_ascii_uppercase();
        let why = if !fastgate_base::env::resource_output_name(key) {
            "is a name that a resource may not set"
        } else if !SET.contains(&key.as_str()) && seen.contains(&upper) {
            "differs only in case from another variable, and a resource sets each name once"
        } else {
            seen.push(upper);
            continue;
        };
        return Err(format!(
            "`database.{name}`, `{key}`: {why}; rename it first"
        ));
    }
    pairs(env, name)
}

fn pairs(env: &BTreeMap<String, String>, name: &str) -> Result<Vec<String>, String> {
    env.iter()
        .map(|(key, text)| {
            let text = filled(text).map_err(|why| format!("`database.{name}`, `{key}`: {why}"))?;
            Ok(format!("{key}={text}"))
        })
        .collect()
}

/// The helper takes `NAME=text` words before a program, so a program cannot look like one.
fn check_program(words: &[String], name: &str) -> Result<(), String> {
    match words.first().filter(|program| program.contains('=')) {
        Some(program) => Err(format!(
            "`database.{name}`: the program `{program}` reads as a variable; rename it first"
        )),
        None => Ok(()),
    }
}

/// A command whose words the broker took literally.
fn command(words: &[String], name: &str) -> Result<Vec<String>, String> {
    check_program(words, name)?;
    match words.iter().find(|word| placeholders(word) > 0) {
        Some(word) => Err(format!(
            "`database.{name}`: `{word}` is a literal word that a resource would fill in; reword it first"
        )),
        None => Ok(words.to_vec()),
    }
}

fn hook(
    db: &Definition,
    key: &str,
    hook: &Option<HookDef>,
    given: &[String],
) -> Result<Option<Step>, String> {
    let Some(hook) = hook else { return Ok(None) };
    let mut step = verb(&["with"]);
    step.above = db.comments(&[key]);
    step.above.extend(HOOK_ENV.map(str::to_owned));
    step.run.extend(given.iter().cloned());
    let words = &hook.command.value;
    let at = format!("{}.{key}", db.name);
    match hook.expand {
        None => step.run.extend(command(words, &at)?),
        Some(expand) => {
            check_program(words, &at)?;
            // The same grammar as the broker's, with each name standing for its own placeholder.
            let names = HookArgs {
                database: "{database}",
                schema: "{schema}",
                owner_pid: "{owner-pid}",
                owner_birth: "{owner-birth}",
            };
            let intended = words
                .iter()
                .map(|word| hook_placeholders(word))
                .sum::<usize>();
            let words = names
                .expand(words)
                .map_err(|why| format!("`database.{at}`: {why}"))?;
            if words.iter().map(|word| placeholders(word)).sum::<usize>() != intended {
                return Err(format!(
                    "`database.{at}` holds a literal brace that a resource would fill in; reword it first"
                ));
            }
            step.run.extend(words);
            if expand == HookExpansion::Schema {
                step.env.push(("EACH".into(), "1".into()));
            }
        }
    }
    let cases = &hook.cases.value;
    if let Some(glob) = cases
        .iter()
        .find(|glob| glob.contains(['{', '\\', ' ', '\t', '\n']))
    {
        return Err(format!(
            "`database.{at}`: the helper cannot match the case glob `{glob}`; write it with `*`, `?` and `[...]` only"
        ));
    }
    if !cases.is_empty() {
        step.env.push(("CASES".into(), cases.join(" ")));
    }
    Ok(Some(step))
}

/// How many placeholders of a hook's argument the broker fills.
fn hook_placeholders(word: &str) -> usize {
    let plain = word.replace("{{", "");
    ["{database}", "{schema}", "{owner-pid}", "{owner-birth}"]
        .iter()
        .map(|name| plain.matches(name).count())
        .sum()
}

/// A value of `env` in the helper's grammar, which has the same placeholders and no escape.
fn filled(text: &str) -> Result<String, String> {
    let intended = placeholders(&text.replace("{{", "\0"));
    let plain = text.replace("{{", "{");
    match placeholders(&plain) == intended {
        true => Ok(plain),
        false => Err(format!(
            "`{text}` holds a literal brace that a resource would fill in; reword it first"
        )),
    }
}

/// How many placeholders the helper would fill in `text`.
fn placeholders(text: &str) -> usize {
    let named = text
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}'));
    named
        .filter(|(name, _)| {
            let (kind, index) = name.split_once(':').unwrap_or((name, "0"));
            FILLED.contains(&kind) && index.bytes().all(|b| b.is_ascii_digit())
        })
        .count()
}

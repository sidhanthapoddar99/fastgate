//! `[database.<name>]`: a service that calls the skill's script. Tables that hold the same data
//! become one service, and their tests give its address the names that they know.

use super::names::service as named;
use super::{SCRIPT, SCRIPT_PATH, SERVICE, file, pg};
use crate::config::de::Sourced;
use crate::config::form::yaml::{Item, Map, Yaml, commands};
use crate::config::migrate::form::databases::{DatabaseDef, HookDef};
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::groups::{Served, Waits};
use crate::config::migrate::form::note::NoteKind;
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

/// The connections of an old server when the home file named no other number.
const MOST: u32 = 400;
/// The connections of a server beside the ones of the tests.
const SPARE: u32 = 20;
/// The connections that PostgreSQL keeps for itself when nobody says how many.
const RESERVED: u32 = 3;

type Table<'a> = (&'a String, &'a Sourced<DatabaseDef>);

pub(super) fn write(draft: &mut Draft<'_>, waits: &mut Waits) {
    let mut sets: Vec<Vec<Table<'_>>> = Vec::new();
    for table in &draft.old.databases.tables {
        match sets
            .iter_mut()
            .find(|set| same_data(&set[0].1.value, &table.1.value))
        {
            Some(set) => set.push(table),
            None => sets.push(vec![table]),
        }
    }
    let mut services = Map::open();
    for set in &sets {
        let (name, first) = set[0];
        let service = service(draft, set);
        let comment = draft.comments.take(&first.source).all_above();
        services.put_with(name, service, comment);
        for table in set {
            let served = served(draft, name, set, *table);
            waits.databases.insert(table.0.clone(), served);
        }
        if set.len() > 1 {
            merged(draft, set);
        }
    }
    if !services.is_empty() {
        draft.page(
            ".fastgate/resources/database.yaml",
            Vec::new(),
            file(services),
        );
        draft
            .plain
            .insert(SCRIPT_PATH.to_owned(), SCRIPT.to_owned());
    }
}

/// Whether two tables differ only in what their tests get.
fn same_data(one: &DatabaseDef, other: &DatabaseDef) -> bool {
    let hooks = |def: &DatabaseDef| {
        [&def.before_rename, &def.after_copy, &def.before_drop].map(Option::is_some)
    };
    one.image.value == other.image.value
        && one.settings == other.settings
        && one.initdb_args == other.initdb_args
        && one.schemas.value == other.schemas.value
        && one.inputs.value == other.inputs.value
        && one.build_template.value == other.build_template.value
        && one.build_env == other.build_env
        && hooks(one) == [false; 3]
        && hooks(other) == [false; 3]
}

fn merged(draft: &mut Draft<'_>, set: &[Table<'_>]) {
    let (name, _) = set[0];
    for (other, def) in &set[1..] {
        let text = format!(
            "`{other}` held the same data as `{name}`, so both are `database.{name}` now; the \
             tests give its address their own names under `env`"
        );
        draft.note(NoteKind::Changed, &def.source, text);
    }
}

/// How many tests can hold a copy at once, by the old limit of the server.
fn room(def: &DatabaseDef) -> u32 {
    ((MOST - RESERVED) / (def.connections_per_case() + 1)).max(1)
}

fn service(draft: &mut Draft<'_>, set: &[Table<'_>]) -> Map {
    let (name, table) = set[0];
    let def = &table.value;
    let mut map = Map::open();
    let mut request = Map::default();
    request.put("DB_PORT", "port");
    request.put("DB_NAME", "name");
    map.put("request", request);
    let env = env(draft, set);
    map.put("env", env);
    let mut export = vec!["DATABASE_URL".to_owned(), "ADMIN_URL".to_owned()];
    if set
        .iter()
        .any(|(_, table)| table.value.env.values().any(|text| names_server(text)))
    {
        export.push("DB_NAME".to_owned());
    }
    map.put("export", export);
    let reads = inputs(draft, name, def);
    draft.put(&mut map, "reads", reads, &["database", name, "inputs"]);
    map.put("run", run(def, connections(set)));
    map.put("ready", pg(&["ready"]));
    let refresh = refresh(draft, name, def);
    map.put("refresh", refresh);
    let most = set
        .iter()
        .map(|(_, table)| room(&table.value))
        .max()
        .unwrap_or(1);
    draft.put(
        &mut map,
        "at-once",
        most,
        &["database", name, "connections-per-case"],
    );
    map.put("cleanup", pg(&["remove"]));
    if def.shards.value != 1 {
        let text = "goes: one service is one server. A second service spreads the tests over two";
        draft.note_at(NoteKind::ByHand, &["database", name, "shards"], text);
    }
    map.sort(&SERVICE);
    map
}

fn names_server(text: &str) -> bool {
    text.contains("{database}") || text.contains("{container}")
}

/// `max_connections` of the server: enough for each kind of test at its own limit.
fn connections(set: &[Table<'_>]) -> u32 {
    let kinds: BTreeSet<u32> = set
        .iter()
        .map(|(_, t)| t.value.connections_per_case())
        .collect();
    let most = |each: &u32| {
        let of = set
            .iter()
            .filter(|(_, t)| t.value.connections_per_case() == *each);
        of.map(|(_, t)| room(&t.value) * each).max().unwrap_or(0)
    };
    kinds.iter().map(most).sum::<u32>() + SPARE
}

fn inputs(draft: &mut Draft<'_>, name: &str, def: &DatabaseDef) -> Yaml {
    let node = draft.old.tree.at(&["database", name, "inputs"]);
    match node {
        Some(node) => draft.value(node),
        None => def.inputs.value.clone().into(),
    }
}

/// Variables of the script and of the commands that fill the database.
fn env(draft: &mut Draft<'_>, set: &[Table<'_>]) -> Map {
    let (name, table) = set[0];
    let def = &table.value;
    let mut env = Map::lines();
    env.put(
        "DATABASE_URL",
        "postgres://postgres:test@127.0.0.1:{DB_PORT}/app",
    );
    env.put("ADMIN_URL", "{DATABASE_URL}");
    let each = set
        .iter()
        .map(|(_, table)| table.value.connections_per_case())
        .max();
    env.put("PG_COPY_CONNECTIONS", each.unwrap_or_default().to_string());
    draft.put(
        &mut env,
        "PG_IMAGE",
        &def.image,
        &["database", name, "image"],
    );
    if !def.initdb_args.is_empty() {
        let words = def.initdb_args.join(" ");
        draft.put(
            &mut env,
            "POSTGRES_INITDB_ARGS",
            words,
            &["database", name, "initdb-args"],
        );
    }
    let schemas = &def.schemas.value;
    for (key, value) in &def.build_env {
        // With several schemas the command of each one gets its own values.
        if schemas.len() == 1 || !by_schema(value) {
            let value = named(value, schemas, 0);
            if key != "DATABASE_URL" || value != "{DATABASE_URL}" {
                draft.put(&mut env, key, value, &["database", name, "build-env", key]);
            }
        }
    }
    if schemas.len() == 1 && asks_old_name(draft, def) {
        env.put("FASTGATE_DB_URL", named("{url}", schemas, 0));
    }
    // `pg.sh` reads the server's own address, and the command of a schema gets the schema's.
    if let Some(field) = env
        .fields
        .iter_mut()
        .find(|field| field.key == "DATABASE_URL")
    {
        field.value = "postgres://postgres:test@127.0.0.1:{DB_PORT}/app".into();
    }
    env
}

fn by_schema(text: &str) -> bool {
    text.contains("{url}") || text.contains("{schema}")
}

/// Whether the script that fills the database reads the variable that fastgate set for it.
fn asks_old_name(draft: &Draft<'_>, def: &DatabaseDef) -> bool {
    def.build_template.value.iter().any(|word| {
        let known = draft.old.paths.iter().any(|path| path == word);
        let text = std::fs::read_to_string(draft.old.root.join(word));
        known && text.is_ok_and(|text| text.contains("FASTGATE_DB_URL"))
    })
}

fn run(def: &DatabaseDef, connections: u32) -> Yaml {
    let most = format!("max_connections={connections}");
    let start = ["start", &most].into_iter().map(str::to_owned);
    let start: Vec<String> = start.chain(def.settings.iter().cloned()).collect();
    let mut lines = vec![pg(&refs(&start))];
    let schemas = &def.schemas.value;
    for (at, schema) in schemas.iter().enumerate() {
        lines.push(pg(&["schema", schema]));
        let set = |key: &str, value| format!("{key}={}", named(value, schemas, at));
        let own = def.build_env.iter();
        let own = own.filter(|(_, value)| schemas.len() > 1 && by_schema(value));
        // The command stands here by its name, so that fastgate can see what it starts.
        let mut words = vec!["env".to_owned(), set("DATABASE_URL", "{url}")];
        words.extend(own.map(|(key, value)| set(key, value)));
        let command = def.build_template.value.iter();
        words.extend(command.map(|word| named(word, schemas, at)));
        lines.push(Yaml::Words(words));
    }
    lines.push(pg(&["seed"]));
    commands(lines)
}

fn refs(words: &[String]) -> Vec<&str> {
    words.iter().map(String::as_str).collect()
}

/// A copy for a test. A command of the project around it works on one copy, so then each call
/// makes one.
fn refresh(draft: &mut Draft<'_>, name: &str, def: &DatabaseDef) -> Map {
    let mut run = vec![Item::from(pg(&["copy"]))];
    let mut cleanup = vec![Item::from(pg(&["drop"]))];
    let mut hooks = false;
    for (key, hook) in [
        ("before-rename", &def.before_rename),
        ("after-copy", &def.after_copy),
    ] {
        if let Some(hook) = hook {
            run.push(command(draft, name, key, (hook, def)));
            hooks = true;
        }
    }
    if let Some(hook) = &def.before_drop {
        cleanup.insert(0, command(draft, name, "before-drop", (hook, def)));
        hooks = true;
    }
    let mut map = Map::lines();
    map.put("run", run);
    if !hooks {
        map.put("several", true);
    }
    map.put("cleanup", cleanup);
    map
}

fn command(
    draft: &mut Draft<'_>,
    name: &str,
    key: &str,
    (hook, def): (&HookDef, &DatabaseDef),
) -> Item {
    let schemas = &def.schemas.value;
    let words = hook.command.value.iter().map(|word| match hook.expand {
        Some(_) => named(word, schemas, 0),
        None => crate::config::migrate::form::braces::word(word),
    });
    let words = words.collect();
    let text = "this command runs in the service now. It gets `DATABASE_URL` of the copy and the \
                service's `env`, no `FASTGATE_DB_*` and nothing of the test: not its case, its \
                process or its variables. A copy keeps the names of its schemas; its database has \
                a name of its own. Check what it needs";
    draft.note_at(NoteKind::ByHand, &["database", name, key], text);
    if !hook.cases.value.is_empty() {
        let text = "goes: a service does not know the test. Put these tests into a group of their \
                    own, with a service of their own";
        draft.note_at(NoteKind::ByHand, &["database", name, key, "cases"], text);
    }
    Item {
        value: Yaml::Words(words),
        comment: draft.comment(&["database", name, key]).all_above(),
    }
}

/// What the tests of one table say about the service.
fn served(
    draft: &mut Draft<'_>,
    service: &str,
    set: &[Table<'_>],
    (name, table): Table<'_>,
) -> Served {
    let def = &table.value;
    let schemas = &def.schemas.value;
    let most = set.iter().map(|(_, table)| room(&table.value)).max();
    let mut env = Vec::new();
    for (key, value) in &def.env {
        if names_server(value) {
            let text = format!(
                "`{key}` held the name of the test's own database, and `{{DB_NAME}}` is the name \
                 of the server, the same for every test. When it names a folder, let the test make \
                 one, or write `request: {{ {key}: folder }}`"
            );
            draft.note_at(NoteKind::ByHand, &["database", name, "env", key], text);
        }
        let value = named(value, schemas, 0);
        if key != "DATABASE_URL" || value != "{DATABASE_URL}" {
            env.push((key.clone(), value));
        }
    }
    Served {
        service: format!("database.{service}"),
        env,
        at_once: Some(room(def)).filter(|own| Some(*own) != most),
        fresh: true,
    }
}

//! Conversions of whole projects, as texts.

use super::super::layout::{New, Old, Role};
use super::{HELPER, HELPER_PATH, Project, convert};
use crate::config::keys::database::DbSection;
use std::path::Path;

const DATABASE: &str = r#"# What this project checks.

[general]
min-version = "0.4.2"

# Orders and their search index.
[database.orders]
image = "postgres:19.0-alpine"  # the one production runs
settings = ["max_prepared_transactions=4"]
schemas = ["app_a", "app_b"]
inputs = [
    "migrations/*.sql",  # every migration
    "seed file.sql",
]
build-template = ["sh", "migrate.sh"]
# One pool of the server's size.
connections-per-case = 32
env = { APP_URLS = "{urls}", SHAPE = "{{x}" }
description = "The orders database"

[lint]
"#;

const BOUNDARY: &str = r#"paths = ["**"]
resources = ["mail"]

[target.files]
runner = "command"
# Needs the orders tables.
database = "orders"
command = ["sh", "case.sh"]
"#;

fn converted(files: &[(&str, &str)], db: Option<&DbSection>) -> Result<Vec<New>, String> {
    let old = |(path, text): &(&str, &str)| Old {
        path: path.into(),
        role: match *path {
            "fastgate.toml" => Role::Main,
            path if path.starts_with(".fastgate/boundaries/") => Role::Settings,
            _ => Role::Include,
        },
        text: (*text).to_owned(),
    };
    let files: Vec<Old> = files.iter().map(old).collect();
    let taken = |name: &str| (name == "mail").then(|| "mail.yaml".to_owned());
    convert(&files, &Project { db, taken: &taken })
}

fn text<'a>(new: &'a [New], path: &str) -> &'a str {
    let file = new.iter().find(|file| file.path == Path::new(path));
    let file = file.unwrap_or_else(|| panic!("no {path} in {new:#?}"));
    file.text.as_deref().expect("a text")
}

fn project(database: &str, boundary: &str) -> Result<Vec<New>, String> {
    let files = [
        ("fastgate.toml", database),
        (".fastgate/boundaries/all.toml", boundary),
    ];
    converted(&files, None)
}

#[test]
fn a_database_becomes_a_file_of_commands_and_every_comment_stays() {
    let new = project(DATABASE, BOUNDARY).unwrap();
    assert_eq!(
        text(&new, "fastgate.toml"),
        "# What this project checks.\n\n[general]\nmin-version = \"0.5.0\"\n\n[lint]\n"
    );
    assert_eq!(
        text(&new, ".fastgate/boundaries/all.toml"),
        BOUNDARY.replace(
            "database = \"orders\"",
            "resources = [\"mail\", \"orders\"]"
        )
    );
    assert_eq!(text(&new, HELPER_PATH), HELPER);
    assert_eq!(
        text(&new, ".fastgate/resources/orders.yaml"),
        r#"# Orders and their search index.
# The orders database
# every migration
inputs:
  - "migrations/*.sql"
  - "seed file.sql"
  - .fastgate/resources/scripts/postgres.sh
# the one production runs
identity:
  run: [docker, image, inspect, "--format", "{{{{.Id}}}}", "postgres:19.0-alpine"]

prepare:
  # This server may use 3g of memory. The queue holds `container-memory` of the global
  # config for it, 1GiB when unset. Set `memory` in this file, and both are that size.
  - run: [sh, .fastgate/resources/scripts/postgres.sh, server, "{identity}", "-c", "max_prepared_transactions=4", "-c", "max_connections=400"]
    env: { SCHEMAS: "app_a app_b" }
  - run: [sh, .fastgate/resources/scripts/postgres.sh, each, sh, migrate.sh]
  - run: [sh, .fastgate/resources/scripts/postgres.sh, seal]
release:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, release]

# One pool of the server's size.
max-copies: 12
start:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, copy, "APP_URLS={{urls}}", "SHAPE={{x}}"]
    env: { CONNECTIONS: "32" }
ready:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, ready]
stop:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, drop]
"#
    );
}

#[test]
fn hooks_become_steps_around_the_clone() {
    let hooks = r#"
[database.orders.before-rename]
expand = "schema"
command = ["sh", "plan.sh", "{schema}", "{{schema}"]
cases = ["ws::*", "http::get"]

# Fill the bucket.
[database.orders.after-copy]
command = ["sh", "fill.sh", "{ keep }"]

[database.orders.before-drop]
expand = "copy"
command = ["sh", "clean.sh", "{database}/{owner-pid}"]
"#;
    let refused = project(&format!("{DATABASE}{hooks}"), BOUNDARY).unwrap_err();
    assert!(refused.contains("holds a literal brace"), "{refused}");

    let hooks = hooks.replace(", \"{{schema}\"", "");
    let new = project(&format!("{DATABASE}{hooks}"), BOUNDARY).unwrap();
    let file = text(&new, ".fastgate/resources/orders.yaml");
    let start = &file[file.find("start:").unwrap()..];
    assert_eq!(
        start,
        r#"start:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, clone]
    env: { CONNECTIONS: "32" }
  # This hook no longer gets the variables of the target or of your shell.
  # Set each one it reads in this step's `env`.
  - run: [sh, .fastgate/resources/scripts/postgres.sh, with, "APP_URLS={{urls}}", "SHAPE={{x}}", sh, plan.sh, "{{schema}}"]
    env: { EACH: "1", CASES: "ws::* http::get" }
  - run: [sh, .fastgate/resources/scripts/postgres.sh, open, "APP_URLS={{urls}}", "SHAPE={{x}}"]
  # Fill the bucket.
  # This hook no longer gets the variables of the target or of your shell.
  # Set each one it reads in this step's `env`.
  - run: [sh, .fastgate/resources/scripts/postgres.sh, with, "APP_URLS={{urls}}", "SHAPE={{x}}", sh, fill.sh, "{{ keep }}"]
ready:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, ready]
stop:
  - run: [sh, .fastgate/resources/scripts/postgres.sh, settle]
  # This hook no longer gets the variables of the target or of your shell.
  # Set each one it reads in this step's `env`.
  # This hook runs in a private copy of the files under `inputs`, and no longer in the project.
  # List each file it reads there. What it writes beside them is lost.
  - run: [sh, .fastgate/resources/scripts/postgres.sh, with, "APP_URLS={{urls}}", "SHAPE={{x}}", sh, clean.sh, "{{database}}/{{owner-pid}}"]
  - run: [sh, .fastgate/resources/scripts/postgres.sh, drop]
"#
    );
}

const POOL: &str = "paths = [\"**\"]\n\n[target.py]\nrunner = \"pytest\"\ndatabase = \"orders\"\n\
                # One URL per worker.\nworker-urls-env = \"WORKER_URLS\"\nthreads = 2\n";

#[test]
fn a_worker_pool_becomes_a_batch_of_private_servers() {
    let new = project(DATABASE, POOL).unwrap();
    assert_eq!(
        text(&new, ".fastgate/boundaries/all.toml"),
        "paths = [\"**\"]\n\n[target.py]\nrunner = \"pytest\"\n# One URL per worker.\n\
         resources = [\"orders-workers-2\"]\nthreads = 2\n"
    );
    // The broker starts fewer workers where the machine has less room, and so does a range.
    let main = text(&new, "fastgate.toml");
    assert!(main.contains("min-version = \"0.5.1\""), "{main}");
    let file = text(&new, ".fastgate/resources/orders-workers-2.yaml");
    let copies = &file[file.find("copies:").unwrap()..];
    assert!(
        copies.starts_with("copies: { min: 2, max: 3 }\nstart:\n"),
        "{copies}"
    );
    assert!(!file.contains("prepare:"), "{file}");
    assert!(
        copies.contains("workers, WORKER_URLS, APP_URLS, SHAPE]"),
        "{copies}"
    );
    // The broker gave each worker its whole server, whatever a case of the database may hold.
    assert!(copies.contains("env: { CREATEDB: workers }"), "{copies}");
    assert!(copies.ends_with("postgres.sh, release]\n"), "{copies}");
    let none = |file: &New| file.path != Path::new(".fastgate/resources/orders.yaml");
    assert!(new.iter().all(none), "no test uses a copy of its own");

    // The broker sets a pool's own address whatever `env` says.
    let own = DATABASE.replace("env = {", "env = { DATABASE_URL = \"{base-url}\",");
    let new = project(&own, POOL).unwrap();
    assert_eq!(
        text(&new, ".fastgate/resources/orders-workers-2.yaml"),
        file
    );

    let unsized_pool = POOL.replace("threads = 2\n", "");
    let inherited = unsized_pool.replacen('\n', "\nthreads = 4\n", 1);
    let new = project(DATABASE, &inherited).unwrap();
    text(&new, ".fastgate/resources/orders-workers-4.yaml");
    let boundary = text(&new, ".fastgate/boundaries/all.toml");
    assert_eq!(boundary.matches("threads =").count(), 1, "{boundary}");
    assert!(boundary.contains("\nthreads = 4\n"), "{boundary}");

    // The target's own arguments and comments stay.
    let own = POOL.replace(
        "threads = 2\n",
        "threads = 2 # Two are enough.\nargs = [\"-q\"] # Quiet.\n",
    );
    let new = project(DATABASE, &own).unwrap();
    let boundary = text(&new, ".fastgate/boundaries/all.toml");
    let kept = "threads = 2 # Two are enough.\nargs = [\"-q\"] # Quiet.\n";
    assert!(boundary.ends_with(kept), "{boundary}");
}

#[test]
fn a_worker_pool_that_the_config_check_refuses_is_refused() {
    let own = DATABASE.replace("env = {", "env = { WORKER_URLS = \"{urls}\",");
    let refused = project(&own, POOL).unwrap_err();
    assert!(refused.contains("already appears"), "{refused}");
    let own = DATABASE.replace("env = {", "env = { PGUSER = \"{database}\",");
    let refused = project(&own, POOL).unwrap_err();
    assert!(refused.contains("libpq defaults"), "{refused}");
    for hook in ["before-rename", "after-copy", "before-drop"] {
        let hooked = format!("{DATABASE}\n[database.orders.{hook}]\ncommand = [\"true\"]\n");
        let refused = project(&hooked, POOL).unwrap_err();
        assert!(refused.contains("no per-case hooks"), "{refused}");
    }
    let refused = project(DATABASE, &POOL.replace("threads = 2", "threads = 0")).unwrap_err();
    assert!(refused.contains("is no number of threads"), "{refused}");
}

/// Without a number the target gets as many servers as the broker would give it.
#[test]
fn a_worker_pool_without_a_number_gets_the_most_servers_of_the_broker() {
    for (word, most) in [
        ("", 15),
        ("parallel = true\n", 15),
        ("parallel = false\n", 1),
    ] {
        let new = project(DATABASE, &POOL.replace("threads = 2\n", word)).unwrap();
        let file = text(
            &new,
            &format!(".fastgate/resources/orders-workers-{most}.yaml"),
        );
        let copies = format!("copies: {{ min: 2, max: {} }}\n", most + 1);
        assert!(file.contains(&copies), "{file}");
    }
}

#[test]
fn a_machines_own_limits_come_along_with_a_note() {
    let db = DbSection {
        memory: "1g".into(),
        max_connections: 100,
        ..DbSection::default()
    };
    let files = [("fastgate.toml", DATABASE)];
    let new = converted(&files, Some(&db)).unwrap();
    let file = text(&new, ".fastgate/resources/orders.yaml");
    assert!(
        file.contains("app_b\", DATA: \"2g\", IDLE: \"1800\""),
        "{file}"
    );
    assert!(file.contains("\nmemory: 1GiB\n"), "{file}");
    assert!(!file.contains("MEMORY"), "{file}");
    assert!(!file.contains("container-memory"), "{file}");
    let main = text(&new, "fastgate.toml");
    assert!(main.contains("min-version = \"0.5.2\""), "{main}");
    assert!(
        file.contains("come from [db] in the global config"),
        "{file}"
    );
    assert!(file.contains("\nmax-copies: 2\n"), "{file}");
}

/// The limit goes into the file only where the machine set one, in the units that a resource reads.
#[test]
fn a_machines_memory_limit_is_written_in_the_units_of_a_resource() {
    for (own, written) in [
        ("3g", None),
        ("768m", Some("768MiB")),
        ("524288k", Some("524288KiB")),
        ("1073741824b", Some("1048576KiB")),
        ("512b", Some("1KiB")),
        ("2000b", Some("2KiB")),
        ("0512m", Some("512MiB")),
    ] {
        let db = DbSection {
            memory: own.into(),
            max_connections: 100,
            ..DbSection::default()
        };
        let new = converted(&[("fastgate.toml", DATABASE)], Some(&db)).unwrap();
        let file = text(&new, ".fastgate/resources/orders.yaml");
        let line = file.lines().find_map(|line| line.strip_prefix("memory: "));
        assert_eq!(line, written, "{own}: {file}");
        let since = if written.is_some() { "0.5.2" } else { "0.5.0" };
        assert!(text(&new, "fastgate.toml").contains(since), "{own}");
    }
}

/// No size may turn into another one. Docker reads `2048M` as 2 GiB, and a config with it never loads.
#[test]
fn a_memory_limit_that_no_config_may_hold_is_refused() {
    for own in ["2048M", "1G", "1gb", "00g", "bogus", "g", ""] {
        let db = DbSection {
            memory: own.into(),
            ..DbSection::default()
        };
        let refused = converted(&[("fastgate.toml", DATABASE)], Some(&db)).unwrap_err();
        assert!(
            refused.contains(&format!("`{own}` is not a size")),
            "{refused}"
        );
    }
}

#[test]
fn what_a_resource_cannot_say_is_refused_with_its_reason() {
    let with = |old: &str, new: &str| DATABASE.replace(old, new);
    let connections = "connections-per-case = 32";
    for (text, why) in [
        (with(connections, "shards = 2"), "`shards` spreads"),
        (
            with(connections, "connections-per-case = 400"),
            "the server allows 400",
        ),
        (with("\"migrate.sh\"]", "\"{url}\"]"), "literal word"),
        (
            with("\"sh\", \"migrate.sh\"", "\"A=1\""),
            "reads as a variable",
        ),
        (with("{urls}", "{{urls}"), "holds a literal brace"),
        (
            with("[database.orders]", "[database.mail]"),
            "is there already",
        ),
        (with("image =", "imagge ="), "does not load as it is"),
    ] {
        let refused = converted(&[("fastgate.toml", &text)], None).unwrap_err();
        assert!(refused.contains(why), "{why}: {refused}");
    }
    for expand in ["", "expand = \"copy\"\n"] {
        let hook =
            format!("{DATABASE}\n[database.orders.after-copy]\n{expand}command = [\"A=1\"]\n");
        let refused = project(&hook, BOUNDARY).unwrap_err();
        assert!(refused.contains("reads as a variable"), "{refused}");
    }
    for (name, why) in [
        ("FASTGATE_X", "FASTGATE_X"),
        ("database_url", "differs only in case"),
    ] {
        let own = with("env = {", &format!("env = {{ {name} = \"x\","));
        let refused = project(&own, BOUNDARY).unwrap_err();
        assert!(refused.contains(why), "{refused}");
    }
    let twice = [("fastgate.toml", DATABASE), ("more.toml", DATABASE)];
    let refused = converted(&twice, None).unwrap_err();
    assert!(refused.contains("defined in two files"), "{refused}");
    let shared = BOUNDARY.replace("resources = [\"mail\"]", "database = \"orders\"");
    let refused = project(DATABASE, &shared).unwrap_err();
    assert!(refused.contains("every target of a boundary"), "{refused}");
    let globs = "\n[database.orders.after-copy]\ncommand = [\"true\"]\ncases = [\"{a,b}::*\"]\n";
    let refused = project(&format!("{DATABASE}{globs}"), BOUNDARY).unwrap_err();
    assert!(refused.contains("case glob"), "{refused}");
}

#[test]
fn a_project_without_a_database_stays_as_it_is() {
    let plain = "paths = [\"**\"]\n\n[target.a]\nrunner = \"command\"\ncommand = [\"true\"]\n";
    assert_eq!(project("[general]\n", plain).unwrap(), Vec::new());
}

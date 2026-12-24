//! A `[database.<name>]` table and the global `[db]` section, resolved into what the broker runs.

use crate::frame::spec::Failure;
use fastgate_db::server::Spec;
use fastgate_db::{Database, Hook, template};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_run::verdict_cache::ask_managers;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::database::{DatabaseDef, HookDef};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

/// The database `name` of the loaded project.
pub(super) fn database(loaded: &Loaded, name: &str) -> Result<Database, Failure> {
    let Some(def) = loaded.project.database.get(name) else {
        let known: Vec<&str> = loaded.project.database.keys().map(String::as_str).collect();
        let d = Diagnostic::error(
            &code::UNKNOWN_DATABASE,
            format!("`{name}` is not a database of {}", loaded.file.display()),
        )
        .note(if known.is_empty() {
            "the project defines no [database.<name>]".to_owned()
        } else {
            format!("databases: {}", known.join(", "))
        });
        return Err(d.into());
    };
    // The loader checked every value of the table: names, ranges, globs and commands.
    let def: &DatabaseDef = &def.value;
    let global = loaded.global_db();
    let mut db = Database {
        project_id: crate::runview::project_id(loaded)?.as_str().to_owned(),
        name: name.to_owned(),
        project_root: loaded.root.clone(),
        server: Spec {
            image: def.image.value.clone(),
            initdb_args: def.initdb_args.clone(),
            settings: def.settings.clone(),
            container_named: names_container(def),
            shards: def.shards.value,
            max_connections: global.max_connections,
            memory: global.memory,
            tmpfs: global.tmpfs,
        },
        schemas: def.schemas.value.clone(),
        inputs: def.inputs.value.clone(),
        build: def.build_template.value.clone(),
        build_env: def.build_env.clone(),
        build_program: None,
        env: def.env.clone(),
        connections_per_case: def.connections_per_case(),
        before_rename: def.before_rename.as_ref().map(hook),
        after_copy: def.after_copy.as_ref().map(hook),
        before_drop: def.before_drop.as_ref().map(hook),
        idle_stop: std::time::Duration::from_secs(u64::from(global.idle_stop_minutes) * 60),
    };
    db.build_program = build_program(&db);
    Ok(db)
}

/// The file the template build of `db` starts: the one its search path finds from the project
/// root, or the one a version manager there starts in its place, asked with the variables the
/// build gets. `None` when nothing is found, the manager cannot say, or the build's `PATH`
/// depends on its server.
fn build_program(db: &Database) -> Option<PathBuf> {
    let name = db.build.first()?;
    let env = template::known_build_env(db);
    let search = match env.get("PATH") {
        Some(Some(search)) => OsString::from(search),
        Some(None) => return None,
        None => OsString::new(),
    };
    let known: BTreeMap<String, String> = env
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect();
    let root = &db.project_root;
    fastgate_cache::declared::program(root, &search, name, &ask_managers(root, &known))
        .ok()
        .flatten()
}

/// Whether a value of the table or a word of its commands names the server's container.
fn names_container(def: &DatabaseDef) -> bool {
    let hooks = [&def.before_rename, &def.after_copy, &def.before_drop];
    let words = hooks.into_iter().flatten().flat_map(|h| &h.command.value);
    (def.env.values().chain(def.build_env.values()))
        .chain(&def.build_template.value)
        .chain(words)
        .any(|text| text.contains("{container}"))
}

fn hook(h: &HookDef) -> Hook {
    use fastgate_db::spec::Expansion;
    use fastgate_workspace::config::database::HookExpansion;
    Hook {
        expand: match h.expand {
            None => Expansion::Literal,
            Some(HookExpansion::Copy) => Expansion::Copy,
            Some(HookExpansion::Schema) => Expansion::Schema,
        },
        command: h.command.value.clone(),
        cases: h.cases.value.clone(),
    }
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod tests;

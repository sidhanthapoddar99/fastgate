//! A `[database.<name>]` table and the global `[db]` section, resolved into what the broker runs.

use crate::frame::spec::Failure;
use fastgate_db::server::Spec;
use fastgate_db::{Database, Hook, template};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::database::{DatabaseDef, HookDef};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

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
    Ok(Database {
        project_id: crate::runview::project_id(loaded)?.as_str().to_owned(),
        name: name.to_owned(),
        project_root: loaded.root.clone(),
        server: Spec {
            image: def.image.value.clone(),
            initdb_args: def.initdb_args.clone(),
            settings: def.settings.clone(),
            shards: def.shards.value,
            max_connections: global.max_connections,
            memory: global.memory,
            tmpfs: global.tmpfs,
        },
        schemas: def.schemas.value.clone(),
        inputs: def.inputs.value.clone(),
        build: def.build_template.value.clone(),
        build_env: def.build_env.clone(),
        build_program: build_program(&def.build_template.value, &def.build_env, &loaded.root),
        env: def.env.clone(),
        before_rename: def.before_rename.as_ref().map(hook),
        after_copy: def.after_copy.as_ref().map(hook),
        before_drop: def.before_drop.as_ref().map(hook),
        idle_stop: std::time::Duration::from_secs(u64::from(global.idle_stop_minutes) * 60),
    })
}

/// The file the template build `argv` starts from `root`: the one its search path finds, or the one
/// a version manager there starts in its place. The search path is `PATH` of `build_env`, else
/// this process's, as the build gets it. `None` when nothing is found or the manager cannot say.
fn build_program(
    argv: &[String],
    build_env: &BTreeMap<String, String>,
    root: &Path,
) -> Option<PathBuf> {
    let name = argv.first()?;
    let search = build_env
        .get("PATH")
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let which = |manager: &Path, program: &str| manager_starts(manager, program, root, &search);
    fastgate_cache::declared::program(root, &search, name, &which)
        .ok()
        .flatten()
}

/// The file `manager` says it starts for `program` in `root`, asked with the variables a build
/// sees. `None` when it starts none there.
fn manager_starts(
    manager: &Path,
    program: &str,
    root: &Path,
    search: &OsStr,
) -> Result<Option<String>, String> {
    let mut command = std::process::Command::new(manager);
    command
        .args(["which", program])
        .current_dir(root)
        .env_clear();
    for name in template::BUILD_PASSES.iter().chain(template::BUILD_KEYED) {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env("PATH", search);
    let out = fastgate_base::launch::output(&mut command).map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Ok(None);
    }
    String::from_utf8(out.stdout)
        .map(Some)
        .map_err(|e| e.to_string())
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

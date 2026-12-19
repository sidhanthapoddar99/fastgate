//! A `[database.<name>]` table and the global `[db]` section, resolved into what the broker runs.

use crate::frame::spec::Failure;
use fastgate_db::server::Spec;
use fastgate_db::{Database, Hook};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::database::{DatabaseDef, HookDef};

/// The database `name` of the loaded project.
pub(in crate::commands::db) fn database(loaded: &Loaded, name: &str) -> Result<Database, Failure> {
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
        env: def.env.clone(),
        before_rename: def.before_rename.as_ref().map(hook),
        after_copy: def.after_copy.as_ref().map(hook),
        before_drop: def.before_drop.as_ref().map(hook),
        idle_stop: std::time::Duration::from_secs(u64::from(global.idle_stop_minutes) * 60),
    })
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

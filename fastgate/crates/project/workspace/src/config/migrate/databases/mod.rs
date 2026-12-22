//! Turns each `[database.<name>]` into a resource file of plain commands, and each `database = "x"`
//! into `resources = ["x"]`. The commands run the PostgreSQL helper script, which comes along.
//!
//! The converter works on texts and writes nothing. What a resource cannot say the same way is
//! refused with its reason, never left out.

mod bind;
mod definition;
mod recipe;
mod verify;
mod yaml;

use super::layout::{New, Old, Role, raise_min_version};
use crate::config::keys::database::DbSection;
use definition::Definition;
use std::collections::BTreeMap;
use std::path::Path;
use toml_edit::DocumentMut;

/// The script that each step runs, the one that ships beside the PostgreSQL recipe.
pub(super) const HELPER: &str =
    include_str!("../../../../../../../../plugins/fastgate/skills/fastgate/recipes/postgres.sh");
pub(super) const HELPER_PATH: &str = ".fastgate/resources/scripts/postgres.sh";
/// The first release that runs a shared server and its copies from a resource file.
const SINCE: &str = "0.5.0";
/// The first release that starts as many copies of a batch as the machine has room for.
const RANGES_SINCE: &str = "0.5.1";
/// The first release that reads the `memory` of a resource file.
const MEMORY_SINCE: &str = "0.5.2";

/// What the converter asks about the project around the files.
pub(super) struct Project<'a> {
    /// This machine's `[db]`, when its global config sets one.
    pub db: Option<&'a DbSection>,
    /// The resource file that already has this name.
    pub taken: &'a dyn Fn(&str) -> Option<String>,
}

/// A pytest target's private servers: the most workers, and the variable that gets their URLs.
type Pools = BTreeMap<(String, u32), String>;

/// The files that change, new ones included; none when the project has no database.
/// `files` hold today's layout: the project file, its includes and the boundary files.
pub(super) fn convert(files: &[Old], project: &Project<'_>) -> Result<Vec<New>, String> {
    let mut docs = Vec::new();
    let mut databases: BTreeMap<String, Definition> = BTreeMap::new();
    for file in files {
        let shown = file.path.display();
        let doc = file.text.parse::<DocumentMut>();
        let mut doc = doc.map_err(|why| format!("{shown}: {}", why.message()))?;
        for definition in definition::take(&mut doc, file)? {
            let name = definition.name.clone();
            if databases.insert(name.clone(), definition).is_some() {
                return Err(format!(
                    "{shown}: `[database.{name}]` is defined in two files; join them first"
                ));
            }
        }
        docs.push((file, doc));
    }
    let shared = bind::boundaries(&docs)?;
    let mut pools = Pools::new();
    let mut bound = Vec::new();
    for (file, doc) in &mut docs {
        bound.extend(bind::targets(doc, file, &shared, &databases, &mut pools)?);
    }
    if databases.is_empty() {
        return Ok(Vec::new());
    }
    let main = docs.iter_mut().find(|(file, _)| file.role == Role::Main);
    let since = if recipe::own_memory(project.db)?.is_some() {
        MEMORY_SINCE
    } else if pools.is_empty() {
        SINCE
    } else {
        RANGES_SINCE
    };
    raise_min_version(&mut main.ok_or("there is no project file")?.1, Some(since))?;

    let mut out: Vec<New> = docs
        .iter()
        .map(|(file, doc)| (file, doc.to_string()))
        .filter(|(file, text)| *text != file.text)
        .map(|(file, text)| New {
            path: file.path.clone(),
            text: Some(text),
        })
        .collect();
    let mut models = Vec::new();
    for definition in databases.values() {
        let mut own: Vec<_> = pools
            .iter()
            .filter(|((name, _), _)| *name == definition.name)
            .collect();
        own.sort();
        let each_test = bound.contains(&definition.name);
        if each_test || own.is_empty() {
            models.push((
                definition.name.clone(),
                recipe::copies(definition, project.db)?,
            ));
        }
        for ((_, count), variable) in own {
            let name = pool_name(&definition.name, *count);
            let model = recipe::pool(definition, project.db, *count, variable)?;
            models.push((name, model));
        }
    }
    for (name, model) in &models {
        if let Some(file) = (project.taken)(name) {
            return Err(format!("the resource `{name}` is there already, in {file}"));
        }
        out.push(New {
            path: Path::new(".fastgate/resources").join(format!("{name}.yaml")),
            text: Some(yaml::write(model)),
        });
    }
    verify::same(files, &out, &models)?;
    out.push(New {
        path: HELPER_PATH.into(),
        text: Some(HELPER.to_owned()),
    });
    Ok(out)
}

fn pool_name(database: &str, workers: u32) -> String {
    format!("{database}-workers-{workers}")
}

#[cfg(test)]
mod tests;

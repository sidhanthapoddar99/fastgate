//! `[database.<name>]` and the old files in `.fastgate/resources/` become services: plain
//! commands that start something, make its data new and end it.

mod database;
mod names;
mod resource;

use super::draft::Draft;
use super::groups::Waits;
use crate::config::form::yaml::{Map, Yaml};

const SERVICE: [&str; 13] = [
    "request", "env", "export", "reads", "writes", "run", "ready", "refresh", "at-once", "limit",
    "reuse", "root", "cleanup",
];

/// The script that a service of an old database table calls, as the skill has it.
const SCRIPT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../plugins/fastgate/skills/fastgate/templates/scripts/pg.sh"
));
const SCRIPT_PATH: &str = ".fastgate/scripts/pg.sh";

pub(super) fn write(draft: &mut Draft<'_>, waits: &mut Waits) {
    database::write(draft, waits);
    resource::write(draft, waits);
}

/// `sh .fastgate/scripts/pg.sh` with its words.
fn pg(words: &[&str]) -> Yaml {
    let start = ["sh", SCRIPT_PATH].iter();
    Yaml::Words(start.chain(words).map(|word| (*word).to_owned()).collect())
}

/// `services:` with its services, as a file.
fn file(services: Map) -> Map {
    let mut map = Map::open();
    map.put("services", services);
    map
}

//! An old file in `.fastgate/resources/` described one service with fixed steps. `prepare` made
//! what all copies share, `start` one copy, `stop` ended it and `release` the shared part.

use super::{SERVICE, file};
use crate::config::form::yaml::{Item, Map, Yaml};
use crate::config::keys::resource::{ResourceCommand, ResourceDef, SCRIPTS, Share};
use crate::config::migrate::form::braces::renamed;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::groups::{Served, Waits};
use crate::config::migrate::form::note::NoteKind;
use crate::config::tree::source::Source;
use std::path::PathBuf;

/// The new home of the scripts.
const NEW: &str = ".fastgate/scripts";

pub(super) fn write(draft: &mut Draft<'_>, waits: &mut Waits) {
    let old = draft.old;
    for (name, resource) in &old.project.resource {
        let path = PathBuf::from(format!(".fastgate/resources/{name}.yaml"));
        let header = draft.comments.header(&path);
        let service = service(draft, name, &resource.value);
        let mut services = Map::open();
        services.put(name, service);
        draft.page(
            format!(".fastgate/resources/{name}.yaml"),
            header,
            file(services),
        );
        let served = Served {
            service: format!("{name}.{name}"),
            fresh: resource.value.share == Share::PerWorker,
            ..Served::default()
        };
        waits.resources.insert(name.clone(), served);
    }
    if !old.project.resource.is_empty() {
        scripts(draft);
    }
}

/// The scripts move beside the ones of the recipes.
fn scripts(draft: &mut Draft<'_>) {
    let from = format!("{SCRIPTS}/");
    let names: Vec<_> = draft
        .old
        .paths
        .iter()
        .filter_map(|path| path.strip_prefix(&from))
        .collect();
    for name in names {
        let text = std::fs::read_to_string(draft.old.root.join(&from).join(name));
        if let Ok(text) = text {
            draft.plain.insert(format!("{NEW}/{name}"), text);
        }
    }
}

fn service(draft: &mut Draft<'_>, name: &str, def: &ResourceDef) -> Map {
    let mut map = Map::open();
    let mut words = Words::default();
    let shared = def.share == Share::Run;
    let commands = |words: &mut Words, list: &[ResourceCommand]| -> Vec<Item> {
        list.iter()
            .map(|command| words.command(command).into())
            .collect()
    };
    let start = commands(&mut words, &def.start.value);
    let stop = commands(&mut words, &def.stop);
    let release = def
        .release
        .iter()
        .flat_map(|list| &list.value)
        .cloned()
        .collect::<Vec<_>>();
    if shared {
        let mut run = commands(&mut words, &def.prepare);
        run.extend(start);
        map.put("run", run);
        let mut end = stop;
        end.extend(commands(&mut words, &release));
        map.put_full("cleanup", end);
    } else {
        map.put_full("run", commands(&mut words, &def.prepare));
        let mut refresh = Map::lines();
        refresh.put("run", start);
        refresh.put_full("cleanup", stop);
        map.put("refresh", refresh);
        map.put_full("cleanup", commands(&mut words, &release));
    }
    if let Some(ready) = def.ready.first() {
        map.put("ready", words.command(ready));
    }
    let reads = draft.list_as(&def.inputs, |glob| glob.replace(SCRIPTS, NEW));
    map.put_full("reads", reads);
    map.put_full("request", std::mem::take(&mut words.request));
    map.put_full("env", std::mem::take(&mut words.env));
    if def.cache.is_some() {
        map.put("reuse", false);
    }
    notes(draft, name, def, &words);
    map.sort(&SERVICE);
    map
}

/// Turns the commands of one resource, and gathers what they ask for.
#[derive(Default)]
struct Words {
    request: Map,
    env: Map,
    /// Old names in braces that nothing takes the place of.
    lost: Vec<String>,
}

impl Words {
    fn command(&mut self, command: &ResourceCommand) -> Yaml {
        for (key, value) in &command.env {
            let value = self.text(&value.value);
            self.env.put(key, value);
        }
        let words: Vec<_> = command
            .run
            .value
            .iter()
            .map(|word| self.text(word))
            .collect();
        let words = Yaml::Words(words);
        if command.background.as_ref().is_some_and(|on| on.value) {
            let mut line = Map::default();
            line.put("run", words);
            line.put("background", true);
            return line.into();
        }
        words
    }

    fn text(&mut self, text: &str) -> String {
        let mut asked = Vec::new();
        let found = std::cell::RefCell::new(&mut asked);
        let new = renamed(&text.replace(SCRIPTS, NEW), |name| {
            let (key, kind) = match name {
                "id" | "generation" => ("SERVICE_NAME", "name"),
                "port" => ("SERVICE_PORT", "port"),
                "dir" | "prepared" => ("SERVICE_DIR", "folder"),
                "output" | "identity" | "memory" => ("", name),
                _ => return None,
            };
            found.borrow_mut().push((key.to_owned(), kind.to_owned()));
            Some(if key.is_empty() {
                format!("{{{{{name}}}}}")
            } else {
                format!("{{{key}}}")
            })
        });
        for (key, kind) in asked {
            if key.is_empty() {
                self.lost.push(kind);
            } else {
                self.request.put(&key, kind);
            }
        }
        new
    }
}

fn notes(draft: &mut Draft<'_>, name: &str, def: &ResourceDef, words: &Words) {
    let at = Source::File {
        file: format!(".fastgate/resources/{name}.yaml").into(),
        line: 1,
        column: 1,
    };
    let text = format!(
        "the commands of `{name}` get other variables now: what they hand to the tests goes to \
         the file `$FASTGATE_ENV` as `NAME=value`, and its names under `export`. \
         `$FASTGATE_RESOURCE_*` is gone. Check each script"
    );
    draft.note(NoteKind::ByHand, &at, text);
    for lost in &words.lost {
        let text = match lost.as_str() {
            "output" => "`{output}` is gone: write to the file `$FASTGATE_ENV`",
            "memory" => "`{memory}` is gone: the script reads `$FASTGATE_MEMORY`, in bytes",
            _ => "`{identity}` is gone: name the image in the script, which counts by itself",
        };
        draft.note(NoteKind::ByHand, &at, text);
    }
    if def.ready.len() > 1 {
        let text = "`ready` is one command now, and only the first one is written";
        draft.note(NoteKind::ByHand, &at, text);
    }
    if def.copies.is_some() || def.max_copies.is_some() {
        let text = "`copies` and `max-copies` go: `at-once` says how many tests may use it at a \
                    time";
        draft.note(NoteKind::ByHand, &at, text);
    }
    if def.memory.is_some() {
        let text = "`memory` goes: fastgate learns it from earlier runs, and starts with \
                    `resources.container-memory` of the home file";
        draft.note(NoteKind::Dropped, &at, text);
    }
}

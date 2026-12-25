//! `config explain <key>`: what a key does, its normal value, and what is in force and where it was
//! written. The meaning comes from the same JSON Schemas that the types generate, so it cannot
//! drift from the loader. A key has the words of the files with dots: `checks.case-limit`,
//! `languages.rust.build-type`, and for a boundary and its checks `api.limit` and `api.unit.limit`.

pub use super::files::Values;
pub use super::files::held::{Held, Other};
pub use super::files::shape::Allowed;

use super::files::address::{self, Address};
use super::files::comment::unwrap;
use super::files::held;
use super::files::shape::{self, Shape, Stuck};
use super::key_path::{Step, steps};
use super::schema::{self, File};
use crate::config::de::closest;
use crate::config::form::files::Shelf;
use crate::config::form::keys::words::Language;
use crate::config::keys::options::option;
use crate::config::tree::{Node, join_key};
use fastgate_diag::{Diagnostic, codes};
use serde::Serialize;
use serde_json::Value;

/// One key, explained.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Explanation {
    /// The key as asked for, in its shortest form.
    pub key: String,
    /// The kinds of file that take the key.
    pub files: Vec<&'static str>,
    pub description: String,
    /// The kind of value, such as `string`, `array of strings`, `table` or `one of`.
    pub kind: String,
    /// The allowed values when there is a fixed set, each with its meaning when it has one.
    pub allowed: Vec<Allowed>,
    /// The value when nobody writes one, neither here nor in a wider place.
    pub default: Option<Value>,
    /// A pattern the value must match, when there is one.
    pub pattern: Option<String>,
    /// The keys inside, for a table.
    pub keys: Vec<String>,
    /// The `FASTGATE_*` variable that sets it, when one does.
    pub env: Option<&'static str>,
    /// The flag that sets it, when one does.
    pub flag: Option<&'static str>,
    /// What is in force, when the key has a value.
    #[serde(flatten)]
    pub held: Option<Held>,
}

/// Explains a dotted key with what `values` say about it. `*` and `<name>` stand for any name, and
/// `skip[0]` is the same as `skip`.
pub fn explain(key: &str, values: &Values<'_>) -> fastgate_diag::Result<Explanation> {
    let steps = steps(key).map_err(|why| {
        let how = "a key is dotted names, such as checks.case-limit, languages.rust.build-type or \
                   api.unit.limit";
        Diagnostic::error(&codes::config::UNKNOWN_OPTION, why).note(how)
    })?;
    let readings = address::readings(&steps, values.project);
    let read = readings.iter().find_map(|at| Some((at, shapes(at)?)));
    let Some((at, found)) = read else {
        return Err(unknown(key, &steps, &readings, values.project).into());
    };
    let first = &found[0].1;
    let mut keys = Vec::new();
    // A table of the project and of the computer can hold other keys in each.
    for key in found.iter().flat_map(|(_, shape)| &shape.keys) {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    let (held, default) = held::held(values, at, first);
    // Without a project nobody knows what is in force, but the home has some keys to itself.
    let of_home = found.iter().all(|(file, _)| *file == File::Home);
    let held = held.filter(|_| values.project.is_some() || of_home && values.has_home());
    let key = at.dotted();
    let option = option(&key);
    Ok(Explanation {
        files: found.iter().map(|(file, _)| file.path()).collect(),
        description: unwrap(&first.comment),
        kind: first.kind.clone(),
        allowed: first.allowed.clone(),
        default,
        pattern: first.pattern.clone(),
        keys,
        env: option.map(|option| option.env),
        flag: option.map(|option| option.flag),
        held,
        key,
    })
}

/// The key in each kind of file that takes it.
fn shapes(at: &Address) -> Option<Vec<(File, Shape)>> {
    let shape = |file: &File| Some((*file, shape::find(schema::of(*file), at.inside()).ok()?));
    let found: Vec<_> = at.files.iter().filter_map(shape).collect();
    (!found.is_empty()).then_some(found)
}

/// The fault of a key that no file takes, with the names that stand where it goes wrong.
fn unknown(key: &str, steps: &[Step], readings: &[Address], tree: Option<&Node>) -> Diagnostic {
    let fault = |why: String| Diagnostic::error(&codes::config::UNKNOWN_OPTION, why);
    let names: Vec<&str> = steps.iter().map(|step| step.name.as_str()).collect();
    if names == [Shelf::Languages.name()] {
        let words = Language::ALL.map(Language::word).join(", ");
        return fault(format!("`{key}` is a folder with a file for each language"))
            .note(format!("name the language: {words}"));
    }
    let Stuck { depth, known } = match names.as_slice() {
        [first, name, ..]
            if *first == Shelf::Languages.name() && Language::of_word(name).is_none() =>
        {
            Stuck {
                depth: 1,
                known: Language::ALL
                    .map(|language| language.word().to_owned())
                    .to_vec(),
            }
        }
        _ => furthest(steps, readings, tree),
    };
    let mut fault = fault(format!("no config key is called `{key}`"));
    let wrong = names.get(depth).copied().unwrap_or_default();
    if let Some(near) = closest(wrong, known.iter().map(String::as_str)) {
        let above = names[..depth].iter();
        let above = above.fold(String::new(), |key, name| join_key(&key, name));
        fault = fault.note(format!("did you mean `{}`?", join_key(&above, near)));
    }
    if !known.is_empty() {
        fault = fault.note(format!("allowed here: {}", known.join(", ")));
    }
    fault
}

/// Where the reading that leads the furthest stops, counted in the names of the key itself.
fn furthest(steps: &[Step], readings: &[Address], tree: Option<&Node>) -> Stuck {
    let mut best = Stuck {
        depth: 0,
        known: Vec::new(),
    };
    for (at, file) in readings
        .iter()
        .flat_map(|at| at.files.iter().map(move |file| (at, file)))
    {
        let Err(stuck) = shape::find(schema::of(*file), at.inside()) else {
            continue;
        };
        let added = at.path.len() - steps.len();
        let depth = (at.outside + stuck.depth).saturating_sub(added);
        if depth > best.depth {
            best = Stuck {
                depth,
                known: Vec::new(),
            };
        }
        if depth == best.depth {
            best.known.extend(stuck.known);
        }
    }
    let of_boundary = readings.iter().any(|at| at.files == [File::Boundary]);
    match best.depth {
        0 => best.known.extend(address::names(tree, None)),
        1 if of_boundary => best
            .known
            .extend(address::names(tree, Some(&steps[0].name))),
        _ => {}
    }
    best.known.sort();
    best.known.dedup();
    best
}

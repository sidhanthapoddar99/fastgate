//! Where a dotted key stands in the config: in which kinds of file, and at which place in the
//! merged files.

use super::shape;
use super::{CHECKS, UNIT, dotted};
use crate::config::form::files::Shelf;
use crate::config::form::keys::words::Language;
use crate::config::form::tree::SKIP;
use crate::config::tree::Node;
use crate::config::view::key_path::Step;
use crate::config::view::schema::{self, File};

/// One reading of a dotted key.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::config::view) struct Address {
    /// The kinds of file that can hold it, the project's own first.
    pub(in crate::config::view) files: Vec<File>,
    /// Its place in the merged files.
    pub(in crate::config::view) path: Vec<Step>,
    /// How many names of `path` say which file it is.
    pub(in crate::config::view) outside: usize,
}

impl Address {
    fn new(files: Vec<File>, outside: &[&str], inside: &[Step]) -> Self {
        let names = outside.iter().map(|name| Step::plain(name));
        Self {
            files,
            path: names.chain(inside.iter().cloned()).collect(),
            outside: outside.len(),
        }
    }

    /// The key inside its file.
    pub(in crate::config::view) fn inside(&self) -> &[Step] {
        &self.path[self.outside..]
    }

    /// The names that lead to it in the merged files.
    pub(in crate::config::view) fn names(&self) -> Vec<&str> {
        self.path.iter().map(|step| step.name.as_str()).collect()
    }

    /// The key as a person writes it.
    pub(in crate::config::view) fn dotted(&self) -> String {
        dotted(&self.names())
    }
}

/// The address of a key at the top of the project's own file or of the home's.
pub(in crate::config::view) fn at_the_top(names: &[&str]) -> Address {
    let steps: Vec<Step> = names.iter().map(|name| Step::plain(name)).collect();
    Address::new(vec![File::Project, File::Home], &[], &steps)
}

/// The address of a key in the merged files.
pub(in crate::config::view) fn of_path(names: &[&str]) -> Option<Address> {
    let steps: Vec<Step> = names.iter().map(|name| Step::plain(name)).collect();
    let shelf = Shelf::ALL
        .into_iter()
        .find(|shelf| shelf.name() == names[0]);
    match (shelf, names) {
        (Some(shelf), [first, name, ..]) => Some(Address::new(
            files(shelf, name)?,
            &[first, name],
            &steps[2..],
        )),
        (Some(_), _) => None,
        (None, _) => Some(at_the_top(names)),
    }
}

/// Every way to read a key, the likeliest first. A name that no file has is no boundary when the
/// merged files are known.
pub(in crate::config::view) fn readings(steps: &[Step], tree: Option<&Node>) -> Vec<Address> {
    let Some((first, rest)) = steps.split_first() else {
        return Vec::new();
    };
    let plain = Address::new(vec![File::Project, File::Home], &[], steps);
    if first.name == SKIP {
        return vec![Address::new(vec![File::Skip], &[SKIP], rest)];
    }
    let shelf = Shelf::ALL
        .into_iter()
        .find(|shelf| shelf.name() == first.name);
    match (shelf, rest) {
        (Some(shelf), []) => {
            let whole = files(shelf, "").map(|files| Address::new(files, &[&first.name], &[]));
            whole.into_iter().chain([plain]).collect()
        }
        (Some(shelf), [name, inside @ ..]) => {
            let file = files(shelf, &name.name);
            let file = file.map(|files| Address::new(files, &[&first.name, &name.name], inside));
            [plain].into_iter().chain(file).collect()
        }
        (None, _) => [plain]
            .into_iter()
            .chain(of_boundary(steps, tree))
            .collect(),
    }
}

/// The kinds of file in a folder with this name. Only a language has a type of its own.
fn files(shelf: Shelf, name: &str) -> Option<Vec<File>> {
    Some(match shelf {
        Shelf::Languages => match Language::of_word(name)? {
            Language::Rust => vec![File::Language(Language::Rust), File::HomeRust],
            language => vec![File::Language(language)],
        },
        Shelf::Recipes => vec![File::Recipe],
        Shelf::Resources => vec![File::Resource],
        Shelf::Boundaries => vec![File::Boundary],
        Shelf::Rules => vec![File::Rules],
    })
}

/// `api.limit` is a key of the boundary `api`, and `api.unit.limit` one of its check `unit`.
/// Without the merged files a name may be a boundary's, unless `fastgate.yaml` has such a key.
fn of_boundary(steps: &[Step], tree: Option<&Node>) -> Vec<Address> {
    let shelf = Shelf::Boundaries.name();
    let (first, rest) = (&steps[0], &steps[1..]);
    let boundary = tree.and_then(|tree| tree.at(&[shelf, &first.name]));
    let may_be = match tree {
        Some(_) => boundary.is_some(),
        None => ![File::Project, File::Home]
            .iter()
            .any(|file| shape::find(schema::of(*file), &steps[..1]).is_ok()),
    };
    if !may_be && !first.is_any() {
        return Vec::new();
    }
    let outside = [shelf, first.name.as_str()];
    let mut found = vec![Address::new(vec![File::Boundary], &outside, rest)];
    if let Some(check) = rest.first() {
        for table in CHECKS {
            // Only a key behind it tells that an unknown name is a check's.
            let known = match boundary {
                Some(boundary) => has(boundary, table, &check.name),
                None => rest.len() > 1,
            };
            if known || check.is_any() {
                let inside: Vec<Step> = [Step::plain(table)]
                    .into_iter()
                    .chain(rest.iter().cloned())
                    .collect();
                found.push(Address::new(vec![File::Boundary], &outside, &inside));
            }
        }
    }
    found
}

fn has(boundary: &Node, table: &str, check: &str) -> bool {
    match boundary.at(&[table]) {
        Some(checks) => checks.at(&[check]).is_some(),
        None => table == CHECKS[0] && check == UNIT,
    }
}

/// The names that a key can begin with in this project, or go on with after a boundary.
pub(in crate::config::view) fn names(tree: Option<&Node>, boundary: Option<&str>) -> Vec<String> {
    let shelf = Shelf::Boundaries.name();
    let held = |path: &[&str]| -> Vec<String> {
        let table = tree.and_then(|tree| tree.at(path)?.table());
        let entries = table.into_iter().flat_map(|table| table.entries.keys());
        entries.cloned().collect()
    };
    match boundary {
        Some(name) => {
            let checks = CHECKS.iter().flat_map(|table| held(&[shelf, name, table]));
            checks.chain([UNIT.to_owned()]).collect()
        }
        None => {
            let folders = Shelf::ALL.iter().map(|shelf| shelf.name().to_owned());
            folders
                .chain([SKIP.to_owned()])
                .chain(held(&[shelf]))
                .collect()
        }
    }
}

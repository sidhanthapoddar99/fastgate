//! What the units of a check can read in a folder that was not there when they started.

use crate::{language, tools};
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;

/// The most entries of a folder that are looked at. A larger one counts.
const MOST: usize = 2_000;

/// The names and the endings of the files that decide something for the units of one check.
#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct Reads {
    /// Of files and folders. A package folder such as `node_modules` is one.
    pub(super) names: BTreeSet<String>,
    /// Without the dot.
    pub(super) endings: BTreeSet<String>,
}

impl Reads {
    /// What `units` read, each with the files it rests on and those of them that are its configs.
    pub fn of<'a>(
        units: impl IntoIterator<Item = (&'a Unit, &'a BTreeSet<String>, &'a BTreeSet<String>)>,
    ) -> Self {
        let languages = language::all().flat_map(|language| language.resolution_names());
        let names = tools::resolution_names().chain(languages);
        let mut reads = Self {
            names: names.map(|name| (*name).to_owned()).collect(),
            endings: BTreeSet::new(),
        };
        for (unit, files, configs) in units {
            let known = tools::pass_reads(unit.tool).unwrap_or_default();
            let names = tools::config_names(unit.tool).iter().chain(known.names);
            reads.names.extend(names.map(|name| (*name).to_owned()));
            let configs = configs
                .iter()
                .filter_map(|path| Path::new(path).file_name());
            let configs = configs.filter_map(|name| name.to_str());
            reads.names.extend(configs.map(str::to_owned));
            let endings = known.endings.iter().chain(known.sources);
            reads
                .endings
                .extend(endings.map(|ending| (*ending).to_owned()));
            // A tool that names no kinds reads what its own files are.
            if known.endings.is_empty() && known.sources.is_empty() {
                for file in files {
                    reads.like(Path::new(file));
                }
            }
        }
        reads
    }

    fn like(&mut self, file: &Path) {
        let text = |part: Option<&std::ffi::OsStr>| Some(part?.to_str()?.to_owned());
        match text(file.extension()) {
            Some(ending) => self.endings.insert(ending),
            None => text(file.file_name()).is_some_and(|name| self.names.insert(name)),
        };
    }

    fn holds(&self, path: &Path) -> bool {
        let one_of = |part: Option<&std::ffi::OsStr>, set: &BTreeSet<String>| {
            part.is_some_and(|part| part.to_str().is_none_or(|part| set.contains(part)))
        };
        one_of(path.file_name(), &self.names) || one_of(path.extension(), &self.endings)
    }

    /// Whether one of the units can read something in `folder`, or by its name. So it is when that
    /// cannot be told: for a folder that cannot be listed or is too large, a link, a pipe, and a
    /// name that can hold credentials.
    pub(super) fn in_folder(&self, folder: &Path) -> bool {
        self.holds(folder) || self.below(folder).unwrap_or(true)
    }

    fn below(&self, folder: &Path) -> io::Result<bool> {
        let mut todo = vec![folder.to_owned()];
        let mut seen = 0;
        while let Some(folder) = todo.pop() {
            for entry in folder.read_dir()? {
                let entry = entry?;
                let (path, kind) = (entry.path(), entry.file_type()?);
                seen += 1;
                let plain = kind.is_dir() || kind.is_file();
                if seen > MOST || !plain || fastgate_base::forbidden(&path) || self.holds(&path) {
                    return Ok(true);
                }
                if kind.is_dir() {
                    todo.push(path);
                }
            }
        }
        Ok(false)
    }
}

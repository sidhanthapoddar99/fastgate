//! Proves compiler replacements without discarding ordinary filesystem questions.

mod argv;
mod events;
mod state;

use super::fingerprints::{
    Interval,
    descriptors::{Descriptors, Kind, Open},
};
use super::{Actor, Program};
use crate::cargo::compiler_output::{Call, Inode};
use crate::{
    CargoArtifactVersion, CargoCompilerOverwrite, CargoFingerprintIdentity, CargoOutputReplacement,
};
use state::{Destination, Directory, DirectoryLife, Name, Retiming, Writes};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(in crate::trace::question) use events::{descriptor, exec, path, rename};

pub(super) struct CompilerOutputs {
    roots: Vec<PathBuf>,
    parents: BTreeSet<PathBuf>,
    names: BTreeMap<PathBuf, Destination>,
    temporary: BTreeMap<PathBuf, Directory>,
    descriptors: Descriptors,
    argv: BTreeMap<(u64, u32), argv::Outputs>,
}

impl CompilerOutputs {
    pub fn new(
        roots: Vec<PathBuf>,
        before: BTreeMap<PathBuf, CargoFingerprintIdentity>,
    ) -> Option<Self> {
        let names: BTreeMap<_, _> = before
            .into_iter()
            .filter_map(|(name, before)| {
                root(&roots, &name)?;
                Some((name, Destination::new(before)))
            })
            .collect();
        if names.is_empty() {
            return None;
        }
        let parents = names
            .keys()
            .filter_map(|name| name.parent().map(Path::to_owned))
            .collect();
        Some(Self {
            roots,
            parents,
            names,
            temporary: BTreeMap::new(),
            descriptors: Descriptors::default(),
            argv: BTreeMap::new(),
        })
    }

    pub fn born(&mut self, parent: u32, child: u32, shared: bool) {
        self.descriptors.born(parent, child, shared);
    }

    pub fn leave(&mut self, pid: u32) {
        self.descriptors.leave(pid);
    }

    fn refuse(&mut self, path: &Path) {
        if let Some(output) = self.names.get_mut(path) {
            output.phase = Name::Refused;
        }
        if let Some(dir) = self.temporary(path) {
            dir.phase = DirectoryLife::Refused;
        }
    }

    fn temporary(&mut self, path: &Path) -> Option<&mut Directory> {
        let root = path
            .ancestors()
            .find(|dir| self.temporary.contains_key(*dir))?;
        self.temporary.get_mut(root)
    }

    fn replace_fd(&mut self, pid: u32, fd: i32, time: Interval) {
        if let Some(path) = self.descriptors.replace(pid, fd, time) {
            self.refuse(&path);
        }
    }

    fn truncate_source(&mut self, path: &Path, fd: i32, actor: Actor, call: Call, time: Interval) {
        let Some(parent) = path.parent() else {
            return;
        };
        let Some(dir) = self.temporary.get_mut(parent) else {
            return;
        };
        if dir.check(Some(actor), time) && dir.opened(path, call) {
            self.descriptors.install(
                fd,
                Open {
                    path: path.to_owned(),
                    actor,
                    kind: Kind::Create,
                    call,
                    end: time.end,
                },
            );
        }
    }

    fn declares(&self, actor: Actor, path: &Path) -> bool {
        self.argv
            .get(&(actor.exec_order, actor.exec_pid))
            .is_some_and(|args| args.contains(path))
    }

    pub fn finish(
        self,
        trusted: Option<&Path>,
    ) -> (Vec<CargoOutputReplacement>, Vec<CargoCompilerOverwrite>) {
        let replacements = self
            .temporary
            .iter()
            .filter_map(|(dir, output)| self.renamed(dir, output, trusted))
            .collect();
        let overwrites = self
            .names
            .into_iter()
            .filter_map(|(path, output)| {
                let Name::Truncated {
                    compiler,
                    writes: Writes::Written | Writes::Published,
                } = output.phase
                else {
                    return None;
                };
                let root = root(&self.roots, &path)?;
                if output.retimed && trusted != Some(root) {
                    return None;
                }
                let retired = CargoArtifactVersion::read(root, &path).ok()?;
                if retired.size() == 0 {
                    return None;
                }
                (retired.identity() == output.before).then_some(CargoCompilerOverwrite {
                    path,
                    compiler,
                    opened: (compiler.order, compiler.pid),
                    calls: output.calls,
                    before: output.before,
                    retired,
                })
            })
            .collect();
        (replacements, overwrites)
    }

    fn renamed(
        &self,
        dir_path: &Path,
        dir: &Directory,
        trusted: Option<&Path>,
    ) -> Option<CargoOutputReplacement> {
        let DirectoryLife::Removed(moved, rmdir) = &dir.phase else {
            return None;
        };
        let destination = self.names.get(&moved.destination)?;
        let Name::Moved {
            rename,
            sample,
            retiming,
        } = destination.phase
        else {
            return None;
        };
        let root = root(&self.roots, &moved.destination)?;
        if destination.retimed && trusted != Some(root) {
            return None;
        }
        let (identity, retired) = Inode::retire(root, &moved.destination, dir_path).ok()?;
        let after = retired.version.identity();
        if destination.before == after || !destination.before.same_mount(after) {
            return None;
        }
        let source = &moved.source;
        if (source.write.is_none() && !identity.empty())
            || (identity.empty() && (source.positive_read || destination.positive_read))
            || !samples_agree(source.sample, sample, identity, retiming)
        {
            return None;
        }
        let calls = destination.calls.clone();
        Some(CargoOutputReplacement {
            destination: moved.destination.clone(),
            source: source.path.clone(),
            temporary_dir: dir_path.to_owned(),
            compiler: moved.compiler,
            mkdir: dir.mkdir,
            source_open: source.open,
            write: source.write,
            unlink: moved.unlink,
            rename,
            rmdir: *rmdir,
            temporary_questions: dir.questions.clone(),
            calls,
            retired,
        })
    }
}

fn samples_agree(
    source: Option<Inode>,
    destination: Option<Inode>,
    actual: Inode,
    retiming: Retiming,
) -> bool {
    let check = |sample: Inode, destination, changed| {
        if changed {
            sample.agrees_identity(actual)
        } else {
            sample.agrees(actual, destination)
        }
    };
    (source.is_some() || destination.is_some())
        && source.is_none_or(|sample| check(sample, false, retiming != Retiming::Untouched))
        && destination.is_none_or(|sample| check(sample, true, retiming == Retiming::Pending))
}

fn root<'a>(roots: &'a [PathBuf], path: &Path) -> Option<&'a Path> {
    if !super::super::plain(path) {
        return None;
    }
    roots
        .iter()
        .filter(|root| path != *root && path.starts_with(root))
        .max_by_key(|root| root.as_os_str().len())
        .map(PathBuf::as_path)
}

fn compiler(actor: Option<Actor>) -> Option<Actor> {
    actor.filter(|actor| matches!(actor.program, Program::Rustc | Program::ClippyDriver))
}

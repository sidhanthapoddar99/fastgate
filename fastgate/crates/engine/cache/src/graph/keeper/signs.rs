//! Which runs still live that began something in this graph. Each process of a run holds an empty
//! file, with the number of the run in its name, from before its first attempt until all of them have
//! ended. One that is killed leaves its file, and nobody holds it then.

use crate::maintenance::{LockMode, with_ordinary};
use fastgate_base::fs::alive::{self, Owner, Sign};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// The folder of these files, beside the graph's own.
const FOLDER: &str = "1-runs";

pub(in crate::graph) struct Signs {
    folder: PathBuf,
    /// The number of this run.
    run: u64,
    /// Held until this process ends when the graph is given up before, because the run goes on.
    own: Option<(ManuallyDrop<Sign>, PathBuf)>,
}

impl Signs {
    pub(super) fn new(graph: &Path, run: u64) -> Self {
        Self {
            folder: graph.join(FOLDER),
            run,
            own: None,
        }
    }

    /// Says that this process lives. It comes before the first attempt.
    pub(super) fn live(&mut self) -> io::Result<()> {
        if self.own.is_none() {
            let _made = fastgate_store::entry_dir(&self.folder).map_err(io::Error::other)?;
            let name = format!("{:016x}.{}", self.run, fastgate_base::random::uuid()?);
            let path = self.folder.join(name);
            // Whoever looks for lost runs has this lock too, and so finds no file that is not held yet.
            let sign = with_ordinary(&path, LockMode::Exclusive, Sign::of_life)??;
            self.own = Some((ManuallyDrop::new(sign), path));
        }
        Ok(())
    }

    /// No attempt of this process is open any more.
    pub(super) fn end(&mut self) {
        if let Some((sign, path)) = self.own.take() {
            let _ = fs::remove_file(path);
            drop(ManuallyDrop::into_inner(sign));
        }
    }

    /// Hands each run that is gone to `end` and removes its files after that.
    pub(super) fn end_lost<E>(&self, mut end: impl FnMut(u64) -> Result<(), E>) -> Result<(), E> {
        if self.lost().is_empty() {
            return Ok(());
        }
        let all = with_ordinary(&self.folder.join("all"), LockMode::Exclusive, |_| {
            for (run, files) in self.lost() {
                end(run)?;
                for file in files {
                    let _ = fs::remove_file(file);
                }
            }
            Ok(())
        });
        all.unwrap_or(Ok(()))
    }

    /// Every run that has a file here, whether somebody holds it or not. `None` when nobody can tell.
    pub(in crate::graph) fn runs(&self) -> Option<BTreeSet<u64>> {
        let all = match fs::read_dir(&self.folder) {
            Err(why) if why.kind() == io::ErrorKind::NotFound => return Some(BTreeSet::new()),
            all => all.ok()?,
        };
        let mut runs = BTreeSet::new();
        for entry in all {
            runs.extend(run_of(&entry.ok()?.file_name()));
        }
        Some(runs)
    }

    /// The files of every run that has some and that no process holds one of. Where that cannot be
    /// told, the run may live. A lost process of this very run is for the one that started it to end.
    fn lost(&self) -> BTreeMap<u64, Vec<PathBuf>> {
        let mut left: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
        let mut live = BTreeSet::from([self.run]);
        for entry in fs::read_dir(&self.folder).into_iter().flatten() {
            let Ok(entry) = entry else {
                return BTreeMap::new();
            };
            let Some(run) = run_of(&entry.file_name()) else {
                continue;
            };
            match alive::owner(&entry.path()) {
                Ok(Owner::Gone) => left.entry(run).or_default().push(entry.path()),
                Ok(Owner::None) => {}
                Ok(Owner::Lives) | Err(_) => {
                    live.insert(run);
                }
            }
        }
        left.retain(|run, _| !live.contains(run));
        left
    }
}

/// The run that the file `name` is of.
fn run_of(name: &OsStr) -> Option<u64> {
    let (run, _) = name.to_str()?.split_once('.')?;
    u64::from_str_radix(run, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    /// The files that are there, and the runs that `signs` finds lost.
    fn found(signs: &Signs) -> (usize, Vec<u64>) {
        let all = fs::read_dir(&signs.folder).into_iter().flatten();
        let files = all.filter(|it| {
            let name = it.as_ref().expect("an entry").file_name();
            !name.to_string_lossy().starts_with('.')
        });
        (files.count(), signs.lost().into_keys().collect())
    }

    /// Of a run that is killed after its first attempt, as far as others can tell.
    fn killed(folder: &Path, run: u64) {
        let mut signs = Signs::new(folder, run);
        signs.live().expect("a sign");
        let (sign, _) = signs.own.take().expect("its own");
        drop(ManuallyDrop::into_inner(sign));
    }

    #[test]
    fn a_lost_run_keeps_its_files_until_it_was_ended() {
        let folder = tempfile::tempdir().expect("a folder");
        let mut signs = Signs::new(folder.path(), 1);
        assert_eq!(found(&signs), (0, vec![]));
        for run in [7, 7, 8] {
            killed(folder.path(), run);
        }
        assert_eq!(found(&signs), (3, vec![7, 8]));
        let failed = signs.end_lost(|run| if run == 7 { Err("no room") } else { Ok(()) });
        assert_eq!((failed, found(&signs)), (Err("no room"), (3, vec![7, 8])));

        killed(folder.path(), 1);
        let mut ended = Vec::new();
        let all = signs.end_lost(|run| {
            ended.push(run);
            Ok::<_, Infallible>(())
        });
        assert_eq!((all, ended), (Ok(()), vec![7, 8]));
        assert_eq!(found(&signs), (1, vec![]), "this run ends its own");
        signs.live().expect("a sign");
        assert_eq!(found(&signs), (2, vec![]));
        signs.end();
        assert_eq!(found(&signs).0, 1);
        assert_eq!(found(&Signs::new(folder.path(), 2)).1, [1]);
    }

    /// It may still end red, and then nobody tells the graph.
    #[test]
    fn a_run_that_gives_its_graph_up_lives_on() {
        let folder = tempfile::tempdir().expect("a folder");
        let mut signs = Signs::new(folder.path(), 1);
        signs.live().expect("a sign");
        drop(signs);
        assert_eq!(found(&Signs::new(folder.path(), 2)), (1, vec![]));
    }

    /// For a moment a new file is there and nobody holds it.
    #[test]
    fn a_run_that_only_begins_is_never_taken_for_a_lost_one() {
        let folder = tempfile::tempdir().expect("a folder");
        std::thread::scope(|scope| {
            let begins = scope.spawn(|| {
                (0..3_000).all(|_| {
                    let mut signs = Signs::new(folder.path(), 1);
                    signs.live().expect("a sign");
                    let (_, path) = signs.own.as_ref().expect("its own");
                    let there = path.exists();
                    signs.end();
                    there
                })
            });
            let other = Signs::new(folder.path(), 2);
            let mut ended = Vec::new();
            while !begins.is_finished() {
                let all = other.end_lost(|run| {
                    ended.push(run);
                    Ok::<_, Infallible>(())
                });
                all.unwrap_or_else(|never| match never {});
            }
            assert!(ended.is_empty(), "{ended:?}");
            assert!(begins.join().expect("its end"), "somebody removed a file");
        });
    }
}

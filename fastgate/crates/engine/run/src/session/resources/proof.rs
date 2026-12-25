//! Resource input and interpreter evidence shared by preparation and cleanup.
use crate::{resource_command::executable, verdict_cache::ask_managers};
use fastgate_base::{
    executable::is_executable,
    fs::{inspect, regular},
    path::resolve_guarded,
    sync::lock,
};
use fastgate_cache::{
    Unkeyable,
    declared::{self, Which},
};
use fastgate_workspace::config::keys::resource::ResourceCommand;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const CHANGED: &str = "cannot verify resource inputs or tools";
/// The largest file that is read as an input.
pub(super) const LARGEST: usize = 64 * 1024 * 1024;

/// A relative path is a file of the checkout, which is copied with the resource's inputs. Any other
/// program stays where it is, and its identity is known.
pub(super) type Tools = BTreeMap<PathBuf, Option<inspect::Identity>>;

/// The programs that a step starts, each with the interpreters behind it.
#[derive(Default)]
pub(super) struct Look {
    pub(super) tools: Tools,
    /// The folders of the checkout whose links lead to installed programs, as in a virtualenv.
    /// Such a program needs the files around its link, so it starts from there.
    pub(super) installed: BTreeSet<PathBuf>,
    /// Each program that the search reached past a version manager's stand-in, by the stand-in.
    behind: BTreeMap<PathBuf, PathBuf>,
}

impl Look {
    /// Adds the program that `name` starts in `root`, and returns its path.
    pub(super) fn add(
        &mut self,
        root: &Path,
        name: &str,
        search: &OsStr,
        which: &Which<'_>,
    ) -> Result<PathBuf, String> {
        let mut first = None;
        let until = Instant::now() + Duration::from_secs(10);
        let chain = declared::interpreter_chain(name, until, |name| {
            let Some(path) = declared::program(root, search, name, which)? else {
                return Err(Unkeyable::new(format!("no program `{name}` was found")));
            };
            if let Some(stand_in) = executable(root, search, name).filter(|file| *file != path) {
                self.behind.insert(stand_in, path.clone());
            }
            // The copy of a script would still start the live file that its first line names.
            if first.is_some() && Path::new(name).starts_with(root) && !leads_out(root, &path) {
                return Err(Unkeyable::new(format!(
                    "a script names the project's file `{name}` as its interpreter"
                )));
            }
            first.get_or_insert_with(|| path.clone());
            Ok(Some(path))
        })
        .map_err(|why| why.0)?;
        for path in chain {
            self.keep(root, &path)?;
        }
        first.ok_or_else(|| CHANGED.into())
    }

    fn keep(&mut self, root: &Path, path: &Path) -> Result<(), String> {
        let real = resolve_guarded(path).ok_or(CHANGED)?;
        if let Ok(relative) = path.strip_prefix(root) {
            if real == path {
                self.tools.insert(relative.to_owned(), None);
                return Ok(());
            }
            let folder = path.parent().ok_or(CHANGED)?;
            self.installed.insert(folder.to_owned());
        }
        if real.starts_with(root) {
            let link = path.display();
            return Err(format!("`{link}` is a link to a file of the project"));
        }
        let file = regular::open(&real).map_err(|_| CHANGED)?.ok_or(CHANGED)?;
        let stamp = inspect::Identity::from_file(&file).map_err(|_| CHANGED)?;
        self.tools.insert(real, Some(stamp));
        Ok(())
    }

    /// The search path on which each name finds its program without a version manager. A version
    /// that a manager chose has a folder of its own, which goes in front of the stand-in's, as the
    /// manager does it too. A folder of the search path has other names in it, which stay where they
    /// are: only the program comes to the front, by a link in the new folder `links`. `None` when no
    /// manager had a say.
    pub(super) fn direct(
        &self,
        root: &Path,
        search: &OsStr,
        links: &Path,
    ) -> Result<Option<String>, String> {
        if self.behind.is_empty() {
            return Ok(None);
        }
        let mut parts: Vec<PathBuf> = std::env::split_paths(search).collect();
        let place = |parts: &[PathBuf], dir: &Path| parts.iter().position(|p| root.join(p) == dir);
        let (mut chosen, mut linked) = (BTreeSet::new(), Vec::new());
        for (stand_in, program) in &self.behind {
            let dir = program.parent().ok_or(CHANGED)?;
            match place(&parts, dir) {
                None => _ = chosen.insert((stand_in.parent(), dir)),
                Some(_) => linked.push((stand_in.file_name().ok_or(CHANGED)?, program)),
            }
        }
        for (stand_ins, dir) in chosen {
            if let Some(at) = stand_ins.and_then(|folder| place(&parts, folder)) {
                parts.insert(at, dir.to_owned());
            }
        }
        if !linked.is_empty() {
            let failed = |why| format!("cannot link the programs of a stop: {why}");
            std::fs::create_dir(links).map_err(failed)?;
            for (name, program) in linked {
                fastgate_base::fs::link::symlink(program, &links.join(name)).map_err(failed)?;
            }
            parts.insert(0, links.to_owned());
        }
        let search = std::env::join_paths(parts).map_err(|_| CHANGED)?;
        Ok(Some(search.into_string().map_err(|_| CHANGED)?))
    }
}

/// Whether `path` leads from the checkout to a file outside it.
fn leads_out(root: &Path, path: &Path) -> bool {
    resolve_guarded(path).is_some_and(|real| !real.starts_with(root))
}

/// Why a step's program cannot be told, with the way out.
pub(super) fn untold(step: &ResourceCommand, name: &str, why: &str) -> String {
    format!(
        "cannot tell which program `{name}` starts at {}: {why}. Write the program's full path \
         there, or choose its version in the version manager",
        step.run.source
    )
}

/// Asks the version managers for the stop plans of a run's copies. A suite can start a resource for
/// each of its cases, and every question starts the manager. So one process asks each question
/// once, and again only when the chosen program is gone.
pub(super) fn remembered<'a>(
    root: &'a Path,
    env: &'a BTreeMap<String, String>,
) -> impl Fn(&Path, &str) -> Result<Option<String>, String> + Sync + 'a {
    type Question = (PathBuf, String, PathBuf, BTreeMap<String, String>);
    static ANSWERS: Mutex<BTreeMap<Question, Option<String>>> = Mutex::new(BTreeMap::new());
    let ask = ask_managers(root, env);
    move |manager, name| {
        let question = (manager.into(), name.into(), root.into(), env.clone());
        let known = lock(&ANSWERS).get(&question).cloned();
        let there = |file: &String| is_executable(Path::new(file.trim()));
        if let Some(answer) = known.filter(|answer| answer.as_ref().is_none_or(there)) {
            return Ok(answer);
        }
        let answer = ask(manager, name)?;
        lock(&ANSWERS).insert(question, answer.clone());
        Ok(answer)
    }
}

pub(super) fn fingerprint(
    root: &Path,
    names: BTreeSet<PathBuf>,
    until: Instant,
    copy: Option<(&Path, bool)>,
) -> Result<String, String> {
    let mut hash = Sha256::new();
    let mut directories = BTreeSet::new();
    for name in names {
        if Instant::now() >= until || fastgate_base::forbidden(&name) {
            return Err(CHANGED.into());
        }
        let Some(meta) = inspect::metadata(root, &name).map_err(|_| CHANGED)? else {
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        let bytes = regular::read(&root.join(&name), LARGEST)
            .map_err(|_| CHANGED)?
            .ok_or(CHANGED)?;
        if let Some((dir, durable)) = copy {
            let dest = dir.join(&name);
            std::fs::create_dir_all(dest.parent().ok_or(CHANGED)?).map_err(|_| CHANGED)?;
            let mut file = std::fs::File::create_new(&dest).map_err(|_| CHANGED)?;
            use std::io::Write;
            file.write_all(&bytes)
                .and_then(|_| file.set_permissions(meta.permissions()))
                .map_err(|_| CHANGED)?;
            if durable {
                file.sync_all().map_err(|_| CHANGED)?;
                for folder in dest.ancestors().skip(1) {
                    if !directories.insert(folder.to_owned()) || folder == dir {
                        break;
                    }
                }
            }
        }
        hash.update(fastgate_base::fs::file::attributes(&meta).to_le_bytes());
        let path = name.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    for folder in directories.into_iter().rev() {
        fastgate_base::fs::atomic::flush_dir(&folder).map_err(|_| CHANGED)?;
    }
    Ok(fastgate_base::hex::encode(hash.finalize()))
}

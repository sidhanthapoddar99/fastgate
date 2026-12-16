//! What `fastgate uninstall` removes and what it leaves, found before anything is touched. A folder
//! counts as a home only when it holds a `VERSION` file, so a wrong `FASTGATE_HOME` never names a
//! folder of the person's own for removal.

use fastgate_store::{Area, Home, Located, VERSION_FILE};
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Lists the Docker containers the home whose database folder is the path started.
pub(super) type Containers = fn(&Path) -> fastgate_diag::Result<Vec<String>>;

/// Where to look, as this process's environment and build say.
#[derive(Debug)]
pub(super) struct Sources {
    /// The home this process uses, then the default home when `FASTGATE_HOME` names another.
    pub homes: Vec<Located>,
    /// The person's own home folder, which is never removed, nor any folder that holds it.
    pub user_home: Option<PathBuf>,
    /// The live queue's folder.
    pub queue: Option<PathBuf>,
    /// Scratch folders that runs use or left.
    pub scratch: Vec<PathBuf>,
    /// The folder of this account's RAM-backed run folders.
    pub tmpfs: Option<PathBuf>,
    /// The running program, or `None` when the system could not name it.
    pub program: Option<PathBuf>,
    /// `PATH`, to find other copies of the program.
    pub path: Option<OsString>,
    /// The system manager drop-in a person may have installed for exact write accounting.
    pub drop_in: Option<PathBuf>,
    pub containers: Containers,
}

/// What uninstall removes, in order, and what it leaves.
#[derive(Debug, Default, Serialize)]
pub(super) struct Plan {
    /// Removed in this order. The program comes last, so a failure before it leaves a program
    /// that can run uninstall again.
    pub items: Vec<Item>,
    pub left: Vec<Left>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Item {
    pub kind: Kind,
    pub path: PathBuf,
    /// The bytes it takes on disk, or `None` when they could not be counted.
    pub bytes: Option<u64>,
    /// Whether it is gone. Only a removal sets it.
    pub removed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Kind {
    /// A whole home.
    Home,
    /// One entry of a home whose cache stays.
    HomeEntry,
    Queue,
    Scratch,
    Tmpfs,
    Program,
}

impl Kind {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::HomeEntry => "home entry",
            Self::Queue => "queue",
            Self::Scratch => "scratch",
            Self::Tmpfs => "RAM folders",
            Self::Program => "program",
        }
    }
}

/// Something uninstall does not remove: a path or a container, and why it stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Left {
    pub what: String,
    pub why: String,
}

impl Plan {
    /// The plan for `sources`. With `keep_cache`, each home keeps its `cache` folder and its
    /// `VERSION`, so a later install finds the cached passes in the same home.
    pub(super) fn find(sources: &Sources, keep_cache: bool) -> fastgate_diag::Result<Self> {
        let mut plan = Self::default();
        for located in &sources.homes {
            plan.home(located, sources, keep_cache)?;
        }
        let others = [(Kind::Queue, sources.queue.as_ref())]
            .into_iter()
            .chain(sources.scratch.iter().map(|p| (Kind::Scratch, Some(p))))
            .chain([(Kind::Tmpfs, sources.tmpfs.as_ref())]);
        for (kind, path) in others {
            if let Some(path) = path {
                plan.add(kind, path);
            }
        }
        plan.program(sources);
        if let Some(drop_in) = sources.drop_in.as_deref().filter(|p| p.exists()) {
            plan.leave(
                drop_in.display().to_string(),
                "a system file that turns on exact write accounting; if it is no longer wanted, \
                 remove it with sudo, then run `sudo systemctl daemon-reload`",
            );
        }
        Ok(plan)
    }

    /// The bytes of every item that could be counted, and whether any could not.
    pub(super) fn total(&self) -> (u64, bool) {
        let counted = self.items.iter().filter_map(|i| i.bytes).sum();
        (counted, self.items.iter().any(|i| i.bytes.is_none()))
    }

    pub(super) fn leave(&mut self, what: impl Into<String>, why: impl Into<String>) {
        self.left.push(Left {
            what: what.into(),
            why: why.into(),
        });
    }

    fn home(
        &mut self,
        located: &Located,
        sources: &Sources,
        keep_cache: bool,
    ) -> fastgate_diag::Result<()> {
        let Some(home) = Home::existing(located)? else {
            if holds_only_the_queue(&located.path) {
                // A run with another home made the machine queue here before this home was used.
                self.add(Kind::Queue, &located.path);
            } else if located.path.symlink_metadata().is_ok() {
                let why = "it holds no VERSION file, so it is not a fastgate home";
                self.leave(located.path.display().to_string(), why);
            }
            return Ok(());
        };
        let root = home.root();
        let own = sources.user_home.as_deref();
        if own.is_some_and(|own| own.starts_with(root) || resolved(own).starts_with(root)) {
            let why = "it holds your home folder, so it is not removed";
            self.leave(root.display().to_string(), why);
            return Ok(());
        }
        self.containers(&Area::Db.path(root), sources.containers);
        if !keep_cache {
            self.add(Kind::Home, root);
            return Ok(());
        }
        let cache = Area::Cache.path(root);
        let entries = std::fs::read_dir(root).map_err(|e| list_fault(root, &e))?;
        for entry in entries {
            let path = entry.map_err(|e| list_fault(root, &e))?.path();
            if path != cache && path.file_name() != Some(VERSION_FILE.as_ref()) {
                self.add(Kind::HomeEntry, &path);
            }
        }
        if cache.exists() {
            self.leave(
                cache.display().to_string(),
                "--keep-cache keeps the cached passes, which a later install in this home reuses",
            );
        }
        Ok(())
    }

    /// Names each test database container the home started, which stays in Docker.
    fn containers(&mut self, db: &Path, list: Containers) {
        match list(db) {
            Ok(names) => {
                for name in names {
                    let why = format!(
                        "a test database container this home started; remove it with `docker rm -f {name}`"
                    );
                    self.leave(name, why);
                }
            }
            Err(d) => {
                let why = format!(
                    "the test database containers this home started could not be listed ({}); \
                     look for them with `docker ps -a`",
                    d.cause
                );
                self.leave(db.display().to_string(), why);
            }
        }
    }

    /// Adds `path` when it is there and no item already holds it. An item it holds goes, since
    /// removing `path` removes it too.
    fn add(&mut self, kind: Kind, path: &Path) {
        let Ok(meta) = path.symlink_metadata() else {
            return;
        };
        if self.items.iter().any(|i| path.starts_with(&i.path)) {
            return;
        }
        self.items.retain(|i| !i.path.starts_with(path));
        self.items.push(Item {
            kind,
            path: path.to_path_buf(),
            bytes: fastgate_status::builds::allocated(path, &meta).ok(),
            removed: false,
        });
    }

    fn program(&mut self, sources: &Sources) {
        let Some(program) = &sources.program else {
            let why = "the system could not name the running program; remove it by hand";
            self.leave("fastgate", why);
            return;
        };
        if fastgate_base::fs::erase::RUNNING_PROGRAM {
            self.add(Kind::Program, program);
        } else {
            self.leave(
                program.display().to_string(),
                "Windows cannot delete a running program; delete it once this command ends",
            );
        }
        for other in copies(sources.path.as_ref(), program) {
            let why = "another fastgate on PATH; remove it by hand if it is yours";
            self.leave(other.display().to_string(), why);
        }
    }
}

/// Each `fastgate` on `path` that is not `program`, once.
fn copies(path: Option<&OsString>, program: &Path) -> Vec<PathBuf> {
    let name = format!("fastgate{}", std::env::consts::EXE_SUFFIX);
    let ours = resolved(program);
    let mut found: Vec<PathBuf> = Vec::new();
    for dir in path.map(std::env::split_paths).into_iter().flatten() {
        let candidate = dir.join(&name);
        let real = resolved(&candidate);
        if candidate.is_file() && real != ours && !found.iter().any(|f| resolved(f) == real) {
            found.push(candidate);
        }
    }
    found
}

/// `path` with its links followed, or as it is when that fails.
fn resolved(path: &Path) -> PathBuf {
    fastgate_base::path::canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

fn list_fault(root: &Path, e: &std::io::Error) -> Box<fastgate_diag::Diagnostic> {
    fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::cli::UNINSTALL_INCOMPLETE,
        format!("{} could not be listed: {e}", root.display()),
    )
    .boxed()
}

/// Whether `dir` is a real folder whose one entry is the machine queue's `queue/` folder.
fn holds_only_the_queue(dir: &Path) -> bool {
    let real_dir = dir.symlink_metadata().is_ok_and(|m| m.is_dir());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let names: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|e| (e.file_name(), e.file_type().is_ok_and(|t| t.is_dir())))
        .collect();
    real_dir && matches!(names.as_slice(), [(name, true)] if name == Area::Queue.name())
}

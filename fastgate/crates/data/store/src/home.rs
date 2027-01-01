//! An open home: located, in a format this build knows, with its folders created. Every write to the
//! home goes through a path this type gives, so each entry's path is spelt once.

mod go_temp;

use crate::fault;
use crate::first_use;
use crate::layout::{Area, CacheShare, Kind, VERSION_FILE};
use crate::locate::Located;
use crate::project::ProjectId;
use crate::version::{self, Version};
use fastgate_base::fs::atomic::{self, Written};
use fastgate_base::fs::io_fault;
use fastgate_base::fs::regular;
use fastgate_diag::{Diagnostic, Location, codes::home as code};
use std::path::{Path, PathBuf};

/// An open home: its folders exist, and its `VERSION` names a format this build can use.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
    warnings: Vec<Diagnostic>,
}

impl Home {
    /// The home at `located` for a command that only reads, or `None` when no home is there yet.
    /// Nothing is created: a home that exists must name a format this build can read.
    pub fn existing(located: &Located) -> fastgate_diag::Result<Option<Self>> {
        #[cfg(any(test, feature = "test-home"))]
        crate::account::refused(&located.path)?;
        let root = match fastgate_base::path::canonical(&located.path) {
            Ok(root) => root,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_fault(&located.path, "resolved", &e)),
        };
        let Some(found) = version::read(&root)? else {
            return Ok(None);
        };
        version::check(&root, found, Version::OURS)?;
        Ok(Some(Self {
            root,
            warnings: Vec::new(),
        }))
    }

    /// Opens the home at `located`, creating it on first use.
    ///
    /// The first `VERSION` is published only if none is there, and the one that is there afterwards
    /// is read and checked before anything else is created, so two builds opening a new home at once
    /// agree on one format.
    pub fn open(located: &Located) -> fastgate_diag::Result<Self> {
        #[cfg(any(test, feature = "test-home"))]
        crate::account::refused(&located.path)?;
        let mut written = atomic::create_dir(&located.path)?;
        let root = fastgate_base::path::canonical(&located.path)
            .map_err(|e| io_fault(&located.path, "resolved", &e))?;
        let found = match version::read(&root)? {
            Some(v) => v,
            None => {
                first_use::allowed(&root)?;
                let (v, w) = publish_first(&root, Version::OURS)?;
                written = written.and(w);
                v
            }
        };
        version::check(&root, found, Version::OURS)?;
        for area in Area::ALL.iter().filter(|a| a.created_with_home()) {
            written = written.and(entry_dir(&area.path(&root))?);
        }
        let warnings = not_durable(&root, written).into_iter().collect();
        Ok(Self { root, warnings })
    }

    /// A test's own home at `path`. Opens as any home does, so it refuses the account's own.
    #[cfg(any(test, feature = "test-home"))]
    #[track_caller]
    pub fn fixture(path: impl Into<PathBuf>) -> Self {
        let source = crate::Source::Variable;
        let path = path.into();
        Self::open(&Located { path, source }).expect("the test's home opens")
    }

    /// Warnings from opening the home, such as a write that may not survive a power cut. A command
    /// adds them to its output.
    pub fn warnings(&self) -> &[Diagnostic] {
        &self.warnings
    }

    /// The home's folder, with any link in its path resolved once.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, area: Area) -> PathBuf {
        area.path(&self.root)
    }

    /// The project's folder in a per-project entry, created when missing, with how durable its
    /// creation was. The folder records the exact ID in `.project-id`; a folder that records another
    /// ID is an error, never shared.
    pub fn project_dir(
        &self,
        area: Area,
        project: &ProjectId,
    ) -> fastgate_diag::Result<(PathBuf, Written)> {
        if area.kind() != Kind::PerProject {
            return Err(Diagnostic::error(
                &fastgate_diag::codes::cli::INTERNAL,
                format!("`{}` holds no per-project folders", area.name()),
            )
            .boxed());
        }
        let written = entry_dir(&self.path(area))?;
        let dir = self.path(area).join(project.folder_name());
        let written = written.and(entry_dir(&dir)?);
        let written = written.and(claim(&dir, project)?);
        Ok((dir, written))
    }

    /// The projects that have a folder in a per-project entry, by the ID that each folder records.
    /// A folder that records none, or another one than its name says, is no project's.
    pub fn projects_in(&self, area: Area) -> fastgate_diag::Result<Vec<ProjectId>> {
        let dir = self.path(area);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_fault(&dir, "listed", &e)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| io_fault(&dir, "listed", &e))?;
            let claim = read_claim(&entry.path().join(PROJECT_ID_FILE));
            let id = claim
                .ok()
                .flatten()
                .and_then(|id| String::from_utf8(id).ok());
            let id = id.and_then(|id| ProjectId::explicit(id.trim_end()).ok());
            found.extend(id.filter(|id| *entry.file_name() == *id.folder_name()));
        }
        Ok(found)
    }

    /// One owner's subfolder of the project's cache folder, created when missing, with how durable
    /// its creation was. Every worktree of a project shares it.
    pub fn cache_dir(
        &self,
        share: CacheShare,
        project: &ProjectId,
    ) -> fastgate_diag::Result<(PathBuf, Written)> {
        let (dir, written) = self.project_dir(Area::Cache, project)?;
        let dir = dir.join(share.name());
        let written = written.and(entry_dir(&dir)?);
        Ok((dir, written))
    }
}

/// Publishes `ours` as the home's first `VERSION` unless another build published first, then reads
/// whichever is there: the caller checks that one, never its own.
fn publish_first(root: &Path, ours: Version) -> fastgate_diag::Result<(Version, Written)> {
    let (_, written) = atomic::create_new(&root.join(VERSION_FILE), ours.text().as_bytes())?;
    let found = version::read(root)?.ok_or_else(|| {
        io_fault(
            root,
            "read",
            &std::io::Error::other("VERSION vanished after it was published"),
        )
    })?;
    Ok((found, written))
}

/// `FG5017` for a write whose durability is unknown.
fn not_durable(root: &Path, written: Written) -> Option<Diagnostic> {
    match written {
        Written::Durable => None,
        Written::DurabilityUnknown(e) => Some(
            Diagnostic::warning(
                &code::NOT_DURABLE,
                format!(
                    "a write in {} may not survive a power cut: {e}",
                    root.display()
                ),
            )
            .about("fastgate's home")
            .at(Location::file(root)),
        ),
    }
}

/// The file in a project folder that names the project that owns it.
pub const PROJECT_ID_FILE: &str = ".project-id";

/// Records `project` in `dir`, or checks the record another process wrote first. The record is
/// read as a bounded regular file, so a link or a pipe put there cannot redirect or block the check.
fn claim(dir: &Path, project: &ProjectId) -> fastgate_diag::Result<Written> {
    let file = dir.join(PROJECT_ID_FILE);
    let text = format!("{project}\n");
    // A folder already claimed is only read, so opening a known project writes nothing.
    let (found, written) = match read_claim(&file)? {
        Some(found) => (found, Written::DurabilityUnknown(atomic::made_by_another())),
        None => {
            let (made, written) = atomic::create_new(&file, text.as_bytes())?;
            if made {
                return Ok(written);
            }
            let found = read_claim(&file)?
                .ok_or_else(|| io_fault(&file, "read", &std::io::ErrorKind::NotFound.into()))?;
            (found, written)
        }
    };
    if found == text.as_bytes() {
        return Ok(written);
    }
    Err(Diagnostic::error(
        &code::PROJECT_CLASH,
        format!(
            "{} belongs to another project, not `{project}`",
            dir.display()
        ),
    )
    .at(Location::file(&file))
    .boxed())
}

/// The claim's bytes, or none when no claim exists yet. A claim too long to be any project's ID
/// reads as empty, so it never matches.
fn read_claim(file: &Path) -> fastgate_diag::Result<Option<Vec<u8>>> {
    match regular::read(file, fastgate_base::MAX_ID_LEN + 1) {
        Ok(found) => Ok(found),
        Err(regular::Refused::NotRegular(what)) => Err(fault::wrong_kind(file, what)),
        Err(regular::Refused::TooLong) => Ok(Some(Vec::new())),
        Err(regular::Refused::Failed(e)) => Err(io_fault(file, "read", &e)),
    }
}

/// A folder below the root: created when missing, and refused when it is a link or not a folder,
/// because a link could point into another owner's folder or out of the home. Every owner creates
/// its own folders below its area through this, at every level.
pub fn entry_dir(dir: &Path) -> fastgate_diag::Result<Written> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if fastgate_base::fs::file::is_link(&m) => Err(fault::wrong_kind(
            dir,
            "a link, and entries below the home's root may not be links. To keep it on another disk, \
             set FASTGATE_HOME to a folder there, or mount that folder here with `mount --bind`",
        )),
        Ok(m) if m.is_dir() => Ok(Written::Durable),
        Ok(_) => Err(fault::wrong_kind(dir, "not a folder")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let written = atomic::create_dir(dir)?;
            regular::open_plain_dir(dir).map_err(|e| io_fault(dir, "verified", &e))?;
            Ok(written)
        }
        Err(e) => Err(io_fault(dir, "read", &e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;

    fn located(dir: &Path) -> Located {
        Located {
            path: dir.join("home"),
            source: Source::Variable,
        }
    }

    #[test]
    fn first_use_creates_the_layout_and_version() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        assert_eq!(
            std::fs::read_to_string(home.root().join(VERSION_FILE)).expect("VERSION"),
            Version::OURS.text()
        );
        for area in Area::ALL {
            assert_eq!(
                home.path(area).is_dir(),
                area.created_with_home(),
                "{}",
                area.name()
            );
        }
        Home::open(&located(dir.path())).expect("a second open");
    }

    #[test]
    fn a_hand_written_config_is_kept_on_first_use() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(root.join("fastgate.yaml"), "check-updates: false\n").expect("write");
        Home::open(&located(dir.path())).expect("open");
        assert_eq!(
            std::fs::read_to_string(root.join("fastgate.yaml")).expect("read"),
            "check-updates: false\n"
        );
    }

    #[test]
    fn a_newer_home_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(root.join(VERSION_FILE), "99 99\n").expect("write");
        let d = Home::open(&located(dir.path())).expect_err("newer");
        assert_eq!(d.code.id, code::NEWER_HOME.id);
        assert!(!Area::Cache.path(&root).exists());
    }

    #[test]
    fn project_folders_live_only_in_per_project_entries() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let id = ProjectId::explicit("p").expect("id");
        let (cache, _) = home.project_dir(Area::Cache, &id).expect("cache dir");
        assert_eq!(cache, home.root().join("cache").join(id.folder_name()));
        assert!(cache.is_dir());
        let _ = home
            .project_dir(Area::Cache, &id)
            .expect("again, the same project");
        assert!(home.project_dir(Area::Queue, &id).is_err());
    }

    #[test]
    fn the_projects_of_an_entry_are_those_whose_folders_record_them() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let id = |id: &str| ProjectId::explicit(id).expect("id");
        for project in ["p", "Q"] {
            let _ = home.project_dir(Area::Logs, &id(project)).expect("claimed");
        }
        let logs = home.path(Area::Logs);
        std::fs::create_dir(logs.join("unclaimed")).expect("mkdir");
        std::fs::create_dir(logs.join("copied")).expect("mkdir");
        std::fs::write(logs.join("copied").join(PROJECT_ID_FILE), "p\n").expect("write");
        let mut found = home.projects_in(Area::Logs).expect("listed");
        found.sort_by_key(ToString::to_string);
        assert_eq!(found, [id("Q"), id("p")]);
        assert_eq!(home.projects_in(Area::Removed).expect("no folder"), []);
    }

    /// A folder that cannot be written proves the second open only read its claim.
    #[cfg(unix)]
    #[test]
    fn opening_a_claimed_project_folder_again_writes_nothing() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let id = ProjectId::explicit("p").expect("id");
        let (cache, _) = home
            .cache_dir(CacheShare::Results, &id)
            .expect("first open");
        let project = cache.parent().expect("project folder").to_owned();
        let mode = |bits| std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(&project, mode(0o555)).expect("make read-only");
        let again = home.cache_dir(CacheShare::Results, &id);
        std::fs::set_permissions(&project, mode(0o700)).expect("make writable");
        assert_eq!(again.expect("a read-only claimed folder").0, cache);
        let other = ProjectId::explicit("q").expect("id");
        let clash = std::fs::write(project.join(PROJECT_ID_FILE), format!("{other}\n"));
        clash.expect("rewrite the claim");
        let d = home.cache_dir(CacheShare::Results, &id).expect_err("clash");
        assert_eq!(d.code.id, code::PROJECT_CLASH.id);
    }

    #[test]
    fn a_cache_share_is_its_owners_subfolder_of_the_project_folder() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let id = ProjectId::explicit("p").expect("id");
        let (lint, _) = home.cache_dir(CacheShare::Lint, &id).expect("lint dir");
        let (project, _) = home.project_dir(Area::Cache, &id).expect("project dir");
        assert_eq!(lint, project.join("lint"));
        assert!(lint.is_dir());
        let _ = home.cache_dir(CacheShare::Lint, &id).expect("again");
    }

    fn v(written: u32, oldest: u32) -> Version {
        Version { written, oldest }
    }

    #[test]
    fn an_older_build_never_lowers_the_format_of_a_newer_home_it_can_use() {
        let dir = tempfile::tempdir().expect("temp");
        let version = dir.path().join("home").join(VERSION_FILE);
        Home::open(&located(dir.path())).expect("first");
        std::fs::write(&version, "2 1\n").expect("a newer build's version");
        Home::open(&located(dir.path())).expect("still usable");
        assert_eq!(std::fs::read_to_string(&version).expect("read"), "2 1\n");
    }

    /// Two builds both read "missing", then publish in turn: the second must check the first's
    /// version, never replace it. A replacing write would leave the second's text.
    #[test]
    fn two_formats_that_both_found_no_version_agree_on_the_first_published() {
        for (first, second) in [(v(2, 1), v(1, 1)), (v(1, 1), v(2, 1))] {
            let dir = tempfile::tempdir().expect("temp");
            let root = dir.path().join("home");
            let _ = atomic::create_dir(&root).expect("mkdir");
            assert!(version::read(&root).expect("read").is_none());
            let (won, _) = publish_first(&root, first).expect("first");
            let (seen, written) = publish_first(&root, second).expect("second");
            assert_eq!(won, first);
            assert_eq!(seen, first, "the second build checks the first's version");
            assert!(
                matches!(written, Written::DurabilityUnknown(_)),
                "the loser cannot vouch"
            );
            assert_eq!(version::read(&root).expect("read"), Some(first));
        }
    }

    #[test]
    fn a_losing_publisher_surfaces_unknown_durability() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        let _ = atomic::create_dir(&root).expect("mkdir");
        let _ = publish_first(&root, Version::OURS).expect("first");
        let w = publish_first(&root, Version::OURS).expect("second").1;
        let d = not_durable(&root, w).expect("a warning");
        assert_eq!(d.code.id, code::NOT_DURABLE.id);
        assert_eq!(d.severity, fastgate_diag::Severity::Warning);
        let home = Home::open(&located(dir.path())).expect("open");
        assert!(home.warnings().is_empty(), "{:?}", home.warnings());
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_as_the_project_record_is_refused_without_blocking() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let id = ProjectId::explicit("p").expect("id");
        let folder = home.path(Area::Runs).join(id.folder_name());
        let _ = atomic::create_dir(&folder).expect("mkdir");
        let made = std::process::Command::new("mkfifo")
            .arg(folder.join(PROJECT_ID_FILE))
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let d = home.project_dir(Area::Runs, &id).expect_err("a pipe");
        assert_eq!(d.code.id, code::WRONG_KIND.id);
    }

    #[test]
    fn many_opens_of_a_new_home_at_once_agree() {
        let dir = tempfile::tempdir().expect("temp");
        let at = located(dir.path());
        std::thread::scope(|s| {
            for _ in 0..16 {
                s.spawn(|| Home::open(&at).expect("open"));
            }
        });
        let text =
            std::fs::read_to_string(dir.path().join("home").join(VERSION_FILE)).expect("read");
        assert_eq!(text, Version::OURS.text());
    }

    #[test]
    fn state_without_a_version_is_not_first_use() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        std::fs::create_dir_all(root.join("runs")).expect("mkdir");
        let d = Home::open(&located(dir.path())).expect_err("unknown state");
        assert_eq!(d.code.id, code::UNKNOWN_STATE.id);
        assert!(!root.join(VERSION_FILE).exists(), "nothing written");
    }

    /// Windows resolves a home to its verbatim form; the home keeps the plain form, so a home
    /// named either way has one root, and it matches the path a user or tool writes.
    #[cfg(windows)]
    #[test]
    fn a_verbatim_home_and_its_plain_form_open_the_same_root() {
        let dir = tempfile::tempdir().expect("temp");
        let plain = Home::open(&located(dir.path()))
            .expect("plain")
            .root()
            .to_path_buf();
        let verbatim = std::fs::canonicalize(dir.path()).expect("verbatim");
        assert!(verbatim.to_string_lossy().starts_with(r"\\?\"));
        let other = Home::open(&located(&verbatim)).expect("verbatim");
        assert_eq!(other.root(), plain);
        assert!(!plain.to_string_lossy().starts_with(r"\\?\"));
        let read = Home::existing(&located(&verbatim))
            .expect("read")
            .expect("home");
        assert_eq!(read.root(), plain);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_below_the_root_is_refused_and_a_link_at_the_root_is_fine() {
        let dir = tempfile::tempdir().expect("temp");
        let real = dir.path().join("real-home");
        std::fs::create_dir_all(&real).expect("mkdir");
        std::os::unix::fs::symlink(&real, dir.path().join("home")).expect("link");
        let home = Home::open(&located(dir.path())).expect("a link at the root");
        assert_eq!(home.root(), std::fs::canonicalize(&real).expect("real"));
        std::fs::remove_dir(real.join("queue")).expect("rmdir");
        std::os::unix::fs::symlink(dir.path(), real.join("queue")).expect("link");
        let d = Home::open(&located(dir.path())).expect_err("a link below");
        assert_eq!(d.code.id, code::WRONG_KIND.id);
        for way in ["set FASTGATE_HOME", "mount --bind"] {
            assert!(d.cause.contains(way), "{}", d.cause);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_new_home_is_private() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let mode = std::fs::metadata(home.root())
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn a_folder_that_records_another_project_is_refused() {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::open(&located(dir.path())).expect("open");
        let id = ProjectId::explicit("p").expect("id");
        let (folder, _) = home.project_dir(Area::Runs, &id).expect("runs");
        std::fs::write(folder.join(PROJECT_ID_FILE), "other\n").expect("write");
        let d = home.project_dir(Area::Runs, &id).expect_err("clash");
        assert_eq!(d.code.id, code::PROJECT_CLASH.id);
    }
}

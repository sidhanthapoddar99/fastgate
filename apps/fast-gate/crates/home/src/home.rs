//! An open home: located, in a format this build knows, with its folders created. Every write to the
//! home goes through a path this type gives, so each entry's path is spelt once.

use crate::atomic::{self, TEMP_PREFIX};
use crate::layout::{Area, Kind, VERSION_FILE};
use crate::locate::Located;
use crate::project::ProjectId;
use crate::version::{self, Version};
use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use std::path::{Path, PathBuf};

/// An open home: its folders exist, and its `VERSION` names a format this build can use.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    /// Opens the home at `located`, creating it on first use.
    pub fn open(located: &Located) -> fast_gate_diag::Result<Self> {
        Self::open_as(located, Version::OURS)
    }

    /// [`Home::open`] as a build that writes `ours`, so a test can play an older or a newer build.
    ///
    /// The first `VERSION` is published only if none is there, and the one that is there afterwards
    /// is read and checked before anything else is created, so two builds opening a new home at once
    /// agree on one format.
    pub fn open_as(located: &Located, ours: Version) -> fast_gate_diag::Result<Self> {
        atomic::create_dir(&located.path)?;
        let root = std::fs::canonicalize(&located.path).map_err(|e| io_error(&located.path, &e))?;
        let found = match version::read(&root)? {
            Some(v) => v,
            None => {
                first_use_allowed(&root)?;
                let _ = atomic::create_new(&root.join(VERSION_FILE), ours.text().as_bytes())?;
                version::read(&root)?.ok_or_else(|| {
                    io_error(
                        &root,
                        &std::io::Error::other("VERSION vanished after it was written"),
                    )
                })?
            }
        };
        version::check(&root, found, ours)?;
        for area in Area::ALL.iter().filter(|a| a.created_with_home()) {
            entry_dir(&area.path(&root))?;
        }
        Ok(Self { root })
    }

    /// The home's folder, with any link in its path resolved once.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, area: Area) -> PathBuf {
        area.path(&self.root)
    }

    /// The project's folder in a per-project entry, created when missing. The folder records the
    /// exact ID in `.project-id`; a folder that records another ID is an error, never shared.
    pub fn project_dir(&self, area: Area, project: &ProjectId) -> fast_gate_diag::Result<PathBuf> {
        if area.kind() != Kind::PerProject {
            return Err(Box::new(Diagnostic::error(
                &fast_gate_diag::codes::cli::INTERNAL,
                format!("`{}` holds no per-project folders", area.name()),
            )));
        }
        entry_dir(&self.path(area))?;
        let dir = self.path(area).join(project.folder_name());
        entry_dir(&dir)?;
        claim(&dir, project)?;
        Ok(dir)
    }
}

/// The file in a project folder that names the project that owns it.
pub const PROJECT_ID_FILE: &str = ".project-id";

/// Records `project` in `dir`, or checks the record another process wrote first.
fn claim(dir: &Path, project: &ProjectId) -> fast_gate_diag::Result<()> {
    let file = dir.join(PROJECT_ID_FILE);
    let text = format!("{project}\n");
    if atomic::create_new(&file, text.as_bytes())?.0 {
        return Ok(());
    }
    let mut found = String::new();
    std::fs::File::open(&file)
        .and_then(|f| std::io::Read::read_to_string(&mut std::io::Read::take(f, 128), &mut found))
        .map_err(|e| io_error(&file, &e))?;
    if found == text {
        return Ok(());
    }
    Err(Box::new(
        Diagnostic::error(
            &code::PROJECT_CLASH,
            format!(
                "{} belongs to another project, not `{project}`",
                dir.display()
            ),
        )
        .at(Location::file(&file)),
    ))
}

/// A home with no `VERSION` is new only when it is empty, or holds just `config.toml` and other
/// processes' temporary files. Anything else is state in an unknown format. A `VERSION` that appears
/// meanwhile means another process published first, which is fine: the caller reads it next.
fn first_use_allowed(root: &Path) -> fast_gate_diag::Result<()> {
    let entries = std::fs::read_dir(root).map_err(|e| io_error(root, &e))?;
    let mut others = Vec::new();
    for entry in entries {
        let name = entry.map_err(|e| io_error(root, &e))?.file_name();
        let name = name.to_string_lossy();
        if name != Area::Config.name() && !name.starts_with(TEMP_PREFIX) {
            others.push(name.into_owned());
        }
    }
    if others.is_empty() || std::fs::symlink_metadata(root.join(VERSION_FILE)).is_ok() {
        return Ok(());
    }
    others.sort();
    others.truncate(5);
    Err(Box::new(
        Diagnostic::error(
            &code::UNKNOWN_STATE,
            format!("{} holds state but no VERSION", root.display()),
        )
        .note(format!("it holds {}", others.join(", ")))
        .at(Location::file(root)),
    ))
}

/// A folder below the root: created when missing, and refused when it is a link or not a folder,
/// because a link could point into another owner's folder or out of the home.
fn entry_dir(dir: &Path) -> fast_gate_diag::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() => Err(wrong_kind(
            dir,
            "a link; entries below the home's root may not be links",
        )),
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(wrong_kind(dir, "not a folder")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => atomic::create_dir(dir),
        Err(e) => Err(io_error(dir, &e)),
    }
}

fn wrong_kind(path: &Path, what: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(&code::WRONG_KIND, format!("{} is {what}", path.display()))
            .at(Location::file(path)),
    )
}

fn io_error(path: &Path, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::HOME_IO,
            format!("{} could not be read: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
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
        std::fs::write(root.join("config.toml"), "[cache]\n").expect("write");
        Home::open(&located(dir.path())).expect("open");
        assert_eq!(
            std::fs::read_to_string(root.join("config.toml")).expect("read"),
            "[cache]\n"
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
        let cache = home.project_dir(Area::Cache, &id).expect("cache dir");
        assert_eq!(cache, home.root().join("cache").join(id.folder_name()));
        assert!(cache.is_dir());
        home.project_dir(Area::Cache, &id)
            .expect("again, the same project");
        assert!(home.project_dir(Area::Queue, &id).is_err());
    }

    fn v(written: u32, oldest: u32) -> Version {
        Version { written, oldest }
    }

    #[test]
    fn whichever_build_publishes_first_wins_and_the_other_checks_it() {
        // An older build first: a newer build that can still use format 1 opens it as it is.
        let dir = tempfile::tempdir().expect("temp");
        Home::open_as(&located(dir.path()), v(1, 1)).expect("older first");
        Home::open_as(&located(dir.path()), v(2, 1)).expect("newer second");
        let text =
            std::fs::read_to_string(dir.path().join("home").join(VERSION_FILE)).expect("read");
        assert_eq!(text, "1 1\n");
        // A breaking build first: the older build is refused and creates nothing more.
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("mkdir");
        std::fs::write(root.join(VERSION_FILE), "3 2\n").expect("write");
        let d = Home::open_as(&located(dir.path()), v(1, 1)).expect_err("older second");
        assert_eq!(d.code.id, code::NEWER_HOME.id);
        assert_eq!(std::fs::read_dir(&root).expect("list").count(), 1);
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
    }

    #[cfg(unix)]
    #[test]
    fn a_new_home_is_private() {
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
        let folder = home.project_dir(Area::Runs, &id).expect("runs");
        std::fs::write(folder.join(PROJECT_ID_FILE), "other\n").expect("write");
        let d = home.project_dir(Area::Runs, &id).expect_err("clash");
        assert_eq!(d.code.id, code::PROJECT_CLASH.id);
    }
}

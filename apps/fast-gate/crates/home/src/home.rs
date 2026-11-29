//! An open home: located, in a format this build knows, with its folders created. Every write to the
//! home goes through a path this type gives, so each entry's path is spelt once.

use crate::layout::{Area, Kind};
use crate::locate::Located;
use crate::project::ProjectId;
use crate::{atomic, version};
use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    /// Opens the home at `located`, creating it on first use. Many processes may open one home at
    /// once: folders are created idempotently and `VERSION` is written atomically, so each sees a
    /// whole home. A home in a newer format, or with a broken `VERSION`, is refused before anything
    /// is written.
    pub fn open(located: &Located) -> fast_gate_diag::Result<Self> {
        let root = located.path.clone();
        create_dir(&root)?;
        match version::read(&root)? {
            Some(format) => version::check(&root, format)?,
            None => atomic::write(&root.join(crate::VERSION_FILE), version::text().as_bytes())?,
        }
        for area in Area::ALL.iter().filter(|a| a.created_with_home()) {
            create_dir(&area.path(&root))?;
        }
        Ok(Self { root })
    }

    /// The home's folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The path of one entry. Only the entry's owner crate writes there.
    pub fn path(&self, area: Area) -> PathBuf {
        area.path(&self.root)
    }

    /// One project's folder in a per-project entry, such as `cache/<id>/`, created when missing.
    pub fn project_dir(&self, area: Area, project: &ProjectId) -> fast_gate_diag::Result<PathBuf> {
        if area.kind() != Kind::PerProject {
            return Err(Box::new(Diagnostic::error(
                &fast_gate_diag::codes::cli::INTERNAL,
                format!("`{}` holds no per-project folders", area.name()),
            )));
        }
        let dir = self.path(area).join(project.as_str());
        create_dir(&dir)?;
        Ok(dir)
    }
}

fn create_dir(dir: &Path) -> fast_gate_diag::Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| {
        Box::new(
            Diagnostic::error(
                &code::HOME_IO,
                format!("{} could not be created: {e}", dir.display()),
            )
            .at(Location::file(dir)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Source, VERSION_FILE};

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
            version::text()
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
        std::fs::write(root.join(VERSION_FILE), "99\n").expect("write");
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
        assert_eq!(cache, home.root().join("cache/p"));
        assert!(cache.is_dir());
        assert!(home.project_dir(Area::Queue, &id).is_err());
    }
}

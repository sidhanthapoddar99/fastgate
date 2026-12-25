//! Whether a home with no `VERSION` is new. A new home is empty, or holds just a regular
//! `fastgate.yaml` or the settings beside it, other processes' temporary files and the machine
//! queue's `queue/` folder; a `VERSION` file another process is publishing at the same moment is
//! fine too. Anything else is state in an unknown format, which no build may
//! stamp with its own.

use crate::layout::{Area, VERSION_FILE};
use fastgate_base::config_files::{OLD_ASIDE, OLD_MAIN};
use fastgate_base::fs::atomic::TEMP_PREFIX;
use fastgate_base::fs::io_fault;
use fastgate_diag::{Diagnostic, Location, Result, codes::home as code};
use std::path::Path;

/// The most names a diagnostic lists; the scan stops after one more.
const SHOWN: usize = 5;

/// The folder of the settings of one language.
const LANGUAGES: &str = "languages";

/// The entries a new home may not hold: at most [`SHOWN`] names, and whether there are more.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub names: Vec<String>,
    pub more: bool,
}

impl Scan {
    pub fn is_clean(&self) -> bool {
        self.names.is_empty()
    }
}

/// Lists `root` until it has found [`SHOWN`] entries a new home may not hold, and one more. A listing
/// error is an error, never a clean home.
pub fn scan(root: &Path) -> Result<Scan> {
    let mut found = Scan::default();
    for entry in std::fs::read_dir(root).map_err(|e| io_fault(root, "listed", &e))? {
        let entry = entry.map_err(|e| io_fault(root, "listed", &e))?;
        let kind = entry
            .file_type()
            .map_err(|e| io_fault(&entry.path(), "read", &e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let may_hold = name == Area::Config.name()
            || name == OLD_MAIN
            || name == OLD_ASIDE
            || name == Area::Tui.name()
            || name == VERSION_FILE
            || name.starts_with(TEMP_PREFIX);
        // The machine queue lives in `queue/` under the default home whatever home a run uses, so
        // a run with another home may have made it before this home was first used.
        let folder = name == Area::Queue.name() || name == LANGUAGES;
        if (may_hold && kind.is_file()) || (folder && kind.is_dir()) {
            continue;
        }
        if found.names.len() == SHOWN {
            found.more = true;
            break;
        }
        found.names.push(name);
    }
    Ok(found)
}

/// An error unless the home at `root`, which had no `VERSION` when read, may be used as new. A
/// `VERSION` that appears meanwhile means another process published first, which is fine: the
/// caller reads it next.
pub fn allowed(root: &Path) -> Result<()> {
    let found = scan(root)?;
    if found.is_clean() || std::fs::symlink_metadata(root.join(VERSION_FILE)).is_ok() {
        return Ok(());
    }
    Err(Box::new(unknown_state(root, &found)))
}

/// `FG5013`, naming what the home holds.
pub fn unknown_state(root: &Path, found: &Scan) -> Diagnostic {
    let more = if found.more { " and more" } else { "" };
    Diagnostic::error(
        &code::UNKNOWN_STATE,
        format!("{} holds state but no VERSION", root.display()),
    )
    .note(format!("it holds {}{more}", found.names.join(", ")))
    .at(Location::file(root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::config_files::MAIN;

    #[test]
    fn a_new_home_holds_only_regular_files_by_the_allowed_names() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path();
        assert!(scan(root).expect("scan").is_clean());
        std::fs::write(root.join(MAIN), "").expect("write");
        std::fs::write(root.join(OLD_MAIN), "").expect("write");
        std::fs::write(root.join(OLD_ASIDE), "").expect("write");
        std::fs::write(root.join(format!("{TEMP_PREFIX}1-x")), "").expect("write");
        assert!(scan(root).expect("scan").is_clean());
        std::fs::create_dir(root.join(format!("{TEMP_PREFIX}2-y"))).expect("mkdir");
        assert_eq!(
            scan(root).expect("scan").names,
            [format!("{TEMP_PREFIX}2-y")]
        );
    }

    #[test]
    fn a_new_home_may_hold_the_machine_queue_folder() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::create_dir(dir.path().join(Area::Queue.name())).expect("mkdir");
        assert!(scan(dir.path()).expect("scan").is_clean());
        std::fs::remove_dir(dir.path().join(Area::Queue.name())).expect("rmdir");
        std::fs::write(dir.path().join(Area::Queue.name()), "").expect("write");
        assert_eq!(scan(dir.path()).expect("scan").names, [Area::Queue.name()]);
    }

    #[test]
    fn a_new_home_may_hold_settings_that_a_person_wrote() {
        let dir = tempfile::tempdir().expect("temp");
        for file in [Area::Config.name(), OLD_MAIN] {
            std::fs::write(dir.path().join(file), "").expect("write");
        }
        std::fs::create_dir(dir.path().join(LANGUAGES)).expect("mkdir");
        assert!(scan(dir.path()).expect("scan").is_clean());
    }

    #[test]
    fn a_folder_with_the_name_of_the_settings_is_state_and_no_config() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::create_dir(dir.path().join(MAIN)).expect("mkdir");
        let d = allowed(dir.path()).expect_err("unknown state");
        assert_eq!(d.code.id, code::UNKNOWN_STATE.id);
    }

    #[test]
    fn the_scan_stops_after_the_names_it_shows() {
        let dir = tempfile::tempdir().expect("temp");
        for n in 0..50 {
            std::fs::write(dir.path().join(format!("f{n}")), "").expect("write");
        }
        let found = scan(dir.path()).expect("scan");
        assert_eq!(found.names.len(), SHOWN);
        assert!(found.more);
        let note = unknown_state(dir.path(), &found).notes.join(" ");
        assert!(note.ends_with(" and more"), "{note}");
    }

    #[cfg(unix)]
    #[test]
    fn a_home_that_cannot_be_listed_is_an_error_not_new() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        std::fs::create_dir(&root).expect("mkdir");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let listed = std::fs::read_dir(&root).is_ok();
        let result = scan(&root);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        if !listed {
            assert_eq!(result.expect_err("unlistable").code.id, code::HOME_IO.id);
        }
    }
}

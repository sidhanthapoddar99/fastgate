//! Reads and writes the home's `tui.toml`. The view's settings module owns the file's text; this
//! module finds the file, reads it bounded and without following a link, and replaces it atomically.

use fastgate_base::fs::atomic;
use fastgate_base::fs::io_fault;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, codes::home as code};
use fastgate_store::{Area, Home, fault};
use fastgate_tui::settings::{self, MAX_BYTES};
use std::path::{Path, PathBuf};

/// The theme name saved in the home at `root`, as written, or `None` when none is saved.
pub(crate) fn saved_theme(root: &Path) -> fastgate_diag::Result<Option<String>> {
    let path = Area::Tui.path(root);
    let Some(bytes) = read(&path)? else {
        return Ok(None);
    };
    settings::saved_theme(bytes).map_err(|why| unusable(&path, &why))
}

/// Saves `name` as the theme in `home`'s settings file and returns the file. Its comments and every
/// other key are kept. The write is atomic, keeps the file's mode and refuses a link.
pub(super) fn save_theme(home: &Home, name: &str) -> fastgate_diag::Result<PathBuf> {
    let path = home.path(Area::Tui);
    let text = settings::with_theme(read(&path)?, name).map_err(|why| unusable(&path, &why))?;
    // The write has landed even when its folder flush failed; a theme lost to a power cut is only
    // chosen again, so that is not an error here.
    let _landed = atomic::write(&path, text.as_bytes())?;
    Ok(path)
}

fn read(path: &Path) -> fastgate_diag::Result<Option<Vec<u8>>> {
    match regular::read(path, MAX_BYTES) {
        Ok(bytes) => Ok(bytes),
        Err(Refused::NotRegular(what)) => Err(fault::wrong_kind(path, what)),
        Err(Refused::TooLong) => {
            let why = format!("it is longer than {} KiB", MAX_BYTES / 1024);
            Err(unusable(path, &why))
        }
        Err(Refused::Failed(e)) => Err(io_fault(path, "read", &e)),
    }
}

/// `FG5018`: the settings file at `path` cannot be used, and why.
fn unusable(path: &Path, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::TUI_SETTINGS,
        format!("{} cannot be used: {why}", path.display()),
    )
    .at(Location::file(path))
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::{Located, Source};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn home(dir: &Path) -> Home {
        let located = Located {
            path: dir.join("home"),
            source: Source::Variable,
        };
        Home::open(&located).expect("home")
    }

    #[test]
    fn a_saved_theme_reads_back_and_a_second_save_replaces_it() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        assert_eq!(saved_theme(home.root()).expect("read"), None);
        let file = save_theme(&home, "blue").expect("saved");
        assert_eq!(file, home.root().join("tui.toml"));
        assert_eq!(
            saved_theme(home.root()).expect("read").as_deref(),
            Some("blue")
        );
        save_theme(&home, "grey").expect("saved again");
        let text = std::fs::read_to_string(&file).expect("text");
        assert_eq!(text, "theme = \"grey\"\n");
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_comments_other_keys_and_the_files_mode_and_a_new_file_is_private() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        let file = home.root().join("tui.toml");
        save_theme(&home, "dark").expect("saved");
        let mode = |f: &Path| std::fs::metadata(f).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600, "a new file is private");
        std::fs::write(&file, "# mine\nlater-key = 3\ntheme = \"dark\"\n").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        save_theme(&home, "green").expect("saved");
        let text = std::fs::read_to_string(&file).expect("text");
        assert_eq!(text, "# mine\nlater-key = 3\ntheme = \"green\"\n");
        assert_eq!(mode(&file), 0o640, "the file's mode is kept");
        assert_eq!(
            saved_theme(home.root()).expect("read").as_deref(),
            Some("green")
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_an_error_and_is_left_as_it_is() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        let file = home.root().join("tui.toml");
        std::fs::write(&file, "theme = [").expect("write");
        let error = saved_theme(home.root()).expect_err("unusable");
        assert_eq!(error.code.id, "FG5018");
        assert!(error.cause.contains("does not parse"), "{}", error.cause);
        assert!(save_theme(&home, "blue").is_err());
        assert_eq!(std::fs::read_to_string(&file).expect("text"), "theme = [");
    }

    #[test]
    fn a_theme_that_is_not_a_string_is_an_error_and_a_save_replaces_it() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        let file = home.root().join("tui.toml");
        std::fs::write(&file, "theme = 3\n").expect("write");
        let error = saved_theme(home.root()).expect_err("unusable");
        assert_eq!(error.code.id, "FG5018");
        assert!(
            error.cause.contains("`theme` is not a string"),
            "{}",
            error.cause
        );
        save_theme(&home, "blue").expect("saved");
        assert_eq!(
            saved_theme(home.root()).expect("read").as_deref(),
            Some("blue")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_refused_and_never_replaced() {
        let dir = tempfile::tempdir().expect("temp");
        let home = home(dir.path());
        let target = dir.path().join("elsewhere.toml");
        std::fs::write(&target, "theme = \"blue\"\n").expect("write");
        let file = home.root().join("tui.toml");
        std::os::unix::fs::symlink(&target, &file).expect("link");
        assert!(saved_theme(home.root()).is_err());
        assert!(save_theme(&home, "grey").is_err());
        assert!(std::fs::symlink_metadata(&file).expect("meta").is_symlink());
        assert_eq!(
            std::fs::read_to_string(&target).expect("text"),
            "theme = \"blue\"\n"
        );
    }
}

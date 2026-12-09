//! `tui.toml` in the home: the live view's own settings, today its colour theme. They stay out of
//! `fastgate.toml` because every fastgate version on the machine reads that file and warns about a
//! key it does not know, while only a version with the view reads this one. A key this version does
//! not know is ignored, so a newer version can add one.

use crate::fault;
use crate::home::Home;
use crate::layout::Area;
use fastgate_base::fs::atomic;
use fastgate_base::fs::io_fault;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, codes::home as code};
use std::path::{Path, PathBuf};

/// The longest settings file read. A longer one is an error, never cut, because a cut file could
/// parse into something it does not say.
const MAX_BYTES: usize = 64 * 1024;

/// The key that names the theme.
const THEME: &str = "theme";

/// The theme name saved in the home at `root`, as written, or `None` when none is saved.
pub fn saved_theme(root: &Path) -> fastgate_diag::Result<Option<String>> {
    let path = Area::Tui.path(root);
    let Some(doc) = read(&path)? else {
        return Ok(None);
    };
    match doc.get(THEME) {
        None => Ok(None),
        Some(item) => item
            .as_str()
            .map(|name| Some(name.to_owned()))
            .ok_or_else(|| unusable(&path, "`theme` is not a string")),
    }
}

/// Saves `name` as the theme in `home`'s settings file and returns the file. Its comments and every
/// other key are kept. The write is atomic, keeps the file's mode and refuses a link.
pub fn save_theme(home: &Home, name: &str) -> fastgate_diag::Result<PathBuf> {
    let path = home.path(Area::Tui);
    let mut doc = read(&path)?.unwrap_or_default();
    doc.insert(THEME, toml_edit::value(name));
    // The write has landed even when its folder flush failed; a theme lost to a power cut is only
    // chosen again, so that is not an error here.
    let _landed = atomic::write(&path, doc.to_string().as_bytes())?;
    Ok(path)
}

fn read(path: &Path) -> fastgate_diag::Result<Option<toml_edit::DocumentMut>> {
    let bytes = match regular::read(path, MAX_BYTES) {
        Ok(None) => return Ok(None),
        Ok(Some(bytes)) => bytes,
        Err(Refused::NotRegular(what)) => return Err(fault::wrong_kind(path, what)),
        Err(Refused::TooLong) => {
            let why = format!("it is longer than {} KiB", MAX_BYTES / 1024);
            return Err(unusable(path, &why));
        }
        Err(Refused::Failed(e)) => return Err(io_fault(path, "read", &e)),
    };
    let text = String::from_utf8(bytes).map_err(|_| unusable(path, "it is not UTF-8"))?;
    text.parse()
        .map(Some)
        .map_err(|e: toml_edit::TomlError| unusable(path, &format!("it does not parse: {e}")))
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
    use crate::locate::{Located, Source};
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

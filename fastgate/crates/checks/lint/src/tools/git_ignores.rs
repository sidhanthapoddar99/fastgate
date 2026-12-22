//! The files that say what Git ignores, for the tools that leave the same files out. One that
//! changes can bring a source back that no run has checked.

use super::chains::{beside, read};
use std::path::{Path, PathBuf};

/// The exclude file of the checkout at `root`, the person's ignore file, and the person's Git
/// settings with the file that they name in its place.
pub(super) fn files(root: &Path) -> Vec<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let base = xdg.or_else(|| home.as_ref().map(|home| home.join(".config")));
    let settings = home.map(|home| home.join(".gitconfig"));
    let mut files: Vec<_> = settings.into_iter().collect();
    files.extend(base.iter().map(|base| base.join("git/config")));
    let named: Vec<_> = files.iter().flat_map(|config| excludes(config)).collect();
    files.extend(named);
    files.extend(base.map(|base| base.join("git/ignore")));
    if root.join(".git").is_dir() {
        files.push(root.join(".git/info/exclude"));
    }
    files
}

/// The files that Git's `config` names for `core.excludesFile`. The tools look for the key in any
/// section, and so does this.
fn excludes(config: &Path) -> Vec<PathBuf> {
    let text = read(config).ok().flatten();
    let text = text.unwrap_or_default();
    let values = text.lines().filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        let named = key.trim().eq_ignore_ascii_case("excludesfile");
        named.then(|| value.trim_matches([' ', '\t', '"']))
    });
    values.map(|value| beside(config, value)).collect()
}

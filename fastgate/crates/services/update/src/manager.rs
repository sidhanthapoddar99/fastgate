//! Detects when fastgate was installed by an external tool manager such as mise, so `fastgate
//! update` does not replace the program behind that manager's back.

use std::path::{Component, Path, PathBuf};

/// An external tool manager that owns the installed fastgate binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Mise,
}

impl Manager {
    /// Returns the manager that owns `program`, if any.
    pub fn of(program: &Path) -> Option<Self> {
        let resolved =
            fastgate_base::path::canonical(program).unwrap_or_else(|_| program.to_path_buf());
        let roots = mise_roots();
        is_mise_managed(&resolved, &roots).then_some(Self::Mise)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Mise => "mise",
        }
    }

    pub fn upgrade_command(self) -> &'static str {
        match self {
            Self::Mise => "mise upgrade",
        }
    }

    /// Plain error cause when `fastgate update` refuses to overwrite a managed binary.
    pub fn refusal(self, program: &Path) -> String {
        format!(
            "fastgate at {} was installed by {}, so `fastgate update` will not replace it; run \
             `{}`",
            program.display(),
            self.name(),
            self.upgrade_command()
        )
    }

    /// Short reason for the live view's Updates rows.
    pub fn cannot_reason(self) -> String {
        format!(
            "this copy was installed by {}; run `{}`",
            self.name(),
            self.upgrade_command()
        )
    }
}

/// Known mise `installs` directories from environment variables and standard locations.
fn mise_roots() -> Vec<PathBuf> {
    let mut raw = Vec::new();
    if let Some(dir) = non_empty_env("MISE_INSTALLS_DIR") {
        raw.push(dir);
    }
    if let Some(dir) = non_empty_env("MISE_DATA_DIR") {
        raw.push(dir.join("installs"));
    }
    if let Some(dir) = non_empty_env("XDG_DATA_HOME") {
        raw.push(dir.join("mise").join("installs"));
    }
    if let Some(home) = std::env::home_dir() {
        raw.push(
            home.join(".local")
                .join("share")
                .join("mise")
                .join("installs"),
        );
    }
    if cfg!(windows)
        && let Some(local) = non_empty_env("LOCALAPPDATA")
    {
        raw.push(local.join("mise").join("installs"));
    }
    let mut roots = Vec::with_capacity(raw.len() * 2);
    for root in raw {
        if let Ok(canon) = fastgate_base::path::canonical(&root) {
            roots.push(canon);
        }
        roots.push(root);
    }
    roots
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
}

fn is_mise_managed(program: &Path, roots: &[PathBuf]) -> bool {
    if roots
        .iter()
        .any(|root| !root.as_os_str().is_empty() && program.starts_with(root))
    {
        return true;
    }
    if has_mise_marker(program) {
        return true;
    }
    has_mise_installs_segment(program)
}

/// Checks up to four ancestor directories of `program` for mise's own install marker files,
/// covering both `<tool>/<version>/fastgate` and `<tool>/<version>/bin/fastgate`.
fn has_mise_marker(program: &Path) -> bool {
    let Some(parent) = program.parent() else {
        return false;
    };
    parent.ancestors().take(4).any(|dir| {
        dir.join(".mise.backend.toml").symlink_metadata().is_ok()
            || dir.join(".mise-installs.toml").symlink_metadata().is_ok()
    })
}

/// Checks whether `program`'s parent path contains consecutive `mise` and `installs` folders.
fn has_mise_installs_segment(program: &Path) -> bool {
    let Some(parent) = program.parent() else {
        return false;
    };
    let mut prev_mise = false;
    for comp in parent.components() {
        if let Component::Normal(name) = comp {
            let text = name.to_string_lossy();
            if prev_mise && text.eq_ignore_ascii_case("installs") {
                return true;
            }
            prev_mise = text.eq_ignore_ascii_case("mise");
        } else {
            prev_mise = false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_install_paths_are_not_mise_managed() {
        let dir = tempfile::tempdir().expect("a folder");
        let bin = dir.path().join(".local/bin/fastgate");
        std::fs::create_dir_all(bin.parent().expect("parent")).expect("dir");
        std::fs::write(&bin, "bin").expect("file");
        assert!(!is_mise_managed(&bin, &[]));
        assert!(!is_mise_managed(Path::new("/usr/local/bin/fastgate"), &[]));
    }

    #[test]
    fn explicit_mise_root_marks_binary_as_mise_managed() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path().join("custom-tools");
        let bin = root.join("github-owner-fastgate/0.8.1/fastgate");
        assert!(is_mise_managed(&bin, std::slice::from_ref(&root)));
        assert!(!is_mise_managed(&bin, &[]));
    }

    #[test]
    fn mise_marker_files_mark_binary_even_under_custom_folder() {
        let dir = tempfile::tempdir().expect("a folder");
        let tool = dir.path().join("custom/github-owner-fastgate");
        let direct = tool.join("0.8.1/fastgate");
        let nested = tool.join("0.8.1/bin/fastgate");
        std::fs::create_dir_all(nested.parent().expect("bin")).expect("dirs");
        std::fs::write(tool.join(".mise.backend.toml"), "backend = \"github\"\n").expect("marker");
        assert!(is_mise_managed(&direct, &[]));
        assert!(is_mise_managed(&nested, &[]));
    }

    #[test]
    fn mise_installs_path_segment_matches_unix_and_windows_layouts() {
        assert!(is_mise_managed(
            Path::new("/home/user/.local/share/mise/installs/fastgate/0.8.1/fastgate"),
            &[]
        ));
        assert!(is_mise_managed(
            Path::new("C:/Users/user/AppData/Local/mise/installs/fastgate/0.8.1/fastgate.exe"),
            &[]
        ));
        assert!(!is_mise_managed(
            Path::new("/home/user/mise/projects/fastgate/target/release/fastgate"),
            &[]
        ));
    }

    #[test]
    fn refusal_names_mise_and_mise_upgrade() {
        let msg = Manager::Mise.refusal(Path::new("/a/mise/installs/fastgate/0.8.1/fastgate"));
        assert!(msg.contains("mise"), "{msg}");
        assert!(msg.contains("mise upgrade"), "{msg}");
    }
}

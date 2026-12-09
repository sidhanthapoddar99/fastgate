//! A project's ID: the name of its folders in the home, `cache/<id>/` and `runs/<id>/`. It is the
//! config's `project.id`, else one derived from the canonical git common folder, so every worktree of
//! a repository shares one ID.

use fastgate_diag::{Diagnostic, codes::home as code};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::Path;

/// One folder name, safe on every system.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct ProjectId(String);

pub const MAX_LEN: usize = 64;

impl ProjectId {
    /// The ID a config names. It must already be a safe folder name.
    pub fn explicit(id: &str) -> fastgate_diag::Result<Self> {
        let valid = (1..=MAX_LEN).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && id.as_bytes()[0].is_ascii_alphanumeric();
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(Diagnostic::error(
                &code::BAD_PROJECT_ID,
                format!("`{id}` is not a valid project ID"),
            )
            .boxed())
        }
    }

    /// The ID for the repository whose git common folder is `common_dir`, which the caller has made
    /// canonical: the repository folder's name, made safe, then 12 hex digits of the SHA-256 of the
    /// full path, so two repositories with one name still differ.
    pub fn from_git_common_dir(common_dir: &Path) -> Self {
        let repo = if common_dir.file_name().is_some_and(|n| n == ".git") {
            common_dir.parent().unwrap_or(common_dir)
        } else {
            common_dir
        };
        let name: String = repo
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .take(40)
            .collect();
        let name = name.trim_start_matches(['-', '_']);
        let hex = hex12(common_dir.as_os_str().as_encoded_bytes());
        if name.is_empty() {
            Self(format!("repo-{hex}"))
        } else {
            Self(format!("{name}-{hex}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The folder name for this ID: the ID in lower case, then 12 hex digits of the SHA-256 of the
    /// exact ID. IDs that differ only in case get different folders, even on a volume that ignores
    /// case, and the folder still reads as its project.
    pub fn folder_name(&self) -> String {
        format!(
            "{}-{}",
            self.0.to_ascii_lowercase(),
            hex12(self.0.as_bytes())
        )
    }
}

fn hex12(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(6)
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_that_differ_only_in_case_get_different_folders() {
        let a = ProjectId::explicit("App").expect("id").folder_name();
        let b = ProjectId::explicit("app").expect("id").folder_name();
        assert_ne!(a.to_lowercase(), b.to_lowercase());
        assert!(a.starts_with("app-"), "{a}");
    }

    use super::*;

    #[test]
    fn an_explicit_id_must_be_one_safe_folder_name() {
        assert!(ProjectId::explicit("studio").is_ok());
        assert!(ProjectId::explicit("a.b_c-1").is_ok());
        for bad in ["", ".", "..", "-x", "a/b", "a b", &"x".repeat(65)] {
            assert!(ProjectId::explicit(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_derived_id_is_stable_safe_and_differs_by_path() {
        let a = ProjectId::from_git_common_dir(Path::new("/home/s/repos/neura sutra/.git"));
        let again = ProjectId::from_git_common_dir(Path::new("/home/s/repos/neura sutra/.git"));
        let b = ProjectId::from_git_common_dir(Path::new("/other/neura sutra/.git"));
        assert_eq!(a, again);
        assert_ne!(a, b);
        assert!(a.as_str().starts_with("neura-sutra-"), "{a}");
        assert!(
            ProjectId::explicit(a.as_str()).is_ok(),
            "{a} is not a safe name"
        );
    }
}

//! A project's ID: the name of its folders in the home, `cache/<id>/` and `runs/<id>/`. It is the
//! config's `project.id`, else one derived from the canonical git common folder, so every worktree of
//! a repository shares one ID.

use fastgate_diag::{Diagnostic, codes::home as code};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

/// One folder name, safe on every system.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct ProjectId(String);

pub const MAX_LEN: usize = 64;

/// How many characters the hash at the end of a derived ID has.
const HASH: usize = 12;

/// Whether the project with this ID is the one `asked` means: by its whole ID, or by its name
/// without the hash that a derived ID ends with.
pub fn is_named(project: &str, asked: &str) -> bool {
    project == asked || name_and_hash(project).is_some_and(|(name, _)| name == asked)
}

/// A derived ID's name and the hash of its repository's place. `None` for an ID that a config
/// gives, unless it happens to look like a derived one.
fn name_and_hash(project: &str) -> Option<(&str, &str)> {
    let (name, hash) = project.rsplit_once('-')?;
    let is_hash = hash.len() == HASH && hash.bytes().all(|b| b.is_ascii_hexdigit());
    (is_hash && !name.is_empty()).then_some((name, hash))
}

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
        let name = readable(repository_of(common_dir));
        let hex = hex12(common_dir.as_os_str().as_encoded_bytes());
        Self(format!("{name}-{hex}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the ID has the form of a derived one, which stands for the place of a repository.
    pub fn is_derived(&self) -> bool {
        name_and_hash(&self.0).is_some()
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

/// The name of the folder that a repository lies in, or of the repository when it is bare.
pub(crate) fn repository_of(common_dir: &Path) -> &OsStr {
    let bare = common_dir.file_name().is_none_or(|name| name != ".git");
    let folder = match bare {
        true => Some(common_dir),
        false => common_dir.parent(),
    };
    folder.and_then(Path::file_name).unwrap_or_default()
}

/// `name` as a part of a folder name that is safe on every system, and `repo` when nothing is left.
pub(crate) fn readable(name: &OsStr) -> String {
    let safe = |c: char| match c.is_ascii_alphanumeric() || "-_".contains(c) {
        true => c,
        false => '-',
    };
    let name: String = name.to_string_lossy().chars().map(safe).take(40).collect();
    match name.trim_start_matches(['-', '_']) {
        "" => "repo".to_owned(),
        name => name.to_owned(),
    }
}

fn hex12(bytes: &[u8]) -> String {
    fastgate_base::hex::encode(&Sha256::digest(bytes)[..6])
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
    fn a_project_is_named_by_its_id_or_by_its_name_without_the_hash() {
        const SHOP: &str = "shop-4f2a9c01d7be";
        assert!(is_named(SHOP, SHOP));
        assert!(is_named(SHOP, "shop"));
        assert!(is_named("shop", "shop"));
        assert!(!is_named("shop-front-4f2a9c01d7be", "shop"));
        assert!(!is_named("shop-front", "shop"));
        assert!(!is_named("shop-4f2a9c01d7bz", "shop"));
    }

    #[test]
    fn a_derived_id_is_told_from_one_that_a_config_gives() {
        let derived = ProjectId::from_git_common_dir(Path::new("/home/me/shop/.git"));
        assert!(derived.is_derived());
        assert!(!ProjectId::explicit("shop-front").expect("id").is_derived());
    }

    #[test]
    fn an_explicit_id_must_be_one_safe_folder_name() {
        assert!(ProjectId::explicit("harbor").is_ok());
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

//! Where a project lies, as far as fastgate knows it. A place that is not known makes a project
//! neither temporary nor gone, because a removal can not be undone.

use fastgate_base::fs::regular::{self, Refused};
use fastgate_store::ProjectId;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// More bytes than the longest path takes in a `.git` file.
const LONGEST_LINK: usize = 64 << 10;

/// Every folder that a project lies in: its checkouts and the repository they belong to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Places {
    folders: BTreeSet<PathBuf>,
    /// Whether a folder of it is missing here.
    unknown: bool,
}

impl Places {
    pub(crate) fn of<'a>(project: &ProjectId, checkouts: impl Iterator<Item = &'a str>) -> Self {
        let mut found = Self::default();
        for checkout in checkouts {
            let checkout = Path::new(checkout);
            if !checkout.is_absolute() {
                found.unknown = true;
                continue;
            }
            found.folders.insert(checkout.to_owned());
            match linked(checkout) {
                Ok(repository) => found.folders.extend(repository),
                Err(Unknown) => found.unknown = true,
            }
        }
        // The ID of a repository is made of its folder's path. So where no checkout lies in that
        // folder, the repository is somewhere else, such as that of a worktree in `/tmp`. An ID from a
        // config says nothing of a place, so there the kept runs alone tell every checkout.
        if project.is_derived() {
            let repository = found.folders.iter().find_map(|it| repository(it, project));
            found.unknown |= repository.is_none();
            found.folders.extend(repository);
        }
        found.unknown |= found.folders.is_empty();
        found
    }

    /// Whether all of it lies in folders for temporary files.
    pub(crate) fn temporary(&self, temporary: &Temporary) -> bool {
        !self.unknown && self.folders.iter().all(|folder| temporary.holds(folder))
    }

    /// Whether no folder of it is there any more. One that can not be looked at may be there.
    pub(crate) fn gone(&self) -> bool {
        !self.unknown
            && self
                .folders
                .iter()
                .all(|folder| folder.try_exists().is_ok_and(|there| !there))
    }
}

/// The folder at or above `checkout` whose repository has the ID `project`.
fn repository(checkout: &Path, project: &ProjectId) -> Option<PathBuf> {
    let is_it = |folder: &&Path| {
        [folder.join(".git"), folder.to_path_buf()]
            .iter()
            .any(|common| ProjectId::from_git_common_dir(common) == *project)
    };
    checkout.ancestors().find(is_it).map(Path::to_path_buf)
}

/// What can not be told of a place.
struct Unknown;

/// The folder of the repository that `checkout` is a worktree of, which its file `.git` names.
/// `None` for a checkout that holds its own repository, and for one that is gone.
fn linked(checkout: &Path) -> Result<Option<PathBuf>, Unknown> {
    let text = match regular::read(&checkout.join(".git"), LONGEST_LINK) {
        Ok(Some(text)) => text,
        Ok(None) | Err(Refused::NotRegular(_)) => return Ok(None),
        Err(_) => return Err(Unknown),
    };
    let text = String::from_utf8(text).map_err(|_| Unknown)?;
    let named = text.strip_prefix("gitdir:").ok_or(Unknown)?.trim();
    // `<repository>/.git/worktrees/<name>`, which can climb out of the checkout with `..`.
    let folder = fastgate_base::path::canonical(checkout.join(named)).map_err(|_| Unknown)?;
    folder
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .map(Some)
        .ok_or(Unknown)
}

/// The system's folders for temporary files.
#[derive(Debug, Clone)]
pub(crate) struct Temporary(BTreeSet<PathBuf>);

impl Temporary {
    pub(crate) fn of_this_machine() -> Self {
        #[cfg(target_os = "macos")]
        const FIXED: &[&str] = &["/tmp", "/var/tmp", "/var/folders"];
        #[cfg(all(unix, not(target_os = "macos")))]
        const FIXED: &[&str] = &["/tmp", "/var/tmp", "/dev/shm"];
        // Not the one that a variable of this shell names, because it can be any folder.
        #[cfg(unix)]
        let folders = FIXED.iter().map(PathBuf::from);
        #[cfg(not(unix))]
        let folders = std::iter::once(std::env::temp_dir());
        Self::these(folders, fastgate_store::user_home().as_deref())
    }

    /// These folders, but for one that holds the account's own home.
    pub(crate) fn these(folders: impl Iterator<Item = PathBuf>, user_home: Option<&Path>) -> Self {
        let mut all = BTreeSet::new();
        for folder in folders.filter(|folder| folder.is_absolute()) {
            all.extend(fastgate_base::path::canonical(&folder).ok());
            all.insert(folder);
        }
        let real = user_home.and_then(|home| fastgate_base::path::canonical(home).ok());
        let homes: Vec<&Path> = user_home.into_iter().chain(real.as_deref()).collect();
        all.retain(|folder| !homes.iter().any(|home| home.starts_with(folder)));
        Self(all)
    }

    /// Whether `folder` lies in one of them, and where a link leads that is still there does too. One
    /// of them is itself no project.
    fn holds(&self, folder: &Path) -> bool {
        let below = |folder: &Path| {
            let mut all = self.0.iter();
            all.any(|it| folder != it && folder.starts_with(it))
        };
        below(folder)
            && match fastgate_base::path::canonical(folder) {
                Ok(real) => below(&real),
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            }
    }
}

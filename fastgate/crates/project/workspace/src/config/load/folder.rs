//! The project's own `.fastgate/` folder, which people write and Git keeps, but for its part for one
//! checkout alone.

use crate::config::form::files;
use std::path::{Path, PathBuf};

/// The folder's name at the project root. fastgate's home has the same name in the user's home.
pub const PROJECT_FOLDER: &str = ".fastgate";

/// Whether `path`, from the project root with `/` between folders, is the project's own folder or
/// lies in it. What it holds is fastgate's config, never a project's source or a folder of one.
pub fn in_project_folder(path: &str) -> bool {
    path.strip_prefix(PROJECT_FOLDER)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The folder's part that each person keeps out of Git.
pub const LOCAL_FOLDER: &str = ".fastgate/local";

/// The folder of the boundaries, each in a file with its name.
pub const BOUNDARIES: &str = ".fastgate/boundaries";

/// The paths every boundary leaves out, one per line as in a `.gitignore`.
pub const FASTIGNORE: &str = ".fastignore";

/// The warnings and suggestions that the project ignores. Git keeps the file, but it is no config
/// and no input of any check, so no list of the project's files and no list of changes names it.
pub const IGNORED: &str = ".fastgate/ignored.yaml";

/// Whether `path`, from the project root, can be a config file, even one that was deleted.
pub fn is_config_file(path: &Path) -> bool {
    path.ends_with(FASTIGNORE) || files::declares(path)
}

/// Whether `path`, from the project root, is a config file for this checkout alone, even one that
/// was deleted. Git must not hold it.
pub fn is_private_file(path: &Path) -> bool {
    files::is_private(path)
}

/// Whether the project's folder is fastgate's home: the one in use, or the default one.
pub fn is_home(root: &Path, home: Option<&Path>, user_home: Option<&Path>) -> bool {
    let real = |path: PathBuf| fastgate_base::path::canonical(&path).unwrap_or(path);
    let folder = real(root.join(PROJECT_FOLDER));
    let default = user_home.map(|user| user.join(PROJECT_FOLDER));
    home.map(Path::to_path_buf)
        .into_iter()
        .chain(default)
        .any(|home| real(home) == folder)
}

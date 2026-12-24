//! The wrappers of mise: a `[wrappers]` table in any of its config files makes mise start another
//! program in place of a command. The file on the search path stays the same, and `mise which` names
//! the tool and never the wrapper.

use super::managers::{self, lists_folders};
use fastgate_base::path::AskedPaths;
use std::path::{Path, PathBuf};

/// Where mise keeps a stand-in for each wrapped command, in its own folder, for all projects.
const STAND_INS: &str = "command-wrappers/bin";

/// Mise's own program, when the search for a command found `path`, mise starts it, and some project
/// wraps that command. Only the config files that mise reads tell whether this one does.
pub fn may_be_wrapped(path: &Path, paths: &AskedPaths) -> Option<PathBuf> {
    let (folder, name) = (path.parent()?, path.file_name()?);
    let stand_ins = match folder {
        own if own.ends_with(STAND_INS) => own.to_owned(),
        shims if shims.ends_with("shims") => shims.parent()?.join(STAND_INS),
        _ => return None,
    };
    let stand_in = stand_ins.join(name);
    let real = paths.canonical(&stand_in)?;
    let mise = managers::mise(&stand_in, &real, paths)?;
    lists_folders(&mise).then_some(real)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_a_command_that_mise_starts_and_some_project_wraps_may_be_wrapped() {
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        for folder in ["data/shims", "data/command-wrappers/bin", "bin"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let mise = root.join("bin/mise");
        std::fs::write(&mise, "").unwrap();
        for link in ["shims/node", "shims/npm", "command-wrappers/bin/node"] {
            symlink(&mise, root.join("data").join(link)).unwrap();
        }
        let found = |path: &str| may_be_wrapped(&root.join(path), &AskedPaths::default());
        for wrapped in ["data/shims/node", "data/command-wrappers/bin/node"] {
            assert_eq!(found(wrapped).as_ref(), Some(&mise), "{wrapped}");
        }
        for plain in ["data/shims/npm", "data/node", "bin/node", "node"] {
            assert_eq!(found(plain), None, "{plain}");
        }
    }
}

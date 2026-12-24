//! The wrappers of mise: a `[wrappers]` table in any of its config files makes mise start another
//! program in place of a command. The file on the search path stays the same, and `mise which` names
//! the tool and never the wrapper.

use super::managers::lists_folders;
use std::path::{Path, PathBuf};

/// Where mise keeps a stand-in for each wrapped command, in its own folder, for all projects.
const STAND_INS: &str = "command-wrappers/bin";

/// Mise's own program, when the search for a command found `path`, mise starts it, and some project
/// wraps that command. Only the config files that mise reads tell whether this one does.
pub fn may_be_wrapped(path: &Path) -> Option<PathBuf> {
    let (folder, name) = (path.parent()?, path.file_name()?);
    let stand_ins = match folder {
        own if own.ends_with(STAND_INS) => own.to_owned(),
        shims if shims.ends_with("shims") => shims.parent()?.join(STAND_INS),
        _ => return None,
    };
    let mise = fastgate_base::path::canonical(stand_ins.join(name)).ok()?;
    lists_folders(&mise).then_some(mise)
}

/// The commands that a config file of mise with this `text` wraps. A file such as `.tool-versions`,
/// which is no TOML, wraps none.
pub fn wrapped_in(text: &str) -> Vec<String> {
    let table = toml::from_str::<toml::Table>(text).ok();
    let wrappers = table.as_ref().and_then(|table| table.get("wrappers"));
    let names = wrappers.and_then(toml::Value::as_table).into_iter();
    names.flat_map(|names| names.keys().cloned()).collect()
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
        let found = |path: &str| may_be_wrapped(&root.join(path));
        for wrapped in ["data/shims/node", "data/command-wrappers/bin/node"] {
            assert_eq!(found(wrapped).as_ref(), Some(&mise), "{wrapped}");
        }
        for plain in ["data/shims/npm", "data/node", "bin/node", "node"] {
            assert_eq!(found(plain), None, "{plain}");
        }
    }

    #[test]
    fn a_config_file_wraps_the_commands_of_its_table() {
        let both =
            "[tools]\nnode = '22'\n[wrappers]\nnode = 'one'\n[wrappers.cargo]\ncommand = 'two'\n";
        assert_eq!(wrapped_in(both), ["cargo", "node"]);
        for none in ["", "[tools]\nnode = '22'\n", "node 22\n", "wrappers = 1\n"] {
            assert!(wrapped_in(none).is_empty(), "{none}");
        }
    }
}

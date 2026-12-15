//! The test programs whose command and variables name no file, as the last run of the project
//! found them. Their kept passes rest on the reads table's entry for every file they open by a name
//! of their own, so `fastgate check` names them.

use std::path::Path;

/// The file in the folder of kept passes that lists them, one name to a line.
const FILE: &str = "unnamed";

/// Keeps the names in `passes`, the folder of kept passes, in place of the last run's.
#[cfg(target_os = "linux")]
pub(crate) fn keep(passes: &Path, names: &std::collections::BTreeSet<String>) {
    let mut text = String::new();
    for name in names {
        text.push_str(name);
        text.push('\n');
    }
    let _ = fastgate_base::fs::atomic::write_unflushed(&passes.join(FILE), text.as_bytes());
}

/// The names the last run kept in `all`, the project's folder of CMake builds. None when no run
/// kept any.
pub fn read(all: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(all.join(super::PASSES).join(FILE)).unwrap_or_default();
    text.lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

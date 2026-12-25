//! Whether an import surely leads to the file that the scan took for it.

use crate::imports::graph::module;
use crate::imports::{Sources, Step, below, folder, join, quoted};

/// What stands in the folder of a package that Python installs.
const PACKAGE: [&str; 3] = ["pyproject.toml", "setup.py", "setup.cfg"];

/// Whether Python finds the file of `step` under the name on its line. The scan takes every file
/// whose path ends with that name, so `import types` leads it to `tools/types.py` as well. It is
/// that file when the line names its folder too, or when Python looks in the folder: the project's
/// own, one above the importing file, a package's with or without `src`, or one that a config names.
/// A comment and an example in a docstring import nothing.
pub fn is_found(sources: &Sources<'_>, step: &Step) -> bool {
    let (place, _) = module(&step.to);
    let text = |path: &str| {
        let bytes = sources.files.get(path).copied().flatten();
        bytes.map(String::from_utf8_lossy).unwrap_or_default()
    };
    let code = text(&step.from);
    let at = step.line.saturating_sub(1);
    let line = code.lines().nth(at).unwrap_or_default().trim_start();
    let marks = |line: &str| line.matches("\"\"\"").count() + line.matches("'''").count();
    let is_text = code.lines().take(at).map(marks).sum::<usize>() % 2 == 1;
    let mut words = line.split(|c: char| !c.is_alphanumeric() && c != '_');
    if is_text || line.starts_with('#') {
        return false;
    }
    let is_near = place.is_empty() || below(folder(&step.from), place).is_some();
    if is_near || words.any(|word| place.rsplit('/').next() == Some(word)) {
        return true;
    }
    let package = place.strip_suffix("src").unwrap_or(place);
    let installs = |name: &&str| join(package, name);
    let mut packages = PACKAGE.iter().filter_map(installs);
    packages.any(|path| sources.files.contains_key(&path))
        || super::CONFIGS.iter().any(|name| {
            text(name)
                .lines()
                .any(|line| quoted(line, "'\"").any(|(_, named)| named == place))
        })
}

//! C and C++: each top `CMakeLists.txt` whose tree declares tests.

use super::tree::{folder, join, within};
use super::{Scan, blank, text};
use crate::config::keys::target::Runner;

const MANIFEST: &str = "CMakeLists.txt";

pub(super) fn find(scan: &mut Scan<'_>) {
    let mut tops: Vec<&str> = Vec::new();
    for file in scan.tree.named(MANIFEST) {
        let at = folder(file);
        if tops.iter().any(|top| within(at, top)) {
            continue;
        }
        tops.push(at);
        if !declares_tests(scan, at) {
            continue;
        }
        if !(scan.built)(Runner::Cmake) {
            scan.leave(
                file,
                "this version cannot run CTest; a `command` target can hold your line",
            );
            continue;
        }
        let presets = scan
            .tree
            .read(&join(at, "CMakePresets.json"))
            .unwrap_or_default();
        if presets.contains("\"testPresets\"") {
            scan.leave(
                file,
                "it has test presets; name one as `preset` on a `cmake` target",
            );
            continue;
        }
        let mut config = blank(Runner::Cmake);
        config.source = (!at.is_empty()).then(|| text(at));
        scan.add("cmake", file, config);
    }
}

fn declares_tests(scan: &Scan<'_>, at: &str) -> bool {
    let calls = ["enable_testing(", "include(ctest", "add_test("];
    let mut lists = scan.tree.under(at).filter(|file| file.ends_with(MANIFEST));
    lists.any(|file| {
        let text = scan
            .tree
            .read(file)
            .unwrap_or_default()
            .to_lowercase()
            .replace([' ', '\t'], "");
        text.lines()
            .any(|line| calls.iter().any(|call| line.starts_with(call)))
    })
}

//! C and C++: each top `CMakeLists.txt` whose tree declares tests.

use super::tree::{folder, join, within};
use super::{Scan, Suite};
use crate::config::form::keys::words::Language;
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
        let presets = scan
            .tree
            .read(&join(at, "CMakePresets.json"))
            .unwrap_or_default();
        if presets.contains("\"testPresets\"") {
            scan.leave(
                file,
                "it has test presets; name one as `preset` in .fastgate/languages/c.yaml",
            );
            continue;
        }
        scan.suite(Language::C, file, Runner::Cmake, Suite::default());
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

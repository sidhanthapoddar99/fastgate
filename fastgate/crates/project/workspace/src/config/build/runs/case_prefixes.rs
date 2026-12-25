//! Select whole native Rust modules by the paths in libtest's inventory.

use super::{RustTargets, TargetDef};
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};

pub(super) fn read(
    def: &TargetDef,
    targets: &RustTargets,
    faults: &mut Vec<Diagnostic>,
) -> Vec<String> {
    let Some(setting) = &def.case_prefixes else {
        return Vec::new();
    };
    let mut paths = setting.value.clone();
    paths.sort_unstable();
    let why = if targets.is_default() {
        "select native Rust cases with `lib`, `bins`, `tests` or `test`"
    } else if paths.is_empty() || paths.iter().any(|path| !module(path)) {
        "give one or more module paths ending in `::`, such as `api::read::`"
    } else if paths.windows(2).any(|pair| pair[1].starts_with(&pair[0])) {
        "each module path must be distinct and outside the others"
    } else {
        return paths;
    };
    faults.push(setting.diagnostic(&BAD_VALUE, why));
    Vec::new()
}

pub(super) fn module(path: &str) -> bool {
    path.strip_suffix("::").is_some_and(|path| {
        path.split("::").all(|part| {
            let mut chars = part.chars();
            chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
                && chars.all(|c| c == '_' || c.is_alphanumeric())
        })
    })
}

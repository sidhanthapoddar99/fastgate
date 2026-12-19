//! The settings fastgate never takes, because each can change which code is checked or what a
//! failure means, with where each one belongs.

use crate::config::tree::{Entry, Node, Table, Value, join_key};
use fastgate_diag::{Diagnostic, codes};

/// The one table whose keys are crate names, so a crate called `panic` is not a setting.
const CRATE_NAMES: &str = "rust.test.profile.package";

/// `node` without the settings `reason` refuses. Each gives `FG2037` here, so a caller that checks
/// what is left never also reports it as an unknown key.
pub(super) fn strip(
    node: &Node,
    path: &str,
    reason: fn(&str) -> Option<&'static str>,
    faults: &mut Vec<Diagnostic>,
) -> Node {
    let Some(table) = node.table() else {
        return node.clone();
    };
    let mut kept = Table::default();
    for (name, entry) in &table.entries {
        let child_path = join_key(path, name);
        if path != CRATE_NAMES
            && let Some(why) = reason(name)
        {
            let diag = Diagnostic::error(
                &codes::config::FORBIDDEN_SETTING,
                format!("`{child_path}` is not a fastgate setting: {why}"),
            );
            faults.push(entry.key_source.place(diag, &child_path));
            continue;
        }
        kept.entries.insert(
            name.clone(),
            Entry {
                key_source: entry.key_source.clone(),
                node: strip(&entry.node, &child_path, reason, faults),
            },
        );
    }
    Node {
        value: Value::Table(kept),
        ..node.clone_shallow()
    }
}

pub(super) fn rust_reason(name: &str) -> Option<&'static str> {
    match name {
        "debug-assertions" => {
            Some("turning it off removes every `debug_assert!`; set it in Cargo.toml")
        }
        "overflow-checks" => {
            Some("turning it off would hide overflows a test should catch; set it in Cargo.toml")
        }
        "panic" => Some(
            "`abort` breaks `#[should_panic]` and changes what runs on unwind; set it in Cargo.toml",
        ),
        "lto" | "rpath" | "strip" => {
            Some("it changes how the final binary is put together; set it in Cargo.toml")
        }
        "features"
        | "all-features"
        | "no-default-features"
        | "cfg"
        | "check-cfg"
        | "edition"
        | "target"
        | "target-triple"
        | "target-cpu"
        | "target-feature"
        | "rustflags" => {
            Some("it changes which code is compiled; set it in Cargo.toml or on a target")
        }
        "build-override" => Some(
            "fastgate does not change how build scripts and proc macros compile; set it in Cargo.toml",
        ),
        "release" | "bench" => {
            Some("release and bench profiles are what ships; set them in Cargo.toml")
        }
        "lints" | "clippy" | "allow" | "warn" | "deny" | "forbid" => Some(
            "lint levels and rules belong to the project; set them in Cargo.toml or clippy.toml",
        ),
        "run-ignored" | "case-prefixes" => Some("it changes which tests count; set it on a target"),
        _ => None,
    }
}

pub(super) fn typescript_reason(name: &str) -> Option<&'static str> {
    match name {
        "strict"
        | "strict-null-checks"
        | "no-implicit-any"
        | "strict-function-types"
        | "strict-bind-call-apply"
        | "strict-property-initialization"
        | "no-implicit-this"
        | "always-strict"
        | "skip-lib-check"
        | "no-check"
        | "lib"
        | "target"
        | "module"
        | "module-resolution"
        | "types"
        | "sourcemap"
        | "source-map" => {
            Some("it changes what TypeScript checks or reports; set it in tsconfig.json")
        }
        "rules" | "categories" => {
            Some("lint rules belong to the project; set them in the oxlint config")
        }
        "ignore" | "ignore-patterns" => Some(
            "ignore patterns belong to the project; set them in the config of the tool, oxlint or oxfmt",
        ),
        "style" => Some("formatter style belongs to the project; set it in the oxfmt config"),
        _ => None,
    }
}

pub(super) fn python_reason(name: &str) -> Option<&'static str> {
    match name {
        "select" | "ignore" | "line-length" | "target-version" | "per-file-ignores" => Some(
            "Ruff lint rules and style belong to the project; set them in pyproject.toml or ruff.toml",
        ),
        "strict" | "ignore-missing-imports" | "plugins" | "python-version" => Some(
            "typecheck strictness and plugins belong to the project; set them in pyproject.toml or mypy.ini",
        ),
        "filterwarnings" => Some("it changes which warnings fail a test; set it in pyproject.toml"),
        "optimize" => Some(
            "it removes every `assert`; set `PYTHONOPTIMIZE` in the `env` of the target that runs the tests",
        ),
        "hashseed" => Some(
            "it changes the order a test sees; set `PYTHONHASHSEED` in the `env` of the target that runs the tests",
        ),
        _ => None,
    }
}

pub(super) fn go_reason(name: &str) -> Option<&'static str> {
    match name {
        "race" | "short" | "tags" | "vet" | "cover" | "shuffle" | "timeout" | "goflags" => Some(
            "it changes which Go code runs or how tests are judged; set it in `GOFLAGS` in the `env` of the target",
        ),
        "cgo-enabled" => {
            Some("it changes which Go code runs; set `CGO_ENABLED` in the `env` of the target")
        }
        "trimpath" => Some(
            "`trimpath` changes what `runtime.Caller` returns; set it per target on `[target.<name>]`",
        ),
        _ => None,
    }
}

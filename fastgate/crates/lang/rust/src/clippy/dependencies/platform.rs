//! The cfg values an artifact's target fixes, as the compiler that built it prints them.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Names whose values the target alone fixes. rustc refuses to set them with `--cfg` unless its
/// `explicit_builtin_cfgs_in_flags` lint is allowed, and no codegen flag changes them, so the
/// target's own list is the whole truth for them.
const FIXED: &[&str] = &[
    "target_arch",
    "target_os",
    "target_family",
    "target_env",
    "target_abi",
    "target_vendor",
    "target_pointer_width",
    "target_endian",
    "unix",
    "windows",
];

/// Each set name, with its value when it has one.
pub(super) type Cfg = BTreeSet<(String, Option<String>)>;

/// One target of a build, its cfg asked of the compiler the first time a module needs it.
pub(super) struct Target {
    ask: Option<(PathBuf, Option<String>)>,
    cfg: OnceLock<Option<Cfg>>,
}

impl Target {
    /// The target `triple` that `rustc` builds for, or the host's when `triple` is `None`.
    pub(super) fn of(rustc: &Path, triple: Option<String>) -> Self {
        Self {
            ask: Some((rustc.to_owned(), triple)),
            cfg: OnceLock::new(),
        }
    }

    /// A target whose cfg is already known.
    #[cfg(test)]
    pub(super) fn known(cfg: Cfg) -> Self {
        Self {
            ask: None,
            cfg: OnceLock::from(Some(cfg)),
        }
    }

    /// Whether the target sets `name`, with `value`. `None` when the target does not fix `name`
    /// or its compiler could not say.
    pub(super) fn sets(&self, name: &str, value: Option<&str>) -> Option<bool> {
        if !FIXED.contains(&name) {
            return None;
        }
        let cfg = self.cfg.get_or_init(|| {
            let (rustc, triple) = self.ask.as_ref()?;
            ask(rustc, triple.as_deref())
        });
        let set = cfg.as_ref()?;
        Some(set.contains(&(name.to_owned(), value.map(str::to_owned))))
    }
}

/// The target an output of Cargo's was built for: `Some(None)` for the host, `Some(Some(triple))`
/// for a named target, `None` when the layout does not say. Cargo locks each profile folder with
/// `.cargo-lock`: `<build dir>/<profile>/` holds the host's outputs and `<build dir>/<triple>/
/// <profile>/` a named target's.
pub(super) fn built_for(build_dir: &Path, output: &Path) -> Option<Option<String>> {
    let mut names = output.strip_prefix(build_dir).ok()?.components();
    let Some(Component::Normal(first)) = names.next() else {
        return None;
    };
    if build_dir.join(first).join(".cargo-lock").is_file() {
        return Some(None);
    }
    let Some(Component::Normal(second)) = names.next() else {
        return None;
    };
    let locked = build_dir.join(first).join(second).join(".cargo-lock");
    if !locked.is_file() {
        return None;
    }
    first.to_str().map(|triple| Some(triple.to_owned()))
}

fn ask(rustc: &Path, triple: Option<&str>) -> Option<Cfg> {
    let mut command = Command::new(rustc);
    command.args(["--print", "cfg"]);
    if let Some(triple) = triple {
        command.args(["--target", triple]);
    }
    command.envs(fastgate_base::env::ASK_ONLY);
    let out = fastgate_base::launch::output(&mut command).ok()?;
    out.status.success().then_some(())?;
    parse(std::str::from_utf8(&out.stdout).ok()?)
}

/// The lines of `rustc --print cfg`: `name` or `name="value"`.
fn parse(text: &str) -> Option<Cfg> {
    let line = |line: &str| match line.split_once('=') {
        None => Some((line.to_owned(), None)),
        Some((name, value)) => {
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            Some((name.to_owned(), Some(value.to_owned())))
        }
    };
    let cfg = text.lines().filter(|text| !text.is_empty()).map(line);
    cfg.collect::<Option<Cfg>>().filter(|cfg| !cfg.is_empty())
}

#[cfg(test)]
mod tests;

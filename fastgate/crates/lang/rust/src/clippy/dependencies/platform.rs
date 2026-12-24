//! The cfg values an artifact's target fixes, as the compiler that built it prints them.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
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

/// How long the compiler may take to print its cfg list. It answers at once from its own tables,
/// so one that takes longer is stuck and proves nothing.
const ASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The most a record of Cargo's, or the compiler's cfg list, may hold. A longer one is not what it
/// should be, and proves nothing.
const RECORD_LIMIT: u64 = 4 << 20;

/// Whether Cargo may have passed rustc a `--cfg` that sets a name in [`FIXED`] for the artifact
/// at `output`. rustc accepts one beside the target's own value when the crate allows its
/// `explicit_builtin_cfgs_in_flags` lint, and a crate can do that in its source, so only the
/// flags tell. Cargo passes `--cfg` from two places, and keeps a record of each in the unit's
/// folder, `<profile>/build/<package>/<unit>/`: the unit's rustflags in `fingerprint/*.json`, and
/// each of its package's build script runs' `cargo::rustc-cfg` lines in `<unit>/run/stdout`. An
/// output outside that layout, a unit with no rustflags record, or a record that cannot be read
/// could have, so the answer is then `true`.
pub(super) fn may_add_fixed(output: &Path) -> bool {
    recorded_fixed(output).unwrap_or(true)
}

fn recorded_fixed(output: &Path) -> Option<bool> {
    let out = output.parent()?;
    let unit = out.parent()?;
    let package = unit.parent()?;
    let in_layout = out.file_name()? == "out" && package.parent()?.file_name()? == "build";
    in_layout.then_some(())?;
    let mut recorded = false;
    for entry in std::fs::read_dir(unit.join("fingerprint")).ok()? {
        let path = entry.ok()?.path();
        if path.extension().is_some_and(|ending| ending == "json") {
            let record: serde_json::Value = serde_json::from_slice(&small(&path)??).ok()?;
            let flags = record.get("rustflags")?.as_array()?;
            let flags: Vec<_> = flags
                .iter()
                .map(serde_json::Value::as_str)
                .collect::<Option<_>>()?;
            if flags_set_fixed(&flags) {
                return Some(true);
            }
            recorded = true;
        }
    }
    recorded.then_some(())?;
    for entry in std::fs::read_dir(package).ok()? {
        let Some(lines) = small(&entry.ok()?.path().join("run/stdout"))? else {
            continue;
        };
        if script_sets_fixed(std::str::from_utf8(&lines).ok()?) {
            return Some(true);
        }
    }
    Some(false)
}

/// The bytes of a small file, `Some(None)` when it is not there, or `None` when it cannot be read
/// or is larger than [`RECORD_LIMIT`].
fn small(path: &Path) -> Option<Option<Vec<u8>>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= RECORD_LIMIT).then_some(Some(bytes))
}

/// Whether rustc flags may set a name in [`FIXED`]: `--cfg <name>` or `--cfg=<name>`, with or
/// without a value, or an `@<file>` whose flags the record does not show.
fn flags_set_fixed(flags: &[&str]) -> bool {
    // Any argument may be a file of more flags, the value of a `--cfg` pair included.
    if flags.iter().any(|flag| flag.starts_with('@')) {
        return true;
    }
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let set = match flag.strip_prefix("--cfg") {
            Some("") => flags.next().copied(),
            Some(joined) => joined.strip_prefix('='),
            None => None,
        };
        if set.is_some_and(names_fixed) {
            return true;
        }
    }
    false
}

/// Whether a build script's output sets a name in [`FIXED`] with `cargo::rustc-cfg` or the older
/// `cargo:rustc-cfg`.
fn script_sets_fixed(lines: &str) -> bool {
    lines.lines().any(|line| {
        let line = line.trim();
        let set = (line.strip_prefix("cargo::rustc-cfg="))
            .or_else(|| line.strip_prefix("cargo:rustc-cfg="));
        set.is_some_and(names_fixed)
    })
}

/// Whether `cfg`, `name` or `name="value"`, names a name in [`FIXED`].
fn names_fixed(cfg: &str) -> bool {
    let name = cfg.split_once('=').map_or(cfg, |(name, _)| name);
    FIXED.contains(&name.trim())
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
    command.stdin(Stdio::null()).stderr(Stdio::null());
    let ask = || fastgate_base::launch::bounded(&mut command, RECORD_LIMIT, ASK_LIMIT);
    let (status, text) = fastgate_base::started::asking(ask).ok()?;
    status.success().then_some(())?;
    parse(std::str::from_utf8(&text).ok()?)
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

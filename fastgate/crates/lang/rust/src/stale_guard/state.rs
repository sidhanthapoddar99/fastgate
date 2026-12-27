//! Per-unit guard records, lock-free atomic persistence, clock-backwards clearing, and safe
//! Cargo fingerprint hash-file emptying.
//!
//! Each compiled first-party unit keeps its own compact line-oriented record file under
//! `<output_dir>/.fastgate-build-guard/` so concurrent Cargo builds against one output folder
//! never lose each other's updates, never take a lock, and parse thousands of entries in
//! sub-millisecond time without JSON deserialization overhead.

use fastgate_base::fs::file;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::hex;
use fastgate_base::ignored::{CARGO_TAG, make_build_folder};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const RECORD_HEADER: &str = "fg-guard-v3";
/// The first line of a unit's record that ends with a hash of the rest. A record that starts with
/// [`RECORD_HEADER`] has none: the version that wrote it waited until the disk held it.
const SEALED_HEADER: &str = "fg-guard-v4";
const SEAL: &str = "end\t";
const STORE_DIR: &str = ".fastgate-build-guard";
const RETRY_LOCK_FILE: &str = "retry.lock";
/// A unit may watch a folder of some hundred thousand files.
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXTRA_INPUTS: usize = 4096;

/// Whether fastgate itself had Cargo build in `output_dir`.
pub(crate) fn has_records(output_dir: &Path) -> bool {
    let store = fs::symlink_metadata(store_dir(output_dir));
    store.is_ok_and(|meta| meta.is_dir())
}

/// Nanosecond Unix timestamp `(seconds, subsec_nanos)`.
pub(super) type Timestamp = (i64, i64);

/// Recorded state of one unit input at the time the unit was compiled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InputRecord {
    Absent,
    Dir,
    Link {
        target: String,
    },
    File {
        link_target: Option<String>,
        stat: Identity,
        sha256: String,
    },
    /// Something whose bytes the guard cannot read, such as a pipe or a file of another user.
    Unreadable,
}

/// Recorded proof of one compiled Cargo unit, keyed by its unit directory relative to
/// the Cargo build directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnitRecord {
    pub unit_key: PathBuf,
    pub invoked: Timestamp,
    pub package_root: PathBuf,
    pub compiler: String,
    /// Active wrapper path + file identity stamp (empty when no wrapper is active).
    pub wrappers: String,
    /// Optional `.d` dep-info path and its identity at compile time (compile units only).
    pub dep_info: Option<(PathBuf, Identity)>,
    pub inputs: BTreeMap<PathBuf, InputRecord>,
    /// The environment variables the compiler or the build script named as read.
    pub env: BTreeSet<String>,
    /// Final output folder for a test with a sibling binary path built in.
    pub helpers: Option<PathBuf>,
    /// Whether the compiler or the build script named the inputs. A record from before this was kept
    /// says no for a build script, and dep-info says yes for a compile unit.
    pub named: bool,
}

pub(crate) fn store_dir(output_dir: &Path) -> PathBuf {
    output_dir.join(STORE_DIR)
}

pub(crate) fn retry_lock_path(output_dir: &Path) -> PathBuf {
    store_dir(output_dir).join(RETRY_LOCK_FILE)
}

pub(super) fn remove_unit_record(output_dir: &Path, unit_key: &Path) {
    let _ = fs::remove_file(unit_file_path(output_dir, unit_key));
}

/// Removes every record of the checkout at `workspace_root`, which is gone.
pub(crate) fn forget_gone(output_dir: &Path, workspace_root: &Path) {
    let _ = fs::remove_file(extra_inputs_path(output_dir, workspace_root));
    forget_checkout(output_dir, workspace_root, &BTreeSet::new());
}

/// The store's file for `path`: what the file holds, and a hash of `path` under its own `salt`.
fn stored(output_dir: &Path, (kind, salt): (&str, &str), path: &Path, width: usize) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(format!("fastgate-stale-guard-{salt}\0"));
    hash.update(path.as_os_str().as_encoded_bytes());
    let name = hex::encode(&hash.finalize()[..width]);
    store_dir(output_dir).join(format!("{kind}-{name}.rec"))
}

fn extra_inputs_path(output_dir: &Path, workspace_root: &Path) -> PathBuf {
    stored(output_dir, ("extra", "extra-v1"), workspace_root, 8)
}

fn unit_file_path(output_dir: &Path, unit_key: &Path) -> PathBuf {
    stored(output_dir, ("u", "unit-v2"), unit_key, 16)
}

fn max_invoked_path(output_dir: &Path, workspace_root: &Path) -> PathBuf {
    stored(output_dir, ("max-invoked", "clock-v1"), workspace_root, 8)
}

fn read_text(path: &Path, max: usize) -> Option<String> {
    let bytes = fastgate_base::fs::regular::read(path, max).ok()??;
    String::from_utf8(bytes).ok()
}

/// Writes one file of the store. A file that cannot be written costs a rebuild, never an answer.
fn write(path: &Path, text: &str) {
    if makes_store_of(path) {
        let _ = fastgate_base::fs::atomic::write(path, text.as_bytes());
    }
}

/// As [`write`], for a file whose reader takes a part of it as none.
fn write_unflushed(path: &Path, text: &str) {
    if makes_store_of(path) {
        let _ = fastgate_base::fs::atomic::write_unflushed(path, text.as_bytes());
    }
}

fn makes_store_of(path: &Path) -> bool {
    path.parent()
        .is_some_and(|dir| fs::create_dir_all(dir).is_ok())
}

pub(super) fn load_extra_inputs(output_dir: &Path, workspace_root: &Path) -> BTreeSet<PathBuf> {
    let text = read_text(&extra_inputs_path(output_dir, workspace_root), 1024 * 1024);
    text.unwrap_or_default()
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(unescape_path)
        .take(MAX_EXTRA_INPUTS)
        .collect()
}

pub(super) fn remember_extra_inputs(
    output_dir: &Path,
    workspace_root: &Path,
    added: &BTreeSet<PathBuf>,
) {
    let mut all = load_extra_inputs(output_dir, workspace_root);
    let before = all.len();
    for path in added {
        if all.len() >= MAX_EXTRA_INPUTS {
            break;
        }
        all.insert(path.clone());
    }
    if all.len() > before {
        let lines: String = all.iter().map(|path| escape_path(path) + "\n").collect();
        write(&extra_inputs_path(output_dir, workspace_root), &lines);
    }
}

pub(super) fn load_unit(output_dir: &Path, unit_key: &Path) -> Option<UnitRecord> {
    let text = read_text(&unit_file_path(output_dir, unit_key), MAX_RECORD_BYTES)?;
    decode_unit(&text).filter(|rec| rec.unit_key == unit_key)
}

/// Keeps a unit's record with no wait for the disk, which would stand behind the whole build that
/// just ended, once for each unit. A power cut can lose the record or a part of it. The seal shows a
/// part, an older record names another start of the compiler, and a unit with no record is built
/// again.
pub(super) fn save_unit(output_dir: &Path, rec: &UnitRecord) {
    let path = unit_file_path(output_dir, &rec.unit_key);
    write_unflushed(&path, &encode_unit(rec));
}

/// The checkout's newest compiler start. A power cut can leave a part of the line, which is none.
pub(super) fn load_max_invoked(output_dir: &Path, workspace_root: &Path) -> Option<Timestamp> {
    let text = read_text(&max_invoked_path(output_dir, workspace_root), 256)?;
    let mut parts = text.strip_suffix('\n')?.split('\t');
    if parts.next()? != RECORD_HEADER {
        return None;
    }
    Some((number(&mut parts)?, number(&mut parts)?))
}

/// Raises the checkout's newest compiler start, with no wait for the disk.
pub(super) fn raise_max_invoked(output_dir: &Path, workspace_root: &Path, invoked: Timestamp) {
    if load_max_invoked(output_dir, workspace_root).is_none_or(|current| invoked > current) {
        let path = max_invoked_path(output_dir, workspace_root);
        write_unflushed(&path, &max_invoked_line(invoked));
    }
}

/// Waits until the disk holds the checkout's newest compiler start, because no other file tells
/// after a power cut that the clock went back.
pub(super) fn keep_max_invoked(output_dir: &Path, workspace_root: &Path) {
    if let Some(newest) = load_max_invoked(output_dir, workspace_root) {
        let path = max_invoked_path(output_dir, workspace_root);
        write(&path, &max_invoked_line(newest));
    }
}

fn max_invoked_line(invoked: Timestamp) -> String {
    format!("{RECORD_HEADER}\t{}\t{}\n", invoked.0, invoked.1)
}

/// Forgets every recorded unit belonging to `workspace_root` (plus its per-checkout clock mark)
/// after the clock moved backwards, leaving other checkouts in a shared build folder untouched.
pub(super) fn forget_checkout(
    output_dir: &Path,
    workspace_root: &Path,
    first_party_roots: &BTreeSet<PathBuf>,
) {
    let _ = fs::remove_file(max_invoked_path(output_dir, workspace_root));
    let entries = fs::read_dir(store_dir(output_dir));
    for entry in entries.into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("u-") || !name.ends_with(".rec") {
            continue;
        }
        let rec = read_text(&entry.path(), MAX_RECORD_BYTES).and_then(|text| decode_unit(&text));
        let belongs = rec.is_none_or(|rec| {
            rec.package_root.starts_with(workspace_root)
                || first_party_roots.contains(&rec.package_root)
        });
        if belongs {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Sample the build filesystem's clock without adding a name to the
/// watched output root. On filesystems without unnamed files, keep the
/// temporary name in the existing guard store if it uses the same clock.
/// Creating that store here would claim an unverified build as our own.
pub(super) fn touch_marker(output_dir: &Path) -> Option<Timestamp> {
    make_build_folder(output_dir, Some(CARGO_TAG)).ok()?;
    let store = store_dir(output_dir);
    let private = fs::symlink_metadata(&store).ok().is_some_and(|meta| {
        meta.is_dir()
            && !file::is_link(&meta)
            && matches!(
                (file::id_with_metadata(&store, &meta), file::id_following(output_dir)),
                (Ok(a), Ok(b)) if a.device == b.device
            )
    });
    let folder = if private { &store } else { output_dir };
    let probe = tempfile::tempfile_in(folder).ok()?;
    Some(file::modified(&probe.metadata().ok()?))
}

pub(super) fn read_mtime(path: &Path) -> Option<Timestamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    meta.is_file().then(|| file::modified(&meta))
}

fn encode_unit(rec: &UnitRecord) -> String {
    let mut out = String::with_capacity(256 + rec.inputs.len() * 110);
    let _ = writeln!(out, "{SEALED_HEADER}");
    let _ = writeln!(out, "key\t{}", escape_path(&rec.unit_key));
    let _ = writeln!(out, "inv\t{}\t{}", rec.invoked.0, rec.invoked.1);
    let _ = writeln!(out, "root\t{}", escape_path(&rec.package_root));
    let _ = writeln!(out, "cc\t{}", escape_str(&rec.compiler));
    if !rec.wrappers.is_empty() {
        let _ = writeln!(out, "wr\t{}", escape_str(&rec.wrappers));
    }
    if let Some((path, id)) = &rec.dep_info {
        let _ = writeln!(out, "dep\t{}\t{}", identity(id), escape_path(path));
    }
    if rec.named && rec.dep_info.is_none() {
        let _ = writeln!(out, "named");
    }
    if let Some(dir) = &rec.helpers {
        let _ = writeln!(out, "helpers\t{}", escape_path(dir));
    }
    for name in &rec.env {
        let _ = writeln!(out, "env\t{}", escape_str(name));
    }
    for (path, entry) in &rec.inputs {
        let _ = match entry {
            InputRecord::Absent => write!(out, "A"),
            InputRecord::Dir => write!(out, "D"),
            InputRecord::Unreadable => write!(out, "U"),
            InputRecord::Link { target } => write!(out, "L\t{}", escape_str(target)),
            InputRecord::File {
                link_target,
                stat,
                sha256,
            } => {
                let tag = if link_target.is_some() { "S" } else { "F" };
                let link = link_target.iter().map(|to| format!("\t{}", escape_str(to)));
                let link: String = link.collect();
                write!(out, "{tag}\t{}\t{sha256}{link}", identity(stat))
            }
        };
        let _ = writeln!(out, "\t{}", escape_path(path));
    }
    let seal = seal(&out);
    let _ = writeln!(out, "{SEAL}{seal}");
    out
}

fn seal(text: &str) -> String {
    hex::encode(&Sha256::digest(text)[..16])
}

/// The lines of a record after its first, when nothing of it is missing.
fn whole(text: &str) -> Option<&str> {
    let (header, lines) = text.split_once('\n')?;
    if header == RECORD_HEADER {
        return Some(lines);
    }
    let sealed = text.strip_suffix('\n')?.rfind('\n')? + 1;
    let found = text[sealed..].strip_prefix(SEAL)?.trim_end();
    (header == SEALED_HEADER && found == seal(&text[..sealed]))
        .then(|| &text[header.len() + 1..sealed])
}

fn decode_unit(text: &str) -> Option<UnitRecord> {
    let lines = whole(text)?.lines();
    let (mut unit_key, mut invoked, mut package_root, mut compiler) = (None, None, None, None);
    let mut wrappers = String::new();
    let mut dep_info = None;
    let mut inputs = BTreeMap::new();
    let mut env = BTreeSet::new();
    let mut helpers = None;
    let mut named = false;
    for line in lines.filter(|line| !line.is_empty()) {
        let mut p = line.split('\t');
        match p.next()? {
            "key" => unit_key = Some(unescape_path(p.next()?)?),
            "inv" => invoked = Some((number(&mut p)?, number(&mut p)?)),
            "root" => package_root = Some(unescape_path(p.next()?)?),
            "cc" => compiler = Some(unescape_str(p.next()?)?),
            "helpers" => helpers = Some(unescape_path(p.next()?)?),
            "env" => drop(env.insert(unescape_str(p.next()?)?)),
            "named" => named = true,
            "wr" => wrappers = unescape_str(p.next()?)?,
            "dep" => dep_info = Some(decode_dep_info(&mut p)?),
            tag => {
                let entry = decode_input(tag, &mut p)?;
                inputs.insert(unescape_path(p.next()?)?, entry);
            }
        }
    }
    Some(UnitRecord {
        unit_key: unit_key?,
        invoked: invoked?,
        package_root: package_root?,
        compiler: compiler?,
        wrappers,
        named: named || dep_info.is_some(),
        dep_info,
        inputs,
        env,
        helpers,
    })
}

fn decode_dep_info<'a>(p: &mut impl Iterator<Item = &'a str>) -> Option<(PathBuf, Identity)> {
    let stat = parse_identity(p)?;
    Some((unescape_path(p.next()?)?, stat))
}

/// What an input's line holds between its tag and its path.
fn decode_input<'a>(tag: &str, p: &mut impl Iterator<Item = &'a str>) -> Option<InputRecord> {
    Some(match tag {
        "A" => InputRecord::Absent,
        "D" => InputRecord::Dir,
        "U" => InputRecord::Unreadable,
        "L" => InputRecord::Link {
            target: unescape_str(p.next()?)?,
        },
        "F" | "S" => InputRecord::File {
            stat: parse_identity(p)?,
            sha256: p.next()?.to_owned(),
            link_target: match tag {
                "S" => Some(unescape_str(p.next()?)?),
                _ => None,
            },
        },
        _ => return None,
    })
}

/// The eight numbers of an identity. The smallest number stands for a change time that the file
/// system does not keep.
fn identity(id: &Identity) -> String {
    let (m_s, m_ns) = id.modified();
    let (c_s, c_ns) = id.changed().unwrap_or((i64::MIN, i64::MIN));
    let (device, inode, size, mode) = (id.device(), id.inode(), id.size(), id.mode());
    format!("{device}\t{inode}\t{size}\t{m_s}\t{m_ns}\t{c_s}\t{c_ns}\t{mode}")
}

fn parse_identity<'a>(p: &mut impl Iterator<Item = &'a str>) -> Option<Identity> {
    let (device, inode, size) = (number(p)?, number(p)?, number(p)?);
    let modified = (number(p)?, number(p)?);
    let changed = Some((number(p)?, number(p)?)).filter(|time| *time != (i64::MIN, i64::MIN));
    let mode = number(p)?;
    Some(Identity::from_parts(
        device, inode, size, modified, changed, mode,
    ))
}

fn number<'a, T: std::str::FromStr>(p: &mut impl Iterator<Item = &'a str>) -> Option<T> {
    p.next()?.parse().ok()
}

fn escape_path(path: &Path) -> String {
    escape_str(&path.to_string_lossy())
}

fn unescape_path(raw: &str) -> Option<PathBuf> {
    Some(PathBuf::from(unescape_str(raw)?))
}

fn escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_str(raw: &str) -> Option<String> {
    if !raw.contains('\\') {
        return Some(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            't' => out.push('\t'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            _ => return None,
        }
    }
    Some(out)
}

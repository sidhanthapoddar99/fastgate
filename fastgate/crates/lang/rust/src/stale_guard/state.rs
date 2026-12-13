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
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const RECORD_HEADER: &str = "fg-guard-v3";
const STORE_DIR: &str = ".fastgate-build-guard";
const RETRY_LOCK_FILE: &str = "retry.lock";
/// A unit may watch a folder of some hundred thousand files.
const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXTRA_INPUTS: usize = 4096;

static MARKER_SEQ: AtomicU64 = AtomicU64::new(0);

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
}

pub(super) fn store_dir(output_dir: &Path) -> PathBuf {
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

fn extra_inputs_path(output_dir: &Path, workspace_root: &Path) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(b"fastgate-stale-guard-extra-v1\0");
    hash.update(workspace_root.as_os_str().as_encoded_bytes());
    let name = hex::encode(&hash.finalize()[..8]);
    store_dir(output_dir).join(format!("extra-{name}.rec"))
}

pub(super) fn load_extra_inputs(output_dir: &Path, workspace_root: &Path) -> BTreeSet<PathBuf> {
    let path = extra_inputs_path(output_dir, workspace_root);
    let Ok(Some(bytes)) = fastgate_base::fs::regular::read(&path, 1024 * 1024) else {
        return BTreeSet::new();
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return BTreeSet::new();
    };
    text.lines()
        .filter(|l| !l.is_empty())
        .filter_map(unescape_path)
        .take(MAX_EXTRA_INPUTS)
        .collect()
}

pub(super) fn remember_extra_inputs(
    output_dir: &Path,
    workspace_root: &Path,
    added: &BTreeSet<PathBuf>,
) {
    if added.is_empty() {
        return;
    }
    let mut all = load_extra_inputs(output_dir, workspace_root);
    let before = all.len();
    for p in added {
        if all.len() >= MAX_EXTRA_INPUTS {
            break;
        }
        all.insert(p.clone());
    }
    if all.len() == before {
        return;
    }
    let dir = store_dir(output_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut out = String::with_capacity(all.len() * 64);
    for p in &all {
        let _ = writeln!(out, "{}", escape_path(p));
    }
    let _ = fastgate_base::fs::atomic::write(
        &extra_inputs_path(output_dir, workspace_root),
        out.as_bytes(),
    );
}

fn unit_file_path(output_dir: &Path, unit_key: &Path) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(b"fastgate-stale-guard-unit-v2\0");
    hash.update(unit_key.as_os_str().as_encoded_bytes());
    let name = hex::encode(&hash.finalize()[..16]);
    store_dir(output_dir).join(format!("u-{name}.rec"))
}

pub(super) fn load_unit(output_dir: &Path, unit_key: &Path) -> Option<UnitRecord> {
    let path = unit_file_path(output_dir, unit_key);
    let bytes = fastgate_base::fs::regular::read(&path, MAX_RECORD_BYTES).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?;
    let rec = decode_unit(text)?;
    (rec.unit_key == unit_key).then_some(rec)
}

pub(super) fn save_unit(output_dir: &Path, rec: &UnitRecord) {
    let dir = store_dir(output_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = unit_file_path(output_dir, &rec.unit_key);
    let text = encode_unit(rec);
    let _ = fastgate_base::fs::atomic::write(&path, text.as_bytes());
}

fn max_invoked_path(output_dir: &Path, workspace_root: &Path) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(b"fastgate-stale-guard-clock-v1\0");
    hash.update(workspace_root.as_os_str().as_encoded_bytes());
    let name = hex::encode(&hash.finalize()[..8]);
    store_dir(output_dir).join(format!("max-invoked-{name}.rec"))
}

pub(super) fn load_max_invoked(output_dir: &Path, workspace_root: &Path) -> Option<Timestamp> {
    let path = max_invoked_path(output_dir, workspace_root);
    let bytes = fastgate_base::fs::regular::read(&path, 256).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?.trim();
    let mut parts = text.split('\t');
    if parts.next()? != RECORD_HEADER {
        return None;
    }
    let secs = parts.next()?.parse::<i64>().ok()?;
    let nanos = parts.next()?.parse::<i64>().ok()?;
    Some((secs, nanos))
}

pub(super) fn update_max_invoked(output_dir: &Path, workspace_root: &Path, invoked: Timestamp) {
    if load_max_invoked(output_dir, workspace_root).is_some_and(|current| invoked <= current) {
        return;
    }
    let dir = store_dir(output_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let text = format!("{RECORD_HEADER}\t{}\t{}\n", invoked.0, invoked.1);
    let path = max_invoked_path(output_dir, workspace_root);
    let _ = fastgate_base::fs::atomic::write(&path, text.as_bytes());
}

/// Forgets every recorded unit belonging to `workspace_root` (plus its per-checkout clock mark)
/// after the clock moved backwards, leaving other checkouts in a shared build folder untouched.
pub(super) fn forget_checkout(
    output_dir: &Path,
    workspace_root: &Path,
    first_party_roots: &std::collections::BTreeSet<PathBuf>,
) {
    let dir = store_dir(output_dir);
    let _ = fs::remove_file(max_invoked_path(output_dir, workspace_root));
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("u-") || !name.ends_with(".rec") {
            continue;
        }
        let belongs = fastgate_base::fs::regular::read(&path, MAX_RECORD_BYTES)
            .ok()
            .flatten()
            .and_then(|bytes| std::str::from_utf8(&bytes).ok().and_then(decode_unit))
            .is_none_or(|rec| {
                rec.package_root.starts_with(workspace_root)
                    || first_party_roots.contains(&rec.package_root)
            });
        if belongs {
            let _ = fs::remove_file(path);
        }
    }
}

/// Writes and immediately removes a unique tiny file in `output_dir` to sample the filesystem's
/// own current modification timestamp without racing concurrent builds.
pub(super) fn touch_marker(output_dir: &Path) -> Option<Timestamp> {
    fs::create_dir_all(output_dir).ok()?;
    let seq = MARKER_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = output_dir.join(format!(".fastgate-guard-mark-{}-{seq}", std::process::id()));
    fs::write(&path, b"").ok()?;
    let mtime = fs::symlink_metadata(&path)
        .ok()
        .map(|meta| file::modified(&meta));
    let _ = fs::remove_file(&path);
    mtime
}

pub(super) fn read_mtime(path: &Path) -> Option<Timestamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    meta.is_file().then(|| file::modified(&meta))
}

pub(super) fn now_timestamp() -> Timestamp {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (
        i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
        i64::from(dur.subsec_nanos()),
    )
}

pub(super) fn encode_unit(rec: &UnitRecord) -> String {
    let mut out = String::with_capacity(256 + rec.inputs.len() * 110);
    let _ = writeln!(out, "{RECORD_HEADER}");
    let _ = writeln!(out, "key\t{}", escape_path(&rec.unit_key));
    let _ = writeln!(out, "inv\t{}\t{}", rec.invoked.0, rec.invoked.1);
    let _ = writeln!(out, "root\t{}", escape_path(&rec.package_root));
    let _ = writeln!(out, "cc\t{}", escape_str(&rec.compiler));
    if !rec.wrappers.is_empty() {
        let _ = writeln!(out, "wr\t{}", escape_str(&rec.wrappers));
    }
    if let Some((dep_path, dep_id)) = &rec.dep_info {
        let _ = write!(out, "dep\t");
        write_identity(&mut out, dep_id);
        let _ = writeln!(out, "\t{}", escape_path(dep_path));
    }
    for name in &rec.env {
        let _ = writeln!(out, "env\t{}", escape_str(name));
    }
    for (path, entry) in &rec.inputs {
        let ep = escape_path(path);
        match entry {
            InputRecord::Absent => {
                let _ = writeln!(out, "A\t{ep}");
            }
            InputRecord::Dir => {
                let _ = writeln!(out, "D\t{ep}");
            }
            InputRecord::Unreadable => {
                let _ = writeln!(out, "U\t{ep}");
            }
            InputRecord::Link { target } => {
                let _ = writeln!(out, "L\t{}\t{ep}", escape_str(target));
            }
            InputRecord::File {
                link_target: None,
                stat,
                sha256,
            } => {
                let _ = write!(out, "F\t");
                write_identity(&mut out, stat);
                let _ = writeln!(out, "\t{sha256}\t{ep}");
            }
            InputRecord::File {
                link_target: Some(target),
                stat,
                sha256,
            } => {
                let _ = write!(out, "S\t");
                write_identity(&mut out, stat);
                let _ = writeln!(out, "\t{sha256}\t{}\t{ep}", escape_str(target));
            }
        }
    }
    out
}

pub(super) fn decode_unit(text: &str) -> Option<UnitRecord> {
    let mut lines = text.lines();
    if lines.next()? != RECORD_HEADER {
        return None;
    }
    let mut unit_key = None;
    let mut invoked = None;
    let mut package_root = None;
    let mut compiler = None;
    let mut wrappers = String::new();
    let mut dep_info = None;
    let mut inputs = BTreeMap::new();
    let mut env = BTreeSet::new();

    for line in lines.filter(|l| !l.is_empty()) {
        let mut p = line.split('\t');
        let tag = p.next()?;
        match tag {
            "key" => unit_key = Some(unescape_path(p.next()?)?),
            "inv" => invoked = Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?)),
            "root" => package_root = Some(unescape_path(p.next()?)?),
            "cc" => compiler = Some(unescape_str(p.next()?)?),
            "env" => {
                env.insert(unescape_str(p.next()?)?);
            }
            "wr" => wrappers = unescape_str(p.next()?)?,
            "dep" => dep_info = Some(decode_dep_line(&mut p)?),
            _ => {
                let (path, entry) = decode_input_line(tag, &mut p)?;
                inputs.insert(path, entry);
            }
        }
    }

    Some(UnitRecord {
        unit_key: unit_key?,
        invoked: invoked?,
        package_root: package_root?,
        compiler: compiler?,
        wrappers,
        dep_info,
        inputs,
        env,
    })
}

fn decode_dep_line<'a>(p: &mut impl Iterator<Item = &'a str>) -> Option<(PathBuf, Identity)> {
    let stat = parse_identity(p)?;
    Some((unescape_path(p.next()?)?, stat))
}

fn decode_input_line<'a>(
    tag: &str,
    p: &mut impl Iterator<Item = &'a str>,
) -> Option<(PathBuf, InputRecord)> {
    match tag {
        "A" => Some((unescape_path(p.next()?)?, InputRecord::Absent)),
        "D" => Some((unescape_path(p.next()?)?, InputRecord::Dir)),
        "U" => Some((unescape_path(p.next()?)?, InputRecord::Unreadable)),
        "L" => {
            let target = unescape_str(p.next()?)?;
            Some((unescape_path(p.next()?)?, InputRecord::Link { target }))
        }
        "F" => {
            let stat = parse_identity(p)?;
            let sha256 = p.next()?.to_owned();
            let path = unescape_path(p.next()?)?;
            Some((
                path,
                InputRecord::File {
                    link_target: None,
                    stat,
                    sha256,
                },
            ))
        }
        "S" => {
            let stat = parse_identity(p)?;
            let sha256 = p.next()?.to_owned();
            let target = unescape_str(p.next()?)?;
            let path = unescape_path(p.next()?)?;
            Some((
                path,
                InputRecord::File {
                    link_target: Some(target),
                    stat,
                    sha256,
                },
            ))
        }
        _ => None,
    }
}

fn write_identity(out: &mut String, id: &Identity) {
    let (m_s, m_ns) = id.modified();
    let (c_s, c_ns) = id.changed().unwrap_or((i64::MIN, i64::MIN));
    let _ = write!(
        out,
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        id.device(),
        id.inode(),
        id.size(),
        m_s,
        m_ns,
        c_s,
        c_ns,
        id.mode(),
    );
}

fn parse_identity<'a>(p: &mut impl Iterator<Item = &'a str>) -> Option<Identity> {
    let device: u64 = p.next()?.parse().ok()?;
    let inode: u64 = p.next()?.parse().ok()?;
    let size: u64 = p.next()?.parse().ok()?;
    let m_s: i64 = p.next()?.parse().ok()?;
    let m_ns: i64 = p.next()?.parse().ok()?;
    let c_s: i64 = p.next()?.parse().ok()?;
    let c_ns: i64 = p.next()?.parse().ok()?;
    let mode: u32 = p.next()?.parse().ok()?;
    let changed = (c_s != i64::MIN || c_ns != i64::MIN).then_some((c_s, c_ns));
    Some(Identity::from_parts(
        device,
        inode,
        size,
        (m_s, m_ns),
        changed,
        mode,
    ))
}

fn escape_path(path: &Path) -> String {
    escape_str(&path.to_string_lossy())
}

fn unescape_path(raw: &str) -> Option<PathBuf> {
    Some(PathBuf::from(unescape_str(raw)?))
}

fn escape_str(s: &str) -> String {
    if !s
        .bytes()
        .any(|b| matches!(b, b'\\' | b'\t' | b'\n' | b'\r'))
    {
        return s.to_owned();
    }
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

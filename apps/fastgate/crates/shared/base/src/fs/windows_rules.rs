//! The rules the Windows file layer follows, as plain functions over numbers and text, so a test on
//! any platform can check them. The Windows calls themselves only apply what these rules decide.
//!
//! - A lock on Windows is mandatory for the bytes it covers: a read through another handle fails
//!   with "locked a portion of the file". So a record that others read while it is held is locked
//!   on one byte far past anything it holds, never on its content.
//! - A folder flush needs a handle that may write. A handle opened with no access cannot flush, so
//!   every flush would read as not durable.
//! - A path from `canonicalize` carries the verbatim prefix (`\\?\C:\…`, `\\?\UNC\server\…`),
//!   while a path from the user or the environment does not. Two paths are compared only in one
//!   form, with the prefix taken off where the rest is an ordinary drive or share path.
//! - A reparse point (a symbolic link, a junction, a mount point) at a pinned name is refused, as a
//!   link is on Unix.

/// The first byte a record lock covers. It is far past the largest record fastgate writes and past
/// any file a test or a user can make, so no read of a record's bytes ever meets the lock.
pub const RECORD_LOCK_OFFSET: u64 = 1 << 62;

/// How many bytes a record lock covers.
pub const RECORD_LOCK_LENGTH: u64 = 1;

/// `ERROR_ACCESS_DENIED`.
pub const ERROR_ACCESS_DENIED: i32 = 5;
/// `ERROR_SHARING_VIOLATION`: another handle denies the sharing this open asked for.
pub const ERROR_SHARING_VIOLATION: i32 = 32;
/// `ERROR_LOCK_VIOLATION`: another handle holds a lock over the bytes this call touched.
pub const ERROR_LOCK_VIOLATION: i32 = 33;
/// `ERROR_FILE_EXISTS`.
pub const ERROR_FILE_EXISTS: i32 = 80;
/// `ERROR_ALREADY_EXISTS`.
pub const ERROR_ALREADY_EXISTS: i32 = 183;

/// `FILE_ATTRIBUTE_DIRECTORY`.
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// `FILE_FLAG_BACKUP_SEMANTICS`: lets `CreateFile` open a folder.
pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// `FILE_FLAG_OPEN_REPARSE_POINT`: opens a reparse point itself instead of what it points at.
pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// `FILE_SHARE_READ | FILE_SHARE_WRITE`, without `FILE_SHARE_DELETE`: while a pinned folder's
/// handle is open, nobody can rename or remove that folder, so a name under it keeps its meaning.
pub const PINNED_DIR_SHARE: u32 = 0x1 | 0x2;

/// The file that stands for a folder's lock on Windows, which cannot lock a folder itself. It is
/// opened with [`PINNED_DIR_SHARE`], so while anyone holds it nobody can remove it, rename it or
/// replace it, and the folder holding it cannot be renamed either.
pub const FOLDER_LOCK_NAME: &str = ".folder.lock";

/// `FILE_LIST_DIRECTORY`, a folder's read-data right.
pub const FILE_LIST_DIRECTORY: u32 = 0x1;

/// The access a pinned folder's handle asks for. Its share mode binds other opens only when it
/// asks for data access (see [`share_mode_binds`]); listing the folder is the least that does.
pub const PINNED_DIR_ACCESS: u32 = FILE_LIST_DIRECTORY;

/// Whether the share mode of a handle opened with `access` binds later opens of the same file.
/// Windows checks and records sharing only for a handle that asks for read data, write data,
/// append data, execute or delete, directly or through a generic right. A handle with no access,
/// or with attribute access alone, denies nothing, whatever share mode it names.
pub fn share_mode_binds(access: u32) -> bool {
    const READ_DATA: u32 = 0x1;
    const WRITE_DATA: u32 = 0x2;
    const APPEND_DATA: u32 = 0x4;
    const EXECUTE: u32 = 0x20;
    const DELETE: u32 = 0x0001_0000;
    const GENERIC_ANY: u32 = 0x8000_0000 | 0x4000_0000 | 0x2000_0000 | 0x1000_0000;
    access & (READ_DATA | WRITE_DATA | APPEND_DATA | EXECUTE | DELETE | GENERIC_ANY) != 0
}

/// `GENERIC_WRITE`, the access a folder flush needs.
pub const GENERIC_WRITE: u32 = 0x4000_0000;

/// What a failed lock attempt means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockFailure {
    /// Another handle holds it.
    Held,
    /// The attempt itself failed; nothing is known about the holder.
    Failed,
}

/// Reads the system error of a failed non-blocking lock attempt.
pub fn lock_failure(raw_os_error: Option<i32>) -> LockFailure {
    match raw_os_error {
        Some(ERROR_LOCK_VIOLATION) => LockFailure::Held,
        _ => LockFailure::Failed,
    }
}

/// Whether a no-replace rename failed because the destination name is taken.
pub fn name_taken(raw_os_error: Option<i32>) -> bool {
    matches!(raw_os_error, Some(ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS))
}

/// How a folder is opened to flush it: with write access, as a folder, following a link or a
/// junction at its last name to the folder it names, as a Unix open does. Opened without
/// following, the handle would be the link itself, and the flush would leave the folder that
/// holds the new name unflushed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushOpen {
    pub access: u32,
    pub flags: u32,
}

/// The one way the Windows layer opens a folder to flush it.
pub const fn folder_flush() -> FlushOpen {
    FlushOpen {
        access: GENERIC_WRITE,
        flags: FILE_FLAG_BACKUP_SEMANTICS,
    }
}

/// Whether attributes read through a no-follow handle describe a plain folder.
pub fn plain_folder(attributes: u32) -> bool {
    attributes & FILE_ATTRIBUTE_DIRECTORY != 0 && attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

/// Whether attributes read through a no-follow handle describe a plain file.
pub fn plain_file(attributes: u32) -> bool {
    attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0
}

/// The form of a Windows path in which two paths can be compared: the verbatim prefix taken off a
/// drive path (`\\?\C:\x` is `C:\x`) and a share path (`\\?\UNC\host\share\x` is
/// `\\host\share\x`). Any other verbatim path, such as a volume GUID path, keeps its prefix,
/// because it has no plain form. Separators are not changed: `/` is not a separator in a
/// verbatim path, so turning it into `\` would name another file.
pub fn comparable(path: &str) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}").into();
    }
    if let Some(rest) = path.strip_prefix(r"\\?\")
        && is_drive_path(rest)
    {
        return rest.into();
    }
    path.into()
}

/// Why two Windows paths could not be compared by their text alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undecided {
    /// A path is relative, drive-relative, or a device path, so what it names depends on more
    /// than its text.
    NotAbsolute,
    /// A path is a verbatim path with no plain form, such as a volume GUID path, and the other is
    /// not in the same form, so the two may name one file.
    NoPlainForm,
    /// A name holds `.` or `..`, a trailing dot or space, or an empty part, which Windows rewrites
    /// before it looks the path up.
    Rewritten,
    /// Two names differ in letters beyond ASCII, which Windows may fold to the same name by its
    /// own case table.
    CaseBeyondAscii,
    /// A name may be a short 8.3 name (`PROGRA~1`), which can name the same file as a long one.
    ShortName,
}

impl std::fmt::Display for Undecided {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAbsolute => "a path is not absolute",
            Self::NoPlainForm => "a verbatim path has no plain form to compare",
            Self::Rewritten => "a name is one Windows rewrites before it looks it up",
            Self::CaseBeyondAscii => "names differ in letters beyond ASCII",
            Self::ShortName => "a name may be a short 8.3 name",
        })
    }
}

/// Whether two Windows paths name the same place by their text, or why their text cannot tell.
/// Each is first put in its [`comparable`] form. In a plain path both `\` and `/` separate names;
/// in a verbatim one only `\` does. Names are compared with ASCII case ignored, as Windows does
/// on its default filesystems. Where Windows could map two different texts to one file, the
/// answer is [`Undecided`], never a guess. Links, junctions and substituted drives are not
/// followed: a caller that must know whether two paths reach one file compares file identities.
pub fn same_path(a: &str, b: &str) -> Result<bool, Undecided> {
    let (a, b) = (Parsed::of(a)?, Parsed::of(b)?);
    if a.plain != b.plain || (!a.plain && a.names[0] != b.names[0]) {
        return Err(Undecided::NoPlainForm);
    }
    if a.names[0].starts_with("//") != b.names[0].starts_with("//") {
        // A drive and a share can be one place, as `\\host\C$` is `C:` on that host.
        return Err(Undecided::NoPlainForm);
    }
    if a.names.len() != b.names.len() {
        // A short name stands for exactly one name, so depth alone tells them apart.
        return Ok(false);
    }
    let mut unsure = None;
    for (x, y) in a.names.iter().zip(&b.names) {
        if x.eq_ignore_ascii_case(y) {
            continue;
        }
        if maybe_short(x) || maybe_short(y) {
            unsure.get_or_insert(Undecided::ShortName);
        } else if !x.is_ascii() || !y.is_ascii() {
            unsure.get_or_insert(Undecided::CaseBeyondAscii);
        } else {
            return Ok(false);
        }
    }
    unsure.map_or(Ok(true), Err)
}

/// Whether `name` has the shape of a generated short name: a `~` followed by a digit.
fn maybe_short(name: &str) -> bool {
    name.as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit())
}

/// A path split into its names, the root first, with whether it has a plain form.
struct Parsed {
    plain: bool,
    names: Vec<String>,
}

impl Parsed {
    fn of(path: &str) -> Result<Self, Undecided> {
        if path.starts_with(r"\\.\") || path.starts_with(r"\??\") {
            return Err(Undecided::NotAbsolute);
        }
        // A verbatim path is taken as written: only `\` separates its names, and Windows rewrites
        // none of them, so `/`, `.` and a trailing dot are part of a name there.
        let verbatim = path.starts_with(r"\\?\");
        let separators: &[char] = if verbatim { &['\\'] } else { &['\\', '/'] };
        let form = comparable(path);
        let plain = !form.starts_with(r"\\?\");
        let (root, rest) = root_of(&form, separators)?;
        let mut names = vec![root];
        let rest = rest.trim_end_matches(separators);
        for name in rest.split(separators).skip(1) {
            let rewritten =
                name == "." || name == ".." || name.ends_with(['.', ' ']) || name.is_empty();
            if rewritten && !(name.is_empty() && !verbatim) {
                return Err(Undecided::Rewritten);
            }
            if !name.is_empty() {
                names.push(name.to_owned());
            }
        }
        Ok(Self { plain, names })
    }
}

/// The root of a path in its comparable form, in one spelling, and the rest after it: a drive
/// (`c:`), a share (`//host/share`), or a verbatim path's first name.
fn root_of<'a>(form: &'a str, separators: &[char]) -> Result<(String, &'a str), Undecided> {
    if let Some(body) = form.strip_prefix(r"\\?\") {
        let cut = body.find('\\').unwrap_or(body.len());
        return Ok((
            format!(r"\\?\{}", body[..cut].to_ascii_lowercase()),
            &body[cut..],
        ));
    }
    let bytes = form.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &form[2..];
        if rest.is_empty() || rest.starts_with(separators) {
            return Ok((form[..2].to_ascii_lowercase(), rest));
        }
        // `C:name` is relative to the drive's current folder.
        return Err(Undecided::NotAbsolute);
    }
    let Some(body) = form
        .strip_prefix(separators)
        .and_then(|rest| rest.strip_prefix(separators))
    else {
        return Err(Undecided::NotAbsolute);
    };
    let mut parts = body.splitn(3, separators);
    let (host, share) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if host.is_empty() || share.is_empty() {
        return Err(Undecided::NotAbsolute);
    }
    let used = host.len() + 1 + share.len();
    let rest = body.get(used..).unwrap_or("");
    Ok((
        format!(
            "//{}/{}",
            host.to_ascii_lowercase(),
            share.to_ascii_lowercase()
        ),
        rest,
    ))
}

fn is_drive_path(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\')
}

#[cfg(test)]
mod tests;

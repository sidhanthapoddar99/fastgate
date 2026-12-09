//! Process facts from Linux's `/proc`: the fields of `/proc/<pid>/stat`, read safely past a command
//! name that may hold spaces and parentheses, and the kernel's boot ID. Reading the files is the
//! caller's, because callers bound their reads differently.

use std::fmt::Display;
use std::io;
use std::path::PathBuf;
use std::str::FromStr;

/// The file that holds the kernel's boot ID, which changes on every boot.
pub const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// `/proc/<pid>/stat`.
pub fn stat_path(pid: impl Display) -> PathBuf {
    PathBuf::from(format!("/proc/{pid}/stat"))
}

/// Whether a read under `/proc/<pid>` failed because the process ended: its folder is gone, or the
/// kernel says no such process.
pub fn vanished(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
        || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error())
}

/// One line of `/proc/<pid>/stat`, split into fields. Fields are numbered as `proc(5)` numbers
/// them: 1 is the process ID, 2 the command name, 3 the state, 22 the start time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat<'a> {
    /// Fields 3 onward: everything after the command name's last `)`.
    after_name: Vec<&'a str>,
}

impl<'a> Stat<'a> {
    /// Splits `text` after the last `)`, which closes the command name. `None` when there is none.
    pub fn parse(text: &'a str) -> Option<Self> {
        let end = text.rfind(')')?;
        Some(Self::split(&text[end + 1..]))
    }

    /// As [`Stat::parse`], for the raw bytes of the file. A command name need not be UTF-8; only
    /// the fields after it must be.
    pub fn parse_bytes(bytes: &'a [u8]) -> Option<Self> {
        let end = bytes.iter().rposition(|b| *b == b')')?;
        std::str::from_utf8(&bytes[end + 1..]).ok().map(Self::split)
    }

    fn split(rest: &'a str) -> Self {
        Self {
            after_name: rest.split_whitespace().collect(),
        }
    }

    /// Field `n`, from 3 on. Fields 1 and 2 come before the cut, so they are `None`.
    pub fn field(&self, n: usize) -> Option<&'a str> {
        self.after_name.get(n.checked_sub(3)?).copied()
    }

    /// Field `n` parsed as a number, or `None` when it is missing or not one.
    pub fn number<T: FromStr>(&self, n: usize) -> Option<T> {
        self.field(n)?.parse().ok()
    }

    /// Field 3: the state, such as `R`, `S`, `Z` (zombie) or `X` (dead).
    pub fn state(&self) -> Option<&'a str> {
        self.field(3)
    }

    /// Field 4: the parent's process ID.
    pub fn parent<T: FromStr>(&self) -> Option<T> {
        self.number(4)
    }

    /// Field 5: the process group.
    pub fn group<T: FromStr>(&self) -> Option<T> {
        self.number(5)
    }

    /// Field 6: the session.
    pub fn session<T: FromStr>(&self) -> Option<T> {
        self.number(6)
    }

    /// Field 20: the number of threads.
    pub fn threads<T: FromStr>(&self) -> Option<T> {
        self.number(20)
    }

    /// Field 22: the start time, in clock ticks since boot. With the process ID it names one
    /// process, because an ID is reused only by a process that started later.
    pub fn start_time(&self) -> Option<u64> {
        self.number(22)
    }
}

/// Whether `id` has the boot ID's shape: a lowercase or uppercase UUID, 36 characters with dashes
/// at 8, 13, 18 and 23.
pub fn is_boot_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// The queue's looser boot ID check: 36 bytes, each a hex digit or a dash, with the dashes
/// anywhere. Everything [`is_boot_id`] accepts passes, and so do values with dashes out of place.
/// The queue's own boot ID reader uses it, so that reader accepts exactly what it accepted before
/// the stricter shape existed.
pub fn is_loose_boot_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// The kernel's boot ID, read now, without its newline. A value without the boot ID's shape is an
/// error, because a wrong ID would match records from another boot.
pub fn boot_id() -> io::Result<String> {
    let text = std::fs::read_to_string(BOOT_ID)?;
    let id = text.trim();
    if is_boot_id(id) {
        Ok(id.to_owned())
    } else {
        Err(io::Error::other("the kernel boot ID is malformed"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "4242 (a) b (c)) S 1 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 3 0 \
                        98765 1000 50 18446744073709551615";

    #[test]
    fn a_name_with_spaces_and_parentheses_does_not_shift_the_fields() {
        let stat = Stat::parse(LINE).expect("a stat line");
        assert_eq!(stat.state(), Some("S"));
        assert_eq!(stat.parent::<i32>(), Some(1));
        assert_eq!(stat.group::<u32>(), Some(4242));
        assert_eq!(stat.session::<i32>(), Some(4242));
        assert_eq!(stat.threads::<u32>(), Some(3));
        assert_eq!(stat.start_time(), Some(98_765));
        assert_eq!(stat.field(2), None);
        assert_eq!(Stat::parse_bytes(LINE.as_bytes()), Some(stat));
    }

    #[test]
    fn a_short_or_nameless_line_gives_nothing() {
        assert_eq!(Stat::parse("no name here"), None);
        let short = Stat::parse("1 (x) Z 0").expect("cut");
        assert_eq!(short.state(), Some("Z"));
        assert_eq!(short.parent::<i32>(), Some(0));
        assert_eq!(short.group::<i32>(), None);
        assert_eq!(short.start_time(), None);
        let bad = Stat::parse("1 (x) S one").expect("cut");
        assert_eq!(bad.parent::<i32>(), None);
    }

    #[test]
    fn only_the_fields_after_the_name_must_be_utf8() {
        let mut bytes = b"7 (\xff\xfe) R 1 7 7".to_vec();
        assert_eq!(
            Stat::parse_bytes(&bytes).and_then(|s| s.group::<i32>()),
            Some(7)
        );
        bytes.extend_from_slice(b" \xff");
        assert_eq!(Stat::parse_bytes(&bytes), None);
    }

    #[test]
    fn this_process_reads_its_own_start_time() {
        let text = std::fs::read_to_string(stat_path("self")).expect("own stat");
        let stat = Stat::parse(&text).expect("parsed");
        assert!(stat.start_time().is_some());
        let gone = std::fs::read(stat_path(i32::MAX)).expect_err("no such process");
        assert!(vanished(&gone));
    }

    #[test]
    fn the_boot_id_has_its_shape() {
        assert!(is_boot_id("0f3c2a1e-9b8d-4c7e-a6f5-0123456789ab"));
        assert!(!is_boot_id("0f3c2a1e-9b8d-4c7e-a6f5-0123456789a"));
        assert!(!is_boot_id("0f3c2a1e99b8d-4c7e-a6f5-0123456789ab"));
        assert!(!is_boot_id("0f3c2a1e-9b8d-4c7e-a6f5-0123456789ag"));
        assert!(is_loose_boot_id("0f3c2a1e-9b8d-4c7e-a6f5-0123456789ab"));
        assert!(is_loose_boot_id("0f3c2a1e99b8d-4c7e-a6f5-0123456789ab"));
        assert!(is_loose_boot_id("------------------------------------"));
        assert!(!is_loose_boot_id("0f3c2a1e-9b8d-4c7e-a6f5-0123456789a"));
        assert!(!is_loose_boot_id("0f3c2a1e-9b8d-4c7e-a6f5-0123456789ag"));
        let id = boot_id().expect("this machine's boot ID");
        assert!(is_boot_id(&id));
        assert_eq!(boot_id().expect("again"), id);
    }
}

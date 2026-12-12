//! Disks as the kernel shows them in `/sys` and the mount table.

use super::wear::Stream;
use super::{Boot, Disk, Space};
use crate::isolation::systemd::client::{self, Capture};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Instant;

/// The kernel counts sectors of this size whatever the disk's own sector is.
const SECTOR: u64 = 512;

/// Which field of a disk's `stat` file holds the sectors written.
const SECTORS_WRITTEN: usize = 6;

/// How many volumes may lie on each other, so a loop in `/sys` ends.
const DEEPEST: usize = 16;

pub(super) fn boot() -> Result<Boot, String> {
    let id = fastgate_base::process::boot_id()
        .map_err(|e| format!("this boot's ID could not be read: {e}"))?;
    let up = fs::read_to_string("/proc/uptime").map_err(|e| format!("/proc/uptime: {e}"))?;
    let up: f64 = up
        .split_whitespace()
        .next()
        .and_then(|seconds| seconds.parse().ok())
        .ok_or("/proc/uptime holds no time")?;
    Ok(Boot {
        id: id.to_owned(),
        at_ms: fastgate_base::time::now_ms().saturating_sub((up * 1000.0) as u64),
    })
}

/// Runs one question over the system bus until `end`, and reads one stream of it.
pub(super) fn bus(
    mut command: Command,
    stream: Stream,
    end: Instant,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let capture = match stream {
        Stream::Answer => Capture::Stdout,
        Stream::Refusal => Capture::Stderr,
    };
    client::plain_busctl_stderr(&mut command);
    client::run_until(&mut command, capture, end)
}

pub(super) fn space(folder: &Path) -> Result<Space, String> {
    let stat = rustix::fs::statvfs(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    Ok(Space {
        free: stat.f_bavail.saturating_mul(stat.f_frsize),
        total: stat.f_blocks.saturating_mul(stat.f_frsize),
    })
}

pub(super) fn behind(folder: &Path) -> Result<Vec<Disk>, String> {
    let folder = fs::canonicalize(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let dev = fs::metadata(&folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .dev();
    let number = format!("{}:{}", rustix::fs::major(dev), rustix::fs::minor(dev));
    let table = || fs::read("/proc/self/mountinfo").map_err(|e| format!("the mount table: {e}"));
    find(Path::new("/sys"), &folder, &number, table)
}

fn find(
    sys: &Path,
    folder: &Path,
    number: &str,
    table: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<Vec<Disk>, String> {
    let direct = sys.join("dev/block").join(number);
    let device = if direct.exists() {
        direct
    } else {
        // A filesystem over several devices, such as btrfs, has a number of its own.
        sys.join("class/block").join(source(&table()?, folder)?)
    };
    let mut disks = BTreeMap::new();
    below(&device, 0, &mut disks)?;
    Ok(disks.into_values().collect())
}

/// The name of the device mounted where `folder` is, or why there is none.
fn source(table: &[u8], folder: &Path) -> Result<String, String> {
    let mut best: Option<(usize, &[u8], &[u8])> = None;
    for line in table.split(|b| *b == b'\n') {
        let mut fields = line.split(|b| *b == b' ');
        let Some(point) = fields.nth(4).map(unescaped) else {
            continue;
        };
        let mut after = fields.skip_while(|field| *field != b"-").skip(1);
        let (Some(kind), Some(from)) = (after.next(), after.next()) else {
            continue;
        };
        let point = Path::new(std::ffi::OsStr::from_bytes(&point)).to_path_buf();
        let depth = point.as_os_str().len();
        // A later mount on the same folder hides the one before it.
        if folder.starts_with(&point) && best.is_none_or(|(deepest, ..)| depth >= deepest) {
            best = Some((depth, kind, from));
        }
    }
    let (_, kind, from) = best.ok_or("the mount table does not name this folder's mount")?;
    let from = unescaped(from);
    let device = Path::new(std::ffi::OsStr::from_bytes(&from));
    if !device.starts_with("/dev") {
        return Err(format!(
            "the folder is on {}, which is not a disk of this computer",
            String::from_utf8_lossy(kind)
        ));
    }
    let device = fs::canonicalize(device).unwrap_or_else(|_| device.to_path_buf());
    let name = device.file_name().ok_or("the mounted device has no name")?;
    Ok(name.to_string_lossy().into_owned())
}

/// The mount table writes a space, a tab, a newline and a backslash as three octal digits.
fn unescaped(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&byte, after)) = rest.split_first() {
        let octal = (byte == b'\\')
            .then(|| after.get(..3))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        out.push(octal.unwrap_or(byte));
        rest = if octal.is_some() { &after[3..] } else { after };
    }
    out
}

/// Adds the physical disks below `device`: a partition's disk, and each device a volume lies on.
fn below(device: &Path, depth: usize, disks: &mut BTreeMap<String, Disk>) -> Result<(), String> {
    if depth > DEEPEST {
        return Err("the volumes below this folder do not end".into());
    }
    let mut device: PathBuf =
        fs::canonicalize(device).map_err(|e| format!("{}: {e}", device.display()))?;
    if device.join("partition").exists() {
        device.pop();
    }
    let lower: Vec<PathBuf> = fs::read_dir(device.join("slaves"))
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    if !lower.is_empty() {
        return lower
            .iter()
            .try_for_each(|device| below(device, depth + 1, disks));
    }
    let disk = physical(&device)?;
    disks.insert(disk.id.clone(), disk);
    Ok(())
}

fn physical(device: &Path) -> Result<Disk, String> {
    let name = device
        .file_name()
        .ok_or("the disk has no name")?
        .to_string_lossy()
        .into_owned();
    if !device.join("device").exists() {
        return Err(format!("{name} is not a physical disk"));
    }
    let text = |file: &str| {
        let text = fs::read_to_string(device.join(file)).ok()?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    };
    let sectors: u64 = text("stat")
        .and_then(|stat| stat.split_whitespace().nth(SECTORS_WRITTEN)?.parse().ok())
        .ok_or_else(|| format!("{name} has no readable write counter"))?;
    Ok(Disk {
        id: ["wwid", "device/wwid", "serial"]
            .into_iter()
            .find_map(text)
            .unwrap_or_else(|| name.clone()),
        model: text("device/model"),
        written: sectors.saturating_mul(SECTOR),
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A `/sys` with two real disks, a partition on each, and what `extra` adds.
    struct Sys(tempfile::TempDir);

    impl Sys {
        fn new() -> Self {
            let sys = Self(tempfile::tempdir().expect("temp"));
            for (disk, sectors) in [("sda", 100), ("sdb", 7)] {
                sys.write(&format!("devices/{disk}/device/model"), "Some Disk  \n");
                sys.write(
                    &format!("devices/{disk}/device/wwid"),
                    &format!("id-{disk}"),
                );
                sys.write(
                    &format!("devices/{disk}/stat"),
                    &format!(" 1 2 3 4 5 6 {sectors} 8 9 10 11"),
                );
                sys.write(&format!("devices/{disk}/{disk}1/partition"), "1");
                sys.device(&format!("{disk}/{disk}1"), &format!("8:{}", sectors));
            }
            sys
        }

        fn path(&self) -> &Path {
            self.0.path()
        }

        fn write(&self, at: &str, text: &str) {
            let at = self.path().join(at);
            fs::create_dir_all(at.parent().expect("parent")).expect("folder");
            fs::write(at, text).expect("write");
        }

        fn device(&self, device: &str, number: &str) {
            let device = self.path().join("devices").join(device);
            fs::create_dir_all(&device).expect("device");
            for (folder, name) in [
                ("dev/block", number),
                ("class/block", device.file_name().unwrap().to_str().unwrap()),
            ] {
                let folder = self.path().join(folder);
                fs::create_dir_all(&folder).expect("folder");
                symlink(&device, folder.join(name)).expect("link");
            }
        }

        fn volume(&self, name: &str, number: &str, over: &[&str]) {
            self.device(name, number);
            let slaves = self.path().join("devices").join(name).join("slaves");
            fs::create_dir_all(&slaves).expect("slaves");
            for lower in over {
                let to = fs::canonicalize(self.path().join("class/block").join(lower)).unwrap();
                symlink(to, slaves.join(lower)).expect("slave");
            }
        }

        fn find(&self, number: &str, table: &str) -> Result<Vec<(String, u64)>, String> {
            let table = table.as_bytes().to_vec();
            let disks = find(self.path(), Path::new("/home/a b/x"), number, || Ok(table))?;
            Ok(disks.into_iter().map(|d| (d.name, d.written)).collect())
        }
    }

    #[test]
    fn a_partition_counts_as_its_whole_disk() {
        let sys = Sys::new();
        assert_eq!(sys.find("8:100", ""), Ok(vec![("sda".into(), 51_200)]));
    }

    #[test]
    fn an_encrypted_logical_volume_gives_each_disk_below_it_once() {
        let sys = Sys::new();
        sys.volume("dm-0", "253:0", &["sda1"]);
        sys.volume("dm-1", "253:1", &["dm-0"]);
        assert_eq!(sys.find("253:1", ""), Ok(vec![("sda".into(), 51_200)]));
        // Two layers over the same disk, and one over both disks.
        sys.volume("dm-2", "253:2", &["dm-0", "sda1", "sdb1"]);
        assert_eq!(
            sys.find("253:2", ""),
            Ok(vec![("sda".into(), 51_200), ("sdb".into(), 3_584)])
        );
    }

    #[test]
    fn a_filesystem_with_its_own_number_is_found_through_its_mount() {
        let sys = Sys::new();
        let table = "1 0 8:1 / / rw - ext4 /dev/sdb1 rw\n\
                     2 1 0:40 /@home /home/a\\040b rw shared:1 - btrfs /dev/sda1 rw\n\
                     3 1 0:41 / /home/a rw - tmpfs tmpfs rw\n";
        assert_eq!(sys.find("0:99", table), Ok(vec![("sda".into(), 51_200)]));
    }

    #[test]
    fn a_folder_in_memory_or_on_no_real_disk_says_so() {
        let sys = Sys::new();
        let why = sys
            .find("0:99", "1 0 0:99 / / rw - tmpfs tmpfs rw\n")
            .expect_err("tmpfs");
        assert!(why.contains("tmpfs"), "{why}");
        sys.write("devices/loop0/stat", "1 2 3 4 5 6 7");
        sys.device("loop0", "7:0");
        let why = sys.find("7:0", "").expect_err("loop");
        assert!(why.contains("loop0"), "{why}");
    }

    #[test]
    fn this_machine_answers_or_gives_a_reason_and_knows_its_boot() {
        match behind(Path::new(env!("CARGO_MANIFEST_DIR"))) {
            Ok(disks) => assert!(!disks.is_empty()),
            Err(why) => assert!(!why.is_empty()),
        }
        let boot = boot().expect("boot");
        assert!(boot.at_ms < fastgate_base::time::now_ms());
    }
}

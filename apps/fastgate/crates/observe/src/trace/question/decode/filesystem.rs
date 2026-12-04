//! Decode the filesystem type and mount flags from a successful statfs reply.

use super::{Kernel, Parsed, Question, Unkeyable, fields};
use std::path::PathBuf;

pub(super) fn decode(stat: &str) -> Option<Kernel> {
    let body = stat.strip_prefix('{')?.strip_suffix('}')?;
    let mut magic = None;
    let mut flags = None;
    for field in fields::split(body)? {
        if let Some(value) = field.strip_prefix("f_type=") {
            if magic.replace(magic_value(value)?).is_some() {
                return None;
            }
        } else if let Some(value) = field.strip_prefix("f_flags=")
            && flags.replace(flag_value(value)?).is_some()
        {
            return None;
        }
    }
    Some(Kernel::FileSystem {
        magic: magic?,
        flags: flags?,
    })
}

pub(super) fn record(trace: &mut Parsed, question: Question) -> Option<Option<PathBuf>> {
    let path = question.base.directory().join(&question.path);
    let asked = trace.questions.as_mut()?;
    if matches!(&question.kernel, Some(Kernel::FileSystem { .. }))
        && asked
            .cargo
            .as_mut()
            .is_some_and(|cargo| cargo.accept_filesystem_query(&question, &path))
    {
        asked.push(question);
    } else {
        trace.faults.insert(Unkeyable::UnsupportedOperation(
            "a filesystem query without verified Cargo evidence".into(),
        ));
    }
    Some(Some(path))
}

fn number(text: &str) -> Option<u64> {
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

fn magic_value(text: &str) -> Option<u64> {
    // Linux magic numbers as printed symbolically by strace. An unknown spelling refuses.
    Some(match text {
        "EXT2_SUPER_MAGIC" | "EXT3_SUPER_MAGIC" | "EXT4_SUPER_MAGIC" => 0xef53,
        "NFS_SUPER_MAGIC" => 0x6969,
        "BTRFS_SUPER_MAGIC" => 0x9123_683e,
        "XFS_SUPER_MAGIC" => 0x5846_5342,
        "OVERLAYFS_SUPER_MAGIC" => 0x794c_7630,
        "TMPFS_MAGIC" => 0x0102_1994,
        "RAMFS_MAGIC" => 0x8584_58f6,
        "F2FS_SUPER_MAGIC" => 0xf2f5_2010,
        "CIFS_SUPER_MAGIC" => 0xff53_4d42,
        "SMB2_SUPER_MAGIC" => 0xfe53_4d42,
        "FUSE_SUPER_MAGIC" => 0x6573_5546,
        _ => return number(text),
    })
}

fn flag_value(text: &str) -> Option<u64> {
    text.split('|').try_fold(0, |flags, flag| {
        let bit = match flag {
            "ST_RDONLY" => 1,
            "ST_NOSUID" => 2,
            "ST_NODEV" => 4,
            "ST_NOEXEC" => 8,
            "ST_SYNCHRONOUS" => 16,
            "ST_VALID" => 32,
            "ST_MANDLOCK" => 64,
            "ST_WRITE" => 128,
            "ST_APPEND" => 256,
            "ST_IMMUTABLE" => 512,
            "ST_NOATIME" => 1024,
            "ST_NODIRATIME" => 2048,
            "ST_RELATIME" => 4096,
            "ST_NOSYMFOLLOW" => 8192,
            _ => number(flag)?,
        };
        Some(flags | bit)
    })
}

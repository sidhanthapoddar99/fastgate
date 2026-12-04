//! One label's own answer digest: its answer without its child node, under one projection.
//!
//! `absent` and `denied` carry no object. A present object is its kind, then each field its
//! question asks for, each under its own tag: `meta` (mode, owner, group), `content`, `exec`,
//! `link`, `names` (the listing's digest), `filesystem-kind`, `controlling-terminal-device`,
//! and, under the raw projection
//! only, `raw`. A symbolic
//! link always holds its target, whatever was asked, because a link the walk recorded without LINK
//! would otherwise keep its X when it is pointed somewhere else.

use super::{Answer, HostFilesystem, Kind, Object, RawMeta, Time};
use crate::frame::{Frame, hasher};
use crate::{Ask, Digest};
use sha2::Sha256;

/// The longest link target Linux stores.
const MAX_LINK: usize = 4096;

/// The digest of an answer to `ask`, and whether the fold walks into the label's child node,
/// which it does only for a present directory that was walked through or listed. An answer that
/// does not fit its question gives the name of the field at fault.
pub(crate) fn own(answer: &Answer, ask: Ask, raw: bool) -> Result<(Digest, bool), &'static str> {
    if ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE) && !matches!(answer, Answer::Present(_)) {
        return Err("controlling terminal device");
    }
    if ask.contains(Ask::STABLE_DIRECTORY) && !matches!(answer, Answer::Present(_)) {
        return Err("stable directory");
    }
    match answer {
        Answer::Absent => Ok((hasher(b"absent").finish(), false)),
        Answer::Denied(errno) => {
            let mut hash = hasher(b"denied");
            hash.u32(errno.get() as u32);
            Ok((hash.finish(), false))
        }
        Answer::Present(object) => {
            check(object, ask, raw)?;
            let walks = object.kind == Kind::Directory && ask.has_child();
            Ok((object_digest(object, raw), walks))
        }
    }
}

fn check(object: &Object, ask: Ask, raw: bool) -> Result<(), &'static str> {
    let regular = object.kind == Kind::Regular;
    let wants_link = object.kind == Kind::Symlink;
    let wants_listing = object.kind == Kind::Directory && ask.contains(Ask::LIST);
    fits(object.meta.is_some(), ask.wants_meta(), "mode and owner")?;
    fits(
        object.content.is_some(),
        regular && ask.wants_meta(),
        "content",
    )?;
    fits(
        object.exec.is_some(),
        regular && ask.contains(Ask::EXEC),
        "exec bits",
    )?;
    fits(object.link.is_some(), wants_link, "link target")?;
    fits(object.listing.is_some(), wants_listing, "listing")?;
    fits(
        object.filesystem_kind.is_some(),
        ask.contains(Ask::FILESYSTEM_KIND),
        "filesystem kind",
    )?;
    fits(
        object.controlling_terminal_device,
        ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE),
        "controlling terminal device",
    )?;
    fits(
        object.character_device.is_some(),
        object.kind == Kind::CharDevice && ask.wants_character_device(),
        "character device number",
    )?;
    if object.controlling_terminal_device && object.character_device != Some((5, 0)) {
        return Err("controlling terminal device");
    }
    if !object.controlling_terminal_device
        && object
            .character_device
            .is_some_and(|number| !matches!(number, (1, 3 | 5 | 8 | 9)))
    {
        return Err("character device number");
    }
    fits(
        object.stable_directory.is_some(),
        ask.contains(Ask::STABLE_DIRECTORY),
        "stable directory",
    )?;
    if object.stable_directory.is_some_and(|directory| {
        object.kind != Kind::Directory
            || directory.meta.mode & !0o7777 != 0
            || object.meta.is_some_and(|meta| meta != directory.meta)
    }) {
        return Err("stable directory");
    }
    fits(
        object.host_pseudo_parent.is_some(),
        ask.is_host_pseudo_parent(),
        "host parent filesystem",
    )?;
    if object.host_pseudo_parent.is_some() && object.kind != Kind::Directory {
        return Err("host parent filesystem");
    }
    if !ask
        .accesses()
        .eq(object.access.entries().map(|(mode, _)| mode))
    {
        return Err("access outcomes");
    }
    values(object, ask)?;
    if raw {
        fits(object.raw.is_some(), true, "raw metadata")?;
        let native = object.listing.as_ref().is_none_or(|l| l.has_native());
        fits(native, true, "native listing order")?;
    }
    Ok(())
}

fn fits(has: bool, wants: bool, field: &'static str) -> Result<(), &'static str> {
    if has == wants { Ok(()) } else { Err(field) }
}

fn values(object: &Object, ask: Ask) -> Result<(), &'static str> {
    if let Some(meta) = object.meta {
        if meta.mode & !0o7777 != 0 {
            return Err("mode beyond the permission bits");
        }
        if ask.contains(Ask::EXEC) && meta.mode & 0o6000 != 0 {
            return Err("set-id bits on an executed file");
        }
    }
    if object.exec.is_some_and(|bits| bits & !0o111 != 0) {
        return Err("exec bits beyond 0o111");
    }
    let bad_link = |t: &Vec<u8>| t.is_empty() || t.len() > MAX_LINK || t.contains(&0);
    if object.link.as_ref().is_some_and(bad_link) {
        return Err("link target");
    }
    Ok(())
}

fn object_digest(object: &Object, raw: bool) -> Digest {
    let mut hash = hasher(b"object");
    hash.u8(object.kind.code());
    if let Some(meta) = object.meta {
        hash.field(b"meta").u32(meta.mode.into());
        hash.u32(meta.uid).u32(meta.gid);
    }
    if let Some(content) = &object.content {
        hash.field(b"content").digest(content);
    }
    if let Some(bits) = object.exec {
        hash.field(b"exec").u32(bits.into());
    }
    if let Some(target) = &object.link {
        hash.field(b"link").field(target);
    }
    if let Some(listing) = &object.listing {
        hash.field(b"names").digest(&listing.digest(raw));
    }
    if let Some(filesystem) = object.filesystem_kind {
        hash.field(b"filesystem-kind")
            .u64(filesystem.magic)
            .u64(filesystem.flags);
    }
    if let Some((major, minor)) = object.character_device {
        hash.field(b"character-device").u32(major).u32(minor);
    }
    if object.controlling_terminal_device {
        hash.field(b"controlling-terminal-enxio");
    }
    if let Some(directory) = object.stable_directory {
        hash.field(b"stable-directory")
            .u32(directory.device.0)
            .u32(directory.device.1)
            .u64(directory.inode)
            .u32(directory.meta.mode.into())
            .u32(directory.meta.uid)
            .u32(directory.meta.gid);
    }
    if let Some(filesystem) = object.host_pseudo_parent {
        let code = match filesystem {
            HostFilesystem::Proc => 1,
            HostFilesystem::Sys => 2,
        };
        hash.field(b"host-parent-filesystem").u8(code);
    }
    for (mode, errno) in object.access.entries() {
        hash.field(b"access").u8(mode.bits()).u32(errno.into());
    }
    if let (true, Some(meta)) = (raw, &object.raw) {
        raw_meta(hash.field(b"raw"), meta);
    }
    hash.finish()
}

fn raw_meta(hash: &mut Frame<Sha256>, meta: &RawMeta) {
    for value in [
        meta.dev,
        meta.rdev,
        meta.mount_id,
        meta.ino,
        meta.nlink,
        meta.size,
        meta.blocks,
    ] {
        hash.u64(value);
    }
    for time in [meta.atime, meta.btime, meta.ctime, meta.mtime] {
        time_field(hash, time);
    }
}

fn time_field(hash: &mut Frame<Sha256>, time: Time) {
    hash.u64(time.sec as u64).u32(time.nsec);
}

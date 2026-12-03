//! The segment being replaced is the newest input. A durable cut says which other input names
//! belong to that replacement. A reader can use the old set or the new set, even if a merger
//! dies between replacing the anchor and retiring the other names.

use super::{Maintained, Maintenance, remove};
use crate::Store;
use crate::disk::Folder;
use crate::disk::file::{self, Step};
use crate::disk::layout::{hex, is_segment_name};
use crate::segments::records;
use fastgate_segment::{Segment, SegmentId};
use fastgate_tree::Digest;
use std::fs::File;
use std::io::{self, Read};

pub(super) const CUT: &str = "compaction";
const MAX_CUT: u64 = 4 << 20;
const CUT_RECORD: u32 = u32::MAX;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MergeCut {
    id: SegmentId,
    names: Vec<String>,
    discard: bool,
}

impl MergeCut {
    pub(crate) fn read(store: &Store) -> io::Result<Option<Self>> {
        let Some(file) = store.live.segments.open_file(CUT)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(MAX_CUT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_CUT {
            return Err(invalid_cut());
        }
        let key = cut_key(store);
        let payload =
            records::verified(store.signer(), CUT_RECORD, &key, &bytes).ok_or_else(invalid_cut)?;
        let text = std::str::from_utf8(payload).map_err(|_| invalid_cut())?;
        let (head, names) = text.split_once('\n').ok_or_else(invalid_cut)?;
        let (mode, id) = head.split_once(' ').ok_or_else(invalid_cut)?;
        let discard = match mode {
            "replace" => false,
            "discard" => true,
            _ => return Err(invalid_cut()),
        };
        let id = id.as_bytes().as_chunks::<2>();
        if id.0.len() != 16 || !id.1.is_empty() {
            return Err(invalid_cut());
        }
        let mut bytes = [0u8; 16];
        for (dest, pair) in bytes.iter_mut().zip(id.0) {
            let pair = std::str::from_utf8(pair).map_err(|_| invalid_cut())?;
            *dest = u8::from_str_radix(pair, 16).map_err(|_| invalid_cut())?;
        }
        let names: Vec<String> = names.split_terminator('\n').map(str::to_owned).collect();
        if names.iter().any(|name| !is_segment_name(name))
            || !names.windows(2).all(|pair| pair[0] < pair[1])
        {
            return Err(invalid_cut());
        }
        Ok(Some(MergeCut {
            id: SegmentId(bytes),
            names,
            discard,
        }))
    }

    pub(crate) fn anchor(&self) -> Option<&str> {
        if self.discard {
            None
        } else {
            self.names.last().map(String::as_str)
        }
    }

    pub(crate) fn id(&self) -> SegmentId {
        self.id
    }

    pub(crate) fn retires(&self, name: &str) -> bool {
        self.anchor() != Some(name)
            && self
                .names
                .binary_search_by(|n| n.as_str().cmp(name))
                .is_ok()
    }

    fn write(&self, store: &Store) -> io::Result<()> {
        let mode = if self.discard { "discard" } else { "replace" };
        let mut text = format!("{mode} {}\n", hex(&self.id.0));
        for name in &self.names {
            text.push_str(name);
            text.push('\n');
        }
        let key = cut_key(store);
        let signed = records::signed(store.signer(), CUT_RECORD, &key, text.as_bytes());
        file::replace(&store.live.segments, CUT, &signed)
    }

    pub(crate) fn installed(&self, dir: &Folder) -> io::Result<bool> {
        let Some(anchor) = self.anchor() else {
            return Ok(self.discard);
        };
        let Some(file) = dir.open_file(anchor)? else {
            return Err(invalid_cut());
        };
        let segment = Segment::open(file).map_err(crate::segments::io_error)?;
        Ok(segment.id() == self.id())
    }
}

pub(super) fn recover(store: &Store, mode: Maintenance, out: &mut Maintained) -> io::Result<()> {
    let dir = &store.live.segments;
    let Some(cut) = MergeCut::read(store)? else {
        return Ok(());
    };
    if cut.names.is_empty() {
        return Ok(());
    }
    if cut.installed(dir)? {
        // The original process may have died just after the rename.
        if mode.applies() {
            dir.sync()?;
        }
        retire(dir, &cut, mode, out)?;
    }
    if mode.applies() {
        settle(store, cut.id)?;
    }
    Ok(())
}

pub(super) fn commit(
    store: &Store,
    id: SegmentId,
    names: Vec<String>,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    mode: Maintenance,
    out: &mut Maintained,
    step: &mut dyn FnMut(Step),
) -> io::Result<()> {
    let dir = &store.live.segments;
    let cut = MergeCut {
        id,
        names,
        discard: false,
    };
    let anchor = cut.anchor().ok_or_else(invalid_cut)?;
    mode.checkpoint()?;
    cut.write(store)?;
    file::replace_from_checked(dir, anchor, fill, || mode.checkpoint(), step)?;
    out.segments_written += 1;
    out.segments_removed += 1;
    retire(dir, &cut, mode, out)?;
    settle(store, cut.id)
}

pub(super) fn discard(
    store: &Store,
    id: SegmentId,
    names: Vec<String>,
    mode: Maintenance,
    out: &mut Maintained,
) -> io::Result<()> {
    let cut = MergeCut {
        id,
        names,
        discard: true,
    };
    mode.checkpoint()?;
    cut.write(store)?;
    retire(&store.live.segments, &cut, mode, out)?;
    settle(store, cut.id)
}

fn retire(dir: &Folder, cut: &MergeCut, mode: Maintenance, out: &mut Maintained) -> io::Result<()> {
    for name in cut
        .names
        .iter()
        .filter(|name| cut.anchor() != Some(name.as_str()))
    {
        mode.checkpoint()?;
        if let Some(size) = dir.file_size(name)?
            && remove(dir, name, mode)?
        {
            out.segments_removed += 1;
            out.bytes_reclaimed += size;
        }
    }
    if mode.applies() {
        dir.sync()?;
    }
    Ok(())
}

fn settle(store: &Store, id: SegmentId) -> io::Result<()> {
    MergeCut {
        id,
        names: Vec::new(),
        discard: false,
    }
    .write(store)
}

fn cut_key(store: &Store) -> Digest {
    let (device, inode) = store.live.identity;
    Digest::of(
        &[
            device.to_le_bytes(),
            inode.to_le_bytes(),
            store.generation().to_le_bytes(),
        ]
        .concat(),
    )
}

fn invalid_cut() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid segment compaction cut")
}

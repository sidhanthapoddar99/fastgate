//! Decode the fixed input set, select its retained proof, and install one immutable replacement.

mod pressure;

pub(super) use pressure::under_pressure;

use super::graph::{Graph, Pass};
use super::inventory::{self, Input};
use super::{Maintained, Maintenance, transaction};
use crate::disk::ids;
use crate::segments::io_error;
use crate::sweep::Names;
use crate::{Step, Store};
use fastgate_segment::{Record, Segment, SegmentId, SegmentWriter};
use std::io::{self, BufWriter, Seek, SeekFrom, Write};

pub(super) struct Context<'a> {
    pub(super) store: &'a Store,
    pub(super) mode: Maintenance,
    pub(super) now_ms: u64,
    pub(super) seals: &'a Names,
}

pub(super) fn run(
    context: &Context<'_>,
    group: &[Input],
    limit: u64,
    out: &mut Maintained,
) -> io::Result<()> {
    run_stepped(context, group, limit, out, &mut |_| {})
}

pub(super) fn run_stepped(
    context: &Context<'_>,
    group: &[Input],
    limit: u64,
    out: &mut Maintained,
    step: &mut dyn FnMut(Step),
) -> io::Result<()> {
    let store = context.store;
    let id = SegmentId(ids::random_id()?);
    let graph = load(context, group)?;
    let passes = graph.ranked(store, context.seals, context.now_ms, context.mode)?;
    let keep_history = matches!(context.mode, Maintenance::SegmentPressure(_))
        || has_refusals(store, context.mode)?;
    let replacement = Plan {
        context,
        graph: &graph,
        keep_history,
        id,
    }
    .measure(&passes)?;
    if replacement.bytes > limit || replacement.bytes > inventory::bytes(group) {
        return Ok(());
    }
    install(context, id, group, &replacement, out, step)
}

fn install(
    context: &Context<'_>,
    id: SegmentId,
    group: &[Input],
    replacement: &Replacement<'_>,
    out: &mut Maintained,
    step: &mut dyn FnMut(Step),
) -> io::Result<()> {
    let store = context.store;
    let names = group.iter().map(|segment| segment.name.clone()).collect();
    if replacement.entries.is_empty() {
        return discard(store, id, group, names, context.mode, out);
    }
    if !context.mode.applies() {
        out.segments_removed += group.len() as u64;
        out.segments_written += 1;
        out.bytes_reclaimed += inventory::bytes(group).saturating_sub(replacement.bytes);
        return Ok(());
    }
    let before = out.segments_written;
    let fill = |file: &mut std::fs::File| {
        write(context, id, BufWriter::new(file), &replacement.entries)?;
        Ok(())
    };
    let result = transaction::commit(store, id, names, fill, context.mode, out, step);
    if out.segments_written > before {
        let anchor_bytes = group.last().map_or(0, |entry| entry.bytes);
        out.bytes_reclaimed = out
            .bytes_reclaimed
            .saturating_add(anchor_bytes)
            .saturating_sub(replacement.bytes);
    }
    result
}

fn discard(
    store: &Store,
    id: SegmentId,
    group: &[Input],
    names: Vec<String>,
    mode: Maintenance,
    out: &mut Maintained,
) -> io::Result<()> {
    if mode.applies() {
        transaction::discard(store, id, names, mode, out)?;
    } else {
        out.segments_removed += group.len() as u64;
        out.bytes_reclaimed += inventory::bytes(group);
    }
    Ok(())
}

fn load(context: &Context<'_>, group: &[Input]) -> io::Result<Graph> {
    let store = context.store;
    let mut graph = Graph::default();
    for input in group {
        context.mode.checkpoint()?;
        let file = store
            .live
            .segments
            .open_file(&input.name)?
            .ok_or(io::ErrorKind::NotFound)?;
        let segment = Segment::open(file).map_err(io_error)?;
        if segment.generation() != store.generation() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "segment from another generation",
            ));
        }
        graph.scan(store, &segment, &input.name, context.mode, context.now_ms)?;
    }
    graph.sort_candidates();
    Ok(graph)
}

fn has_refusals(store: &Store, mode: Maintenance) -> io::Result<bool> {
    // A failed run writes a refusal before its candidate and pending end. An otherwise unnamed
    // shape can be needed to derive that refused key during the mark cut.
    let names = store.live.refused.names_checked(|| mode.checkpoint())?;
    Ok(!names.is_empty())
}

struct Plan<'a, 'g> {
    context: &'a Context<'a>,
    graph: &'g Graph,
    keep_history: bool,
    id: SegmentId,
}

struct Replacement<'a> {
    entries: Vec<&'a Record>,
    bytes: u64,
}

impl<'g> Plan<'_, 'g> {
    fn measure(&self, passes: &[&'g Pass]) -> io::Result<Replacement<'g>> {
        let entries = self.graph.entries(
            self.context.store,
            passes,
            self.keep_history,
            self.context.mode,
        )?;
        let bytes = if entries.is_empty() {
            0
        } else {
            write(self.context, self.id, Measure, &entries)?
        };
        Ok(Replacement { entries, bytes })
    }
}

fn write(
    context: &Context<'_>,
    id: SegmentId,
    sink: impl Write + Seek,
    entries: &[&Record],
) -> io::Result<u64> {
    let mut writer = SegmentWriter::new(sink, id, context.store.generation()).map_err(io_error)?;
    for entry in entries {
        context.mode.checkpoint()?;
        writer
            .push(entry.kind, &entry.key, &entry.bytes)
            .map_err(io_error)?;
    }
    context.mode.checkpoint()?;
    writer
        .finish()
        .map(|segment| segment.bytes)
        .map_err(io_error)
}

struct Measure;

impl Write for Measure {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Measure {
    fn seek(&mut self, seek: SeekFrom) -> io::Result<u64> {
        match seek {
            SeekFrom::Start(offset) => Ok(offset),
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

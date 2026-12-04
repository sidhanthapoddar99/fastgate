//! Match a build-script executable to the exact compiler and linker that produced it.

use super::{Calls, Epoch, spelled, writer_open};
use fastgate_answer::{Root, Stamp};
use fastgate_observe::{Act, CargoScriptCall, CargoScripts, Kernel, Question};
use std::{io::Read, path::Path};

#[cfg(test)]
mod tests;

impl Calls<'_> {
    pub(super) fn linked_script(
        &self,
        output: &Path,
        target: &Root,
        relative: &Path,
        stamp: Stamp,
    ) -> Option<(Epoch, u64)> {
        let evidence = self.log.cargo_scripts()?;
        let (source, rename) = self.script_rename(output)?;
        let source = spelled(source);
        if source.parent()? != output.parent()?
            || source == output
            || self.has_script_alias(output, &source)
        {
            return None;
        }
        let writer = owned_call(evidence, rename)?;
        let linker = writer.linker?;
        let created = self.unique_script_create(&source, evidence, writer)?;
        let start = self.log.scratch_call_start(rename.order);
        if created.order >= start
            || !linker_wrote(evidence, &source, output, linker, created.order, start)
        {
            return None;
        }
        if stamp.links() != 1 || stamp.mode() & 0o111 == 0 || !elf(target, relative, stamp) {
            return None;
        }
        Some((Epoch(writer.epoch.order, writer.epoch.pid), rename.order))
    }

    fn script_rename(&self, output: &Path) -> Option<(&Question, &Question)> {
        let mut touches = self.on(output).filter(|call| content_touch(call));
        let rename = touches.next()?;
        if !matches!(rename.call, "rename" | "renameat")
            || !rename.flags.is_empty()
            || touches.any(|call| call.act != Act::Exec && !super::read_open(call, output))
        {
            return None;
        }
        let [source, _] = self.log.questions().windows(2).find(|pair| {
            std::ptr::eq(&pair[1], rename)
                && pair[0].order == rename.order
                && pair[0].pid == rename.pid
        })?
        else {
            return None;
        };
        Some((source, rename))
    }

    fn has_script_alias(&self, output: &Path, source: &Path) -> bool {
        self.log
            .questions()
            .iter()
            .chain(self.log.outputs())
            .any(|call| {
                let Some(Kernel::Path(path) | Kernel::Deleted(path)) = &call.kernel else {
                    return false;
                };
                (path == output || path == source) && spelled(call) != *path
            })
    }

    fn unique_script_create(
        &self,
        path: &Path,
        evidence: &CargoScripts,
        writer: CargoScriptCall,
    ) -> Option<&Question> {
        let mut writes = self.on(path).filter(|q| {
            content_touch(q)
                && (q.act == Act::Change || q.act == Act::Open && !super::read_open(q, path))
        });
        let created = writes.next()?;
        if !created.flag("O_CREAT")
            || !created.flag("O_EXCL")
            || !writer_open(created, path)
            || owned_call(evidence, created)?.linker != writer.linker
        {
            return None;
        }
        writes
            .all(|q| {
                owned_call(evidence, q).is_some_and(|call| call.linker == writer.linker)
                    && (q.call == "ftruncate"
                        || q.call == "fchmod"
                        || (q.order, q.pid) == (writer.order, writer.pid))
            })
            .then_some(created)
    }
}

fn owned_call(evidence: &CargoScripts, call: &Question) -> Option<CargoScriptCall> {
    evidence
        .calls
        .iter()
        .find(|known| known.order == call.order && known.pid == call.pid)
        .copied()
}

fn content_touch(call: &Question) -> bool {
    call.outcome.is_ok()
        && (call.act == Act::Exec
            || call.act == Act::Open && !call.flag("O_PATH")
            || call.act == Act::Change && !call.is_advisory_lock())
}

fn linker_wrote(
    evidence: &CargoScripts,
    source: &Path,
    output: &Path,
    linker: fastgate_observe::CargoScriptEpoch,
    created: u64,
    rename_start: u64,
) -> bool {
    let mut wrote = false;
    for event in &evidence.file_writes {
        if event.path == output {
            return false;
        }
        if event.path == source {
            if event.linker != Some(linker) || event.start <= created || event.order >= rename_start
            {
                return false;
            }
            wrote = true;
        }
    }
    wrote
}

fn elf(target: &Root, relative: &Path, stamp: Stamp) -> bool {
    target
        .inspect(relative, stamp, true, |mut file| {
            let mut prefix = [0; 4];
            file.read_exact(&mut prefix).is_ok() && prefix == *b"\x7fELF"
        })
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
use super::tree;
use crate::model::TempLimits;
use serde::{Deserialize, Serialize};

/// Peaks sampled while the run owned its temporary files. The kernel's shmem value includes
/// charged pages from unlinked files and other shared memory objects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TempUsage {
    pub tmpdir_peak_bytes: u64,
    pub scratch_peak_bytes: u64,
    pub shmem_peak_bytes: Option<u64>,
    pub tmpdir_limit_bytes: u64,
    pub scratch_limit_bytes: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unmeasured: Vec<Unmeasured>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Unmeasured {
    kind: Root,
    root: String,
    first_unreadable_path: String,
    charged_bytes: u64,
    charge_source: ChargeSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Root {
    Tmpdir,
    RunnerScratch,
}

impl Root {
    fn name(self) -> &'static str {
        match self {
            Self::Tmpdir => "TMPDIR",
            Self::RunnerScratch => "runner scratch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ChargeSource {
    MemoryMax,
    Lease,
}

impl ChargeSource {
    fn name(self) -> &'static str {
        match self {
            Self::MemoryMax => "cgroup MemoryMax",
            Self::Lease => "memory lease",
        }
    }
}

impl TempUsage {
    #[cfg(target_os = "linux")]
    pub(super) fn new(tmpdir_limit_bytes: u64, scratch_limit_bytes: u64) -> Self {
        Self {
            tmpdir_peak_bytes: 0,
            scratch_peak_bytes: 0,
            shmem_peak_bytes: None,
            tmpdir_limit_bytes,
            scratch_limit_bytes,
            unmeasured: Vec::new(),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn record(
        &mut self,
        kind: Root,
        sample: tree::Sample,
        charged_bytes: u64,
        charge_source: ChargeSource,
    ) -> Option<String> {
        let (peak, cap) = match kind {
            Root::Tmpdir => (&mut self.tmpdir_peak_bytes, self.tmpdir_limit_bytes),
            Root::RunnerScratch => (&mut self.scratch_peak_bytes, self.scratch_limit_bytes),
        };
        *peak = (*peak).max(sample.bytes);
        if let Some((root, path)) = sample.unreadable
            && !self.unmeasured.iter().any(|note| note.kind == kind)
        {
            self.unmeasured.push(Unmeasured {
                kind,
                root: root.to_string_lossy().into_owned(),
                first_unreadable_path: path.to_string_lossy().into_owned(),
                charged_bytes,
                charge_source,
            });
        }
        (sample.bytes > cap).then(|| {
            format!(
                "{} memory cap exceeded: sampled {} against {}",
                kind.name(),
                crate::bytes(sample.bytes),
                crate::bytes(cap)
            )
        })
    }

    pub fn has_unmeasured_root(&self) -> bool {
        !self.unmeasured.is_empty()
    }

    pub(crate) fn complete_peaks(&self) -> Option<TempLimits> {
        // Admission history needs complete usage. The receipt may contain only a lower bound.
        (!self.has_unmeasured_root()).then_some(TempLimits {
            tmpdir: self.tmpdir_peak_bytes,
            scratch: self.scratch_peak_bytes,
        })
    }

    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn from_line(rest: &str) -> Option<Self> {
        let (counts, notes) = rest
            .find(" [")
            .map_or((rest, None), |at| (&rest[..at], Some(&rest[at + 1..])));
        let values: Vec<_> = counts.split_whitespace().collect();
        let [tmp, scratch, shmem, tmp_limit, scratch_limit] = values.as_slice() else {
            return None;
        };
        Some(Self {
            tmpdir_peak_bytes: tmp.parse().ok()?,
            scratch_peak_bytes: scratch.parse().ok()?,
            shmem_peak_bytes: match *shmem {
                "-" => None,
                s => Some(s.parse().ok()?),
            },
            tmpdir_limit_bytes: tmp_limit.parse().ok()?,
            scratch_limit_bytes: scratch_limit.parse().ok()?,
            unmeasured: match notes {
                Some(json) => serde_json::from_str(json).ok()?,
                None => Vec::new(),
            },
        })
    }

    #[cfg(target_os = "linux")]
    pub(in crate::launch) fn line(&self) -> serde_json::Result<String> {
        let shmem = self
            .shmem_peak_bytes
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        let mut line = format!(
            "tmpfs {} {} {shmem} {} {}",
            self.tmpdir_peak_bytes,
            self.scratch_peak_bytes,
            self.tmpdir_limit_bytes,
            self.scratch_limit_bytes
        );
        if !self.unmeasured.is_empty() {
            line.push(' ');
            line.push_str(&serde_json::to_string(&self.unmeasured)?);
        }
        Ok(line)
    }

    pub fn summary(&self) -> String {
        use std::fmt::Write as _;
        let bytes = crate::bytes;
        let shmem = self
            .shmem_peak_bytes
            .map_or_else(|| "unmeasured".to_owned(), bytes);
        let mut text = format!(
            "tmpfs sampled peaks: TMPDIR {} of {}, runner scratch {} of {}, cgroup shmem {shmem}",
            bytes(self.tmpdir_peak_bytes),
            bytes(self.tmpdir_limit_bytes),
            bytes(self.scratch_peak_bytes),
            bytes(self.scratch_limit_bytes),
        );
        for note in &self.unmeasured {
            let _ = write!(
                text,
                "\n{} unmeasured at {:?}: could not read {:?}. Existing {} bounds the charge at {}",
                note.kind.name(),
                note.root,
                note.first_unreadable_path,
                note.charge_source.name(),
                bytes(note.charged_bytes),
            );
        }
        text
    }
}

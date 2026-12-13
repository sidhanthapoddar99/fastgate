use fastgate_schedule::model::TempLimits;
use serde::Serialize;

/// Peaks sampled while the run owned its temporary files. The kernel's shmem value includes
/// charged pages from unlinked files and other shared memory objects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TempUsage {
    pub tmpdir_peak_bytes: u64,
    pub scratch_peak_bytes: u64,
    pub shmem_peak_bytes: Option<u64>,
    pub tmpdir_limit_bytes: u64,
    pub scratch_limit_bytes: u64,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy)]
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

impl TempUsage {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn new(tmpdir_limit_bytes: u64, scratch_limit_bytes: u64) -> Self {
        Self {
            tmpdir_peak_bytes: 0,
            scratch_peak_bytes: 0,
            shmem_peak_bytes: None,
            tmpdir_limit_bytes,
            scratch_limit_bytes,
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn record(&mut self, kind: Root, bytes: u64) -> Option<String> {
        let (peak, cap) = match kind {
            Root::Tmpdir => (&mut self.tmpdir_peak_bytes, self.tmpdir_limit_bytes),
            Root::RunnerScratch => (&mut self.scratch_peak_bytes, self.scratch_limit_bytes),
        };
        *peak = (*peak).max(bytes);
        (bytes > cap).then(|| {
            format!(
                "{} memory cap exceeded: sampled {} against {}",
                kind.name(),
                fastgate_base::format::bytes(bytes),
                fastgate_base::format::bytes(cap)
            )
        })
    }

    pub(crate) fn peaks(&self) -> TempLimits {
        TempLimits {
            tmpdir: self.tmpdir_peak_bytes,
            scratch: self.scratch_peak_bytes,
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn from_line(rest: &str) -> Option<Self> {
        let values: Vec<_> = rest.split_whitespace().collect();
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
        })
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn line(&self) -> String {
        let shmem = self
            .shmem_peak_bytes
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        format!(
            "tmpfs {} {} {shmem} {} {}",
            self.tmpdir_peak_bytes,
            self.scratch_peak_bytes,
            self.tmpdir_limit_bytes,
            self.scratch_limit_bytes,
        )
    }

    pub fn summary(&self) -> String {
        let bytes = fastgate_base::format::bytes;
        let shmem = self
            .shmem_peak_bytes
            .map_or_else(|| "unmeasured".to_owned(), bytes);
        format!(
            "tmpfs sampled peaks: TMPDIR {} of {}, runner scratch {} of {}, cgroup shmem {shmem}",
            bytes(self.tmpdir_peak_bytes),
            bytes(self.tmpdir_limit_bytes),
            bytes(self.scratch_peak_bytes),
            bytes(self.scratch_limit_bytes),
        )
    }
}

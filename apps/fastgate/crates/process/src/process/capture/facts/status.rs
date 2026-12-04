//! The explicitly classified fields of Linux process status.

use super::{bounded, invalid};
use std::{collections::BTreeMap, io, path::Path};

pub(super) type Bound = BTreeMap<String, String>;

pub(super) struct Snapshot {
    pub(super) bound: Bound,
    pub(super) tracer: u32,
}

impl Snapshot {
    pub(super) fn read(task: &Path) -> io::Result<Self> {
        Self::parse(&bounded(&task.join("status"), 8192)?)
    }

    pub(super) fn parse(text: &str) -> io::Result<Self> {
        let mut bound = BTreeMap::new();
        let mut tracer = None;
        for line in text.lines() {
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| invalid("invalid process status line"))?;
            if name == "TracerPid" {
                tracer = value.trim().parse().ok();
            } else if let Some(value) = projection(name, value)?
                && bound.insert(name.to_owned(), value).is_some()
            {
                return Err(invalid("duplicate process status launch field"));
            }
        }
        Ok(Self {
            bound,
            tracer: tracer.ok_or_else(|| invalid("missing process tracer identity"))?,
        })
    }

    pub(super) fn verify_recorded(&self) -> io::Result<(u32, u32)> {
        self.require("NoNewPrivs", "1")?;
        self.require("Seccomp", "2")?;
        self.require("Seccomp_filters", "1")?;
        for name in ["CapPrm", "CapEff", "CapAmb"] {
            self.require(name, "0000000000000000")?;
        }
        for name in ["Umask", "Groups", "CapInh", "CapBnd", "SigBlk", "SigIgn"] {
            self.field(name)?;
        }
        Ok((self.equal_ids("Uid")?, self.equal_ids("Gid")?))
    }

    fn equal_ids(&self, name: &str) -> io::Result<u32> {
        let values: Vec<_> = self.field(name)?.split_ascii_whitespace().collect();
        let [first, rest @ ..] = values.as_slice() else {
            return Err(invalid("the traced helper has no numeric credentials"));
        };
        if rest.len() != 3 || rest.iter().any(|value| value != first) {
            return Err(invalid(
                "the traced helper's numeric credentials can change on exec",
            ));
        }
        first
            .parse()
            .map_err(|_| invalid("the traced helper's numeric credentials are invalid"))
    }

    pub(super) fn verify_unfiltered(&self) -> io::Result<()> {
        self.require("Seccomp", "0")?;
        self.require("Seccomp_filters", "0")
    }

    /// Predict the fixed security transition of the closed recorder. Publication compares
    /// this projection to the state of the independently sampled, stopped helper.
    pub(super) fn expected_recorded(mut self, caught_signals: u64) -> io::Result<Self> {
        self.verify_unfiltered()?;
        if caught_signals != 0 {
            // A caught disposition resets on exec, while other ignored dispositions survive.
            let ignored = u64::from_str_radix(self.field("SigIgn")?, 16)
                .map_err(|_| invalid("invalid ignored signal mask"))?;
            self.bound.insert(
                "SigIgn".into(),
                format!("{:016x}", ignored & !caught_signals),
            );
        }
        for (name, value) in [
            ("NoNewPrivs", "1"),
            ("Seccomp", "2"),
            ("Seccomp_filters", "1"),
        ] {
            if self.bound.insert(name.into(), value.into()).is_none() {
                return Err(invalid("the worker lacks a recorder security field"));
            }
        }
        self.verify_recorded()?;
        Ok(self)
    }

    fn require(&self, name: &str, wanted: &str) -> io::Result<()> {
        if self.field(name)? == wanted {
            Ok(())
        } else {
            Err(invalid(&format!("unproved recorded launch field {name}")))
        }
    }

    fn field(&self, name: &str) -> io::Result<&str> {
        self.bound
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| invalid(&format!("missing recorded launch field {name}")))
    }
}

fn projection(name: &str, value: &str) -> io::Result<Option<String>> {
    Ok(match name {
        "Umask"
        | "Uid"
        | "Gid"
        | "Groups"
        | "CapInh"
        | "CapPrm"
        | "CapEff"
        | "CapBnd"
        | "CapAmb"
        | "NoNewPrivs"
        | "Seccomp"
        | "Seccomp_filters"
        | "THP_enabled"
        | "untag_mask"
        | "Speculation_Store_Bypass"
        | "SpeculationIndirectBranch"
        | "SigBlk"
        | "x86_Thread_features"
        | "x86_Thread_features_locked"
        | "Kthread" => Some(value.split_ascii_whitespace().collect::<Vec<_>>().join(" ")),
        // Rust's exec resets SIGPIPE to the default. Other ignored dispositions survive exec.
        "SigIgn" => {
            let ignored = u64::from_str_radix(value.trim(), 16)
                .map_err(|_| invalid("invalid ignored signal mask"))?;
            Some(format!("{:016x}", ignored & !(1 << (libc::SIGPIPE - 1))))
        }
        // The IDs vary on each run, but namespace depth can vary by launcher.
        "NStgid" | "NSpid" | "NSpgid" | "NSsid" => Some(namespace_depth(value)?),
        // The tool's image/name is bound by exec, and the remaining fields are process activity.
        "Name"
        | "State"
        | "Tgid"
        | "Pid"
        | "PPid"
        | "FDSize"
        | "VmPeak"
        | "VmSize"
        | "VmLck"
        | "VmPin"
        | "VmHWM"
        | "VmRSS"
        | "RssAnon"
        | "RssFile"
        | "RssShmem"
        | "VmData"
        | "VmStk"
        | "VmExe"
        | "VmLib"
        | "VmPTE"
        | "VmSwap"
        | "HugetlbPages"
        | "CoreDumping"
        | "Threads"
        | "SigQ"
        | "SigPnd"
        | "ShdPnd"
        | "SigCgt"
        | "voluntary_ctxt_switches"
        | "nonvoluntary_ctxt_switches" => None,
        "Ngid" | "Cpus_allowed" | "Cpus_allowed_list" | "Mems_allowed" | "Mems_allowed_list" => {
            None
        }
        _ => {
            return Err(invalid(&format!(
                "unclassified process status field {name}"
            )));
        }
    })
}

fn namespace_depth(value: &str) -> io::Result<String> {
    let mut depth = 0;
    for id in value.split_ascii_whitespace() {
        id.parse::<u32>()
            .map_err(|_| invalid("invalid process namespace ID"))?;
        depth += 1;
    }
    if depth == 0 {
        return Err(invalid("missing process namespace ID"));
    }
    Ok(depth.to_string())
}

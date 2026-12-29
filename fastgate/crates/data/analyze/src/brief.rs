//! Shared short form for the CLI and Improve. The full evidence stays in the JSON message.

use crate::{MissAdvice, RebuildAdvice, WriteAdvice};
use fastgate_analytics::outcome::FAILED;
use fastgate_base::format::{bytes, duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheAmount {
    Written(u64),
    Output(u64),
    Check(u64),
}

impl CacheAmount {
    pub fn label(self) -> String {
        match self {
            Self::Written(n) | Self::Output(n) => bytes(n),
            Self::Check(ms) => duration(ms),
        }
    }
}

pub struct CacheBrief {
    pub amount: CacheAmount,
    pub title: String,
    pub action: String,
}

impl WriteAdvice {
    pub fn brief(&self) -> CacheBrief {
        let (color, action) = if self.outcome == FAILED {
            ("red", "Check for repeated failure dumps.")
        } else {
            ("green", "Check for repeated fixture copies or traces.")
        };
        let title = format!(
            "{}  {}: {color} runs wrote {} (median)",
            self.code,
            self.target,
            bytes(self.median_bytes)
        );
        let (amount, action) = if self.potential_bytes == 0 {
            let total = bytes(self.written_bytes);
            (
                CacheAmount::Written(self.written_bytes),
                format!("{action} {} runs wrote {total} in all.", self.measured),
            )
        } else {
            let basis = if self.pass_median_bytes.is_some() {
                "green median"
            } else {
                "lightest positive pass"
            };
            let limit = bytes(self.potential_bytes);
            let base = bytes(self.baseline_bytes);
            (
                CacheAmount::Output(self.potential_bytes),
                format!("{action} Matching the {base} {basis} could save at most {limit}."),
            )
        };
        CacheBrief {
            amount,
            title,
            action,
        }
    }
}

impl RebuildAdvice {
    pub fn brief(&self) -> CacheBrief {
        let n = self.programs.len();
        let noun = if n == 1 { "program" } else { "programs" };
        CacheBrief {
            amount: CacheAmount::Output(self.ceiling_bytes),
            title: format!(
                "{}  {}: {} edits rebuilt the same {n} test {noun}",
                self.code, self.package, self.edits
            ),
            action: format!(
                "Move independent cases to a package that does not depend on {}. At most {} per edit on average.",
                self.package,
                bytes(self.average_bytes)
            ),
        }
    }
}

impl MissAdvice {
    pub fn brief(&self) -> CacheBrief {
        let input = self.first_name.as_deref().unwrap_or(&self.input);
        CacheBrief {
            amount: CacheAmount::Check(self.check_ms),
            title: format!(
                "{}  {}: {} misses after {input} changed",
                self.code, self.target, self.misses
            ),
            action: format!(
                "{} At most {} of check time.",
                action(&self.input),
                duration(self.check_ms)
            ),
        }
    }
}

pub(crate) fn action(input: &str) -> &'static str {
    match input {
        "environment" => "Check which shell or task launcher sets it each run.",
        "tools" => "Check which setup step installs or selects the tools on each run.",
        "toolchain" => "Check the version manager and the toolchain selected in each checkout.",
        _ => "Check the project settings and any overrides supplied by the launcher.",
    }
}

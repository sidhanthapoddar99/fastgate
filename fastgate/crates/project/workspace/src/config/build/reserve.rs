//! `[reserve]` parsed into plain values: the shares of the machine it keeps free and how long a run
//! may wait. The queue takes these values and never reads config itself.

mod admission;
pub use admission::AdmissionReserve;

use crate::config::global::Reserve;
use fastgate_base::amount::{self, Amount, DiskFloor, Unit};
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::time::Duration;

/// `[reserve]`, parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReserveLimits {
    pub cpu: Amount,
    pub memory: Option<Amount>,
    pub memory_floor: Amount,
    pub disk_floor: DiskFloor,
    pub starve_after: Duration,
}

/// Effective values and their origins, before percentages are applied.
#[derive(serde::Serialize)]
pub struct Settings<'a> {
    pub cpu: &'a str,
    pub memory: Option<&'a str>,
    pub memory_floor: &'a str,
    pub source: String,
}

impl Reserve {
    pub fn settings(&self) -> Settings<'_> {
        self.settings_for(fastgate_base::starter::in_ci())
    }

    fn settings_for(&self, ci: bool) -> Settings<'_> {
        use crate::config::Source;
        let origin = |source: &Source| match source {
            Source::Default if ci => "CI",
            Source::Default => "default",
            Source::File { .. } => "settings file",
            Source::Flag { .. } => "command line",
            Source::Env { .. } => "environment",
        };
        let ci_cpu = ci && matches!(self.cpu.source, Source::Default);
        let cpu = origin(&self.cpu.source);
        let memory = origin(self.memory.as_ref().map_or(&Source::Default, |v| &v.source));
        Settings {
            cpu: if ci_cpu { "0%" } else { &self.cpu.value },
            memory: self
                .memory
                .as_ref()
                .map(|v| v.value.as_str())
                .or(ci.then_some("0%")),
            memory_floor: &self.memory_floor.value,
            source: if ci_cpu && self.memory.is_none() {
                "CI: nothing kept free".into()
            } else {
                format!("CPU from {cpu}, memory from {memory}")
            },
        }
    }

    /// The parsed values. The config loader has already checked every form, so a parse failure
    /// here means a caller built a `Reserve` by hand, and it is an error, never a default.
    pub fn limits(&self) -> fastgate_diag::Result<ReserveLimits> {
        self.limits_for(fastgate_base::starter::in_ci())
    }

    /// [`Self::limits`] on a machine that is a CI server, or is none.
    pub fn limits_for(&self, ci: bool) -> fastgate_diag::Result<ReserveLimits> {
        let settings = self.settings_for(ci);
        let parse = |text: &str, unit, key: &str| {
            amount::parse(text, unit).map_err(|why| bad(key, text, &why))
        };
        let starve = &self.starve_after.value;
        Ok(ReserveLimits {
            cpu: parse(settings.cpu, Unit::Threads, "reserve.cpu")?,
            memory: settings
                .memory
                .map(|setting| parse(setting, Unit::Memory, "reserve.memory"))
                .transpose()?,
            memory_floor: parse(
                &self.memory_floor.value,
                Unit::Memory,
                "reserve.memory-floor",
            )?,
            disk_floor: self
                .disk_floor
                .as_ref()
                .map(|setting| parse(&setting.value, Unit::Memory, "reserve.disk-floor"))
                .transpose()?
                .map_or(DiskFloor::NORMAL, DiskFloor::from),
            starve_after: fastgate_base::duration::parse(starve)
                .map_err(|why| bad("reserve.starve-after", starve, &why))?,
        })
    }
}

fn bad(key: &str, text: &str, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::BAD_AMOUNT,
        format!("`{key}`: `{text}` is not valid: {why}"),
    )
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::de::Sourced;

    #[test]
    fn the_defaults_parse() {
        let limits = Reserve::default()
            .limits_for(false)
            .expect("defaults parse");
        assert_eq!(
            limits,
            ReserveLimits {
                cpu: Amount::Percent(25),
                memory: None,
                memory_floor: Amount::Count(3 << 29),
                disk_floor: DiskFloor::NORMAL,
                starve_after: Duration::from_secs(600),
            }
        );
    }

    #[test]
    fn a_configured_twenty_percent_or_zero_remains_explicit() {
        let dir = tempfile::tempdir().unwrap();
        for (value, expected) in [("20%", Amount::Percent(20)), ("0GiB", Amount::Count(0))] {
            let text = format!("reserve: {{ memory: {value} }}\n");
            std::fs::write(dir.path().join("fastgate.yaml"), text).unwrap();
            let loaded = crate::config::load_global(dir.path()).unwrap();
            let limits = loaded.global.reserve.limits().unwrap();
            assert_eq!(limits.memory, Some(expected));
            assert_eq!(limits.memory_floor, Amount::Count(3 << 29));
        }
    }

    /// Who writes the normal share of 5% gets all of it, also on a large disk.
    #[test]
    fn a_disk_floor_that_is_set_counts_as_written() {
        const TIB: u64 = 1 << 40;
        let dir = tempfile::tempdir().unwrap();
        for (reserve, floor) in [
            ("{}", 40 << 30),
            ("{ disk-floor: 5% }", (2 * TIB).div_ceil(20)),
            ("{ disk-floor: 60GiB }", 60 << 30),
            ("{ disk-floor: 0KiB }", 0),
        ] {
            let text = format!("reserve: {reserve}\n");
            std::fs::write(dir.path().join("fastgate.yaml"), text).unwrap();
            let loaded = crate::config::load_global(dir.path()).unwrap();
            let limits = loaded.global.reserve.limits().unwrap();
            assert_eq!(limits.disk_floor.of(2 * TIB), floor, "{reserve}");
        }
    }

    #[test]
    fn the_two_rules_for_a_busy_machine_are_words_and_unset_means_as_before() {
        use crate::config::global::{IdleCores, RunPriority};
        let dir = tempfile::tempdir().unwrap();
        let read = |text: &str| {
            let text = format!("reserve: {{ {text} }}\n");
            std::fs::write(dir.path().join("fastgate.yaml"), text).unwrap();
            crate::config::load_global(dir.path()).map(|loaded| {
                let reserve = loaded.global.reserve;
                (reserve.idle_cores.value, reserve.priority.value)
            })
        };
        let unset = (IdleCores::Keep, RunPriority::Normal);
        assert_eq!(read("cpu: 25%").unwrap(), unset);
        assert_eq!(
            read("idle-cores: lend, priority: low").unwrap(),
            (IdleCores::Lend, RunPriority::Low)
        );
        for wrong in ["idle-cores: all", "idle-cores: true", "priority: 10"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_hand_built_bad_value_is_an_error() {
        let mut r = Reserve::default();
        r.memory_floor.value = "lots".into();
        let d = r.limits().expect_err("bad");
        assert_eq!(d.code.id, code::BAD_AMOUNT.id);
        assert_eq!(
            d.cause,
            "`reserve.memory-floor`: `lots` is not valid: write a number and a unit, `KiB`, \
             `MiB`, `GiB` or `TiB`, such as `16GiB`"
        );
        let r = Reserve {
            memory: Some(Sourced::default_value("101%".into())),
            ..Reserve::default()
        };
        assert_eq!(r.limits().expect_err("bad").code.id, code::BAD_AMOUNT.id);
    }
}

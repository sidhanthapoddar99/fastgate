//! The live memory and PSI readings the queue uses for admission and to choose memory retirements.

use crate::machine::{self, parse};
use std::path::PathBuf;

/// What a run's starter watches while the run's command runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    /// The available memory below which the run is retired, in bytes.
    pub floor: u64,
    /// Where available memory is read: `/proc/meminfo`, or a file of its format a test writes.
    pub meminfo: PathBuf,
}

pub(crate) struct Reading {
    pub(crate) available: u64,
    pub(crate) full10: Option<f64>,
}

impl Reading {
    pub(crate) fn breach(&self, floor: u64) -> Option<String> {
        (self.available < floor).then(|| {
            let pressure = self
                .full10
                .map_or_else(String::new, |p| format!(" (memory PSI full avg10 {p:.2}%)"));
            format!(
                "available memory fell to {}, below the floor of {}{pressure}",
                crate::bytes(self.available),
                crate::bytes(floor)
            )
        })
    }
}

impl Watch {
    pub(crate) fn for_lease(lease: &crate::model::Lease) -> Self {
        Self {
            floor: lease.kept.map_or(0, |kept| kept.floor),
            meminfo: machine::MEMINFO.into(),
        }
    }

    pub(crate) fn available(&self) -> Result<u64, String> {
        let file = self.meminfo.display();
        let text = crate::bounded_io::text(&self.meminfo)
            .map_err(|e| format!("available memory could not be read from {file}: {e}"))?;
        parse::meminfo(&text, "MemAvailable").ok_or_else(|| {
            format!("available memory could not be read: {file} has no `MemAvailable`")
        })
    }

    pub(crate) fn sample(&self) -> Result<Reading, String> {
        let available = self.available()?;
        let full10 = machine::memory_pressure().map_err(|d| d.cause)?;
        Ok(Reading { available, full10 })
    }

    #[cfg(test)]
    pub(crate) fn breached(&self) -> Option<String> {
        match self.sample() {
            Ok(reading) => reading.breach(self.floor),
            Err(why) => Some(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_floor_is_breached_below_it_and_when_unreadable() {
        let dir = tempfile::tempdir().expect("temp");
        let meminfo = dir.path().join("meminfo");
        let watch = Watch {
            floor: 2 << 30,
            meminfo: meminfo.clone(),
        };
        assert!(
            watch
                .breached()
                .expect("no file")
                .contains("could not be read")
        );
        std::fs::write(&meminfo, "MemTotal: 8388608 kB\n").expect("write");
        assert!(watch.breached().expect("no field").contains("MemAvailable"));
        std::fs::write(&meminfo, "MemAvailable: 4194304 kB\n").expect("write");
        assert_eq!(watch.breached(), None, "4 GiB is above the floor");
        std::fs::write(&meminfo, "MemAvailable: 1048576 kB\n").expect("write");
        assert!(watch.breached().expect("below").contains("below the floor"));
    }
}

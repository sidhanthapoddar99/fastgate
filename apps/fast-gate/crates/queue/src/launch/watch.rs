//! The floor while a run works. No new run starts while available memory is below the floor, and a
//! running one is retired when it falls below, or cannot be read, so the machine never runs out of
//! memory under work fast-gate started.

use crate::machine::parse;
use std::path::PathBuf;

/// What a run's starter watches while the run's command runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    /// The available memory below which the run is retired, in bytes.
    pub floor: u64,
    /// Where available memory is read: `/proc/meminfo`, or a file of its format a test writes.
    pub meminfo: PathBuf,
}

impl Watch {
    /// Why the run must stop now, or `None` while the floor holds.
    pub fn breached(&self) -> Option<String> {
        let file = self.meminfo.display();
        let text = match std::fs::read_to_string(&self.meminfo) {
            Ok(text) => text,
            Err(e) => {
                return Some(format!(
                    "available memory could not be read from {file}: {e}"
                ));
            }
        };
        match parse::meminfo(&text, "MemAvailable") {
            None => Some(format!(
                "available memory could not be read: {file} has no `MemAvailable`"
            )),
            Some(a) if a < self.floor => Some(format!(
                "available memory fell to {}, below the floor of {}",
                crate::bytes(a),
                crate::bytes(self.floor)
            )),
            Some(_) => None,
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

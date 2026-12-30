//! A view reads only kept checks. It never opens a checkout to run the check itself.

use crate::{CheckedKeys, Part, SecretChecks, Shared};
use fastgate_secrets::kept;
use fastgate_store::{Home, Located, Source};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Reader(Option<(Instant, Part<Shared<SecretChecks>>)>);

impl Reader {
    pub(super) fn get(
        &mut self,
        home: &Result<PathBuf, String>,
        now: Instant,
        at_ms: u64,
    ) -> Part<Shared<SecretChecks>> {
        if let Some((at, part)) = &self.0
            && now.saturating_duration_since(*at) < EVERY
        {
            return part.clone();
        }
        let part = Part::from_result(read(home, at_ms)).map(Shared::from);
        self.0 = Some((now, part.clone()));
        part
    }
}

fn read(home: &Result<PathBuf, String>, at_ms: u64) -> Result<SecretChecks, String> {
    let located = Located {
        path: home.clone()?,
        source: Source::Default,
    };
    let checks = match Home::existing(&located).map_err(|fault| fault.cause.clone())? {
        Some(home) => kept::read(&home)?,
        None => Vec::new(),
    };
    Ok(SecretChecks {
        checkouts: checks.into_iter().map(CheckedKeys::from).collect(),
        read_at_ms: at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::Area;

    #[test]
    fn the_view_shares_a_read_and_reports_an_unreadable_entry_on_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::fixture(dir.path().join("home"));
        let path = Ok(home.root().to_owned());
        let mut reader = Reader::default();
        let now = Instant::now();
        let first = reader.get(&path, now, 1);
        assert!(first.read().unwrap().checkouts.is_empty());
        std::fs::write(home.path(Area::Secrets), "not a folder").unwrap();
        assert_eq!(reader.get(&path, now, 2), first);
        let again = reader.get(&path, now + EVERY, 3);
        assert!(matches!(again, Part::Unknown { .. }));
    }
}

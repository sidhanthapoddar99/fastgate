//! Which projects lie only in folders for temporary files, read again after the store changed.

use crate::stored::stamp;
use crate::{Part, TemporaryProjects};
use fastgate_analytics::store::StoreStamp;
use fastgate_store::{Home, Located, Source};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often a view looks whether the store changed. The read adds up every project's runs and
/// looks at the folder of each checkout.
const LOOK: Duration = Duration::from_secs(10);
/// How long an answer holds when nothing was stored: a checkout can go, and a project comes with
/// its first folder in the home, before its first run ends.
const HOLDS: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(super) struct Reader(Option<Kept>);

struct Kept {
    looked: Instant,
    read: Instant,
    stamp: Option<StoreStamp>,
    part: Part<TemporaryProjects>,
}

impl Reader {
    pub(super) fn get(
        &mut self,
        home: &Result<PathBuf, String>,
        now: Instant,
        at_ms: u64,
    ) -> Part<TemporaryProjects> {
        let stamp = home.as_deref().ok().and_then(stamp);
        if let Some(kept) = &mut self.0 {
            let since = |then| now.saturating_duration_since(then);
            let same = kept.stamp.is_some() && kept.stamp == stamp;
            if since(kept.looked) < LOOK || (same && since(kept.read) < HOLDS) {
                if since(kept.looked) >= LOOK {
                    kept.looked = now;
                }
                return kept.part.clone();
            }
        }
        let part = read(home, at_ms).unwrap_or_else(|why| Part::Unknown { why });
        self.0 = Some(Kept {
            looked: now,
            read: now,
            stamp,
            part: part.clone(),
        });
        part
    }
}

#[cfg(all(test, unix))]
mod tests;

fn read(home: &Result<PathBuf, String>, at_ms: u64) -> Result<Part<TemporaryProjects>, String> {
    let located = Located {
        path: home.clone()?,
        source: Source::Default,
    };
    let home = Home::existing(&located).map_err(|fault| fault.cause.clone())?;
    let Some(home) = home else {
        return Ok(Part::None {
            why: "fastgate keeps nothing of any project yet".into(),
        });
    };
    let projects = fastgate_projects::temporary(&home).map_err(|fault| fault.cause.clone())?;
    Ok(Part::Read(TemporaryProjects {
        projects: projects.into_iter().collect(),
        read_at_ms: at_ms,
    }))
}

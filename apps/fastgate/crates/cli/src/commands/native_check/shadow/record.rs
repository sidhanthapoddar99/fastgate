//! A shape observation and its cost. A complete shape does not establish a reusable verdict.

use fastgate_lint::UnitRecord;
use fastgate_run::process::redact::Redactor;
use fastgate_tree::Label;
use fastgate_walk::{Certified, Refusal, Roots, Walked};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub(super) struct Record<'a> {
    format: u32,
    unit: &'a str,
    keyable: bool,
    refusal: Option<String>,
    shape_digest: Option<String>,
    label_count: Option<usize>,
    label_digests: Vec<String>,
    /// The unit and its completed shadow analysis, before publication.
    elapsed_ms: f64,
    /// Known observation overhead. Additional time inside traced children requires a plain baseline.
    added_ms: f64,
}

impl<'a> Record<'a> {
    pub(super) fn of(
        unit: &'a str,
        shape: Result<&Walked, String>,
        started: Instant,
        analysis: Instant,
        finalize: Duration,
        redactor: &Redactor,
    ) -> Self {
        let (shape_digest, label_count, label_digests, refusal) = match shape {
            Ok(walked) => {
                let shape = walked.shape();
                (
                    Some(shape.digest().hex()),
                    Some(shape.label_count()),
                    shape
                        .labels()
                        .map(|id| label_digest(&shape.label(id)))
                        .collect(),
                    None,
                )
            }
            Err(why) => (None, None, Vec::new(), Some(redactor.apply(&why))),
        };
        Self {
            format: 1,
            unit,
            keyable: refusal.is_none(),
            refusal,
            shape_digest,
            label_count,
            label_digests,
            elapsed_ms: millis(started.elapsed()),
            added_ms: millis(finalize + analysis.elapsed()),
        }
    }
}

pub(super) fn walk(captured: UnitRecord, roots: &Roots) -> Result<Result<Walked, Refusal>, String> {
    let mut logs = Vec::new();
    for (part, record) in [("version probe", captured.probe), ("check", captured.check)] {
        match record.log {
            fastgate_lint::Log::Recorded(log) => logs.push(log),
            other => return Err(format!("{part}: {}", other.note())),
        }
    }
    Ok(fastgate_walk::walk(&logs, roots, Certified::default()))
}

pub(super) fn roots(checkout: &Path) -> Result<Roots, Refusal> {
    let roots = Roots::new(checkout)?;
    if let Some(home) =
        std::env::home_dir().filter(|home| home != checkout && home != Path::new("/"))
    {
        roots.with_home(&home)
    } else {
        Ok(roots)
    }
}

fn label_digest(label: &Label) -> String {
    let class = label.root().class();
    let path = label.path();
    let mut hash = Sha256::new();
    for field in [class.as_bytes(), path.as_slice()] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        hex.push(char::from(HEX[usize::from(byte >> 4)]));
        hex.push(char::from(HEX[usize::from(byte & 15)]));
    }
    hex
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

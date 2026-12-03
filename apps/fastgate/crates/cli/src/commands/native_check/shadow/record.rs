//! A shape observation and its cost. A complete shape does not establish a reusable verdict.

use super::fifo::FifoProof;
use fastgate_lint::{Log, UnitRecord};
use fastgate_run::process::redact::Redactor;
use fastgate_tree::{Label, Recipe};
use fastgate_walk::{Certified, Roots, Walked};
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
    launch_facts_digest: Option<String>,
    /// The unit and its completed shadow analysis, before publication.
    elapsed_ms: f64,
    /// Known observation overhead. Additional time inside traced children requires a plain baseline.
    added_ms: f64,
}

impl<'a> Record<'a> {
    pub(super) fn of(
        unit: &'a str,
        root: &Path,
        captured: Option<UnitRecord>,
        started: Instant,
        fresh: bool,
        proof: FifoProof,
        redactor: &Redactor,
    ) -> Self {
        let analysis = Instant::now();
        let finalize = captured.as_ref().map_or(Duration::ZERO, |capture| {
            capture.probe.cost.finish + capture.check.cost.finish
        });
        let launch_facts_digest = captured.as_ref().and_then(launch_digest);
        let shape = if fresh {
            shape(root, captured)
        } else {
            Err("the existing native cache supplied the verdict".into())
        };
        let (shape_digest, label_count, label_digests, walk_refusal) = match shape {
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
        let refusal = walk_refusal.or_else(|| {
            let why = match proof {
                FifoProof::Opened => "the native unit opened a FIFO",
                FifoProof::Unproven => "the recorded opens could not exclude a FIFO",
                FifoProof::Clear if launch_facts_digest.is_none() => {
                    "the recorded launch facts could not be verified"
                }
                FifoProof::Clear => return None,
            };
            Some(why.to_owned())
        });
        Self {
            format: 1,
            unit,
            keyable: refusal.is_none(),
            refusal,
            shape_digest,
            label_count,
            label_digests,
            launch_facts_digest,
            elapsed_ms: millis(started.elapsed()),
            added_ms: millis(finalize + analysis.elapsed()),
        }
    }
}

fn launch_digest(unit: &UnitRecord) -> Option<String> {
    let mut recipe = Recipe::new();
    unit.probe
        .log
        .recorded()?
        .bind_launch_recipe(&mut recipe, "version-launches")
        .ok()?;
    unit.check
        .log
        .recorded()?
        .bind_launch_recipe(&mut recipe, "check-launches")
        .ok()?;
    Some(recipe.weak().hex())
}

fn shape(root: &Path, captured: Option<UnitRecord>) -> Result<Walked, String> {
    let captured = captured.ok_or("the native unit started no recorded child")?;
    let mut logs = Vec::new();
    for (part, record) in [("version probe", captured.probe), ("check", captured.check)] {
        match record.log {
            Log::Recorded(log) => logs.push(log),
            other => return Err(format!("{part}: {}", other.note())),
        }
    }
    let roots = roots(root).map_err(|why| why.to_string())?;
    fastgate_walk::walk(&logs, &roots, Certified::default()).map_err(|why| why.to_string())
}

fn roots(checkout: &Path) -> Result<Roots, fastgate_walk::Refusal> {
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

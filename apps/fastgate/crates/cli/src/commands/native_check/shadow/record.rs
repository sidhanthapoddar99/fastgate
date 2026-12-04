//! A shape observation and its cost. A complete shape does not establish a reusable verdict.

use super::super::fifo::{self, FifoProof};
use fastgate_home::{Home, ProjectId};
use fastgate_lint::{Ctx, Log, Tool, Unit, UnitRecord, run::clippy_target_dir};
use fastgate_observe::CargoMountView;
use fastgate_run::process::redact::Redactor;
use fastgate_tree::{Label, Recipe, Root};
use fastgate_walk::{CargoScratch, Certified, Refusal, Roots, Walked};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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
        shape: Result<&Walked, String>,
        started: Instant,
        analysis: Instant,
        finalize: Duration,
        evidence: Proof,
        redactor: &Redactor,
    ) -> Self {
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
        let refusal = walk_refusal.or_else(|| evidence.refusal().map(|why| redactor.apply(why)));
        Self {
            format: 1,
            unit,
            keyable: refusal.is_none(),
            refusal,
            shape_digest,
            label_count,
            label_digests,
            launch_facts_digest: evidence.launch_facts_digest,
            elapsed_ms: millis(started.elapsed()),
            added_ms: millis(finalize + analysis.elapsed()),
        }
    }
}

pub(super) struct Proof {
    pub(super) fifo: FifoProof,
    fifo_why: Option<String>,
    launch_facts_digest: Option<String>,
}

impl Proof {
    pub(super) fn measure(
        captured: Option<&UnitRecord>,
        ctx: Ctx<'_>,
        cargo_target: Option<&Path>,
    ) -> Self {
        let (fifo, why) = fifo::verify(captured, ctx.control.receipts, ctx.root, cargo_target);
        Self {
            fifo,
            fifo_why: why
                .map(|why| format!("the recorded opens could not exclude a FIFO at {why}")),
            launch_facts_digest: captured.and_then(launch_digest),
        }
    }

    pub(super) fn refusal(&self) -> Option<&str> {
        match self.fifo {
            FifoProof::Opened => Some("the native unit opened a FIFO"),
            FifoProof::Unproven => Some(
                self.fifo_why
                    .as_deref()
                    .unwrap_or("the recorded opens could not exclude a FIFO"),
            ),
            FifoProof::Clear if self.launch_facts_digest.is_none() => {
                Some("the recorded launch facts could not be verified")
            }
            FifoProof::Clear => None,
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

pub(super) fn walk(
    captured: UnitRecord,
    roots: &Roots,
    threads: usize,
    portable_cargo: bool,
) -> Result<Result<Walked, Refusal>, String> {
    let mut logs = Vec::new();
    for (part, record) in [("version probe", captured.probe), ("check", captured.check)] {
        match record.log {
            Log::Recorded(log) => logs.push(if portable_cargo {
                *log
            } else {
                log.with_cold_cargo_mount(None)
            }),
            other => return Err(format!("{part}: {}", other.note())),
        }
    }
    // A reused Cargo file needs separate evidence of its producing inputs. Only outputs
    // proved to have been created by this run can be dropped from a cold Clippy proof.
    let artifacts = BTreeMap::new();
    let cargo = roots.has_artifacts().then_some(CargoScratch {
        workspace: roots.checkout(),
        artifacts: &artifacts,
    });
    Ok(
        fastgate_walk::walk_native(&logs, roots, Certified::default(), cargo, threads).map(
            |mut walked| {
                if portable_cargo && !walked.cold_cargo_root() {
                    walked.require_checkout();
                }
                walked
            },
        ),
    )
}

pub(in crate::commands::native_check) fn roots(checkout: &Path) -> Result<Roots, Refusal> {
    let roots = Roots::new(checkout)?;
    if let Some(home) =
        std::env::home_dir().filter(|home| home != checkout && home != Path::new("/"))
    {
        roots.with_home(&home)
    } else {
        Ok(roots)
    }
}

pub(in crate::commands::native_check) fn cargo_roots(
    roots: &Roots,
    home: &Home,
    project: &ProjectId,
    unit: &Unit,
) -> Result<Roots, Refusal> {
    if unit.tool != Tool::Clippy {
        return Ok(roots.clone());
    }
    place_cargo(
        roots,
        &clippy_target_dir(home, project, &unit.cwd(roots.checkout())),
    )
}

/// A proven vacancy can validate a cold pass whose shape asks nothing under the artifact root.
pub(in crate::commands::native_check) fn cargo_lookup_roots(
    roots: &Roots,
    home: &Home,
    project: &ProjectId,
    unit: &Unit,
    portable: bool,
) -> Result<(Roots, Option<CargoCut>), Refusal> {
    if unit.tool != Tool::Clippy {
        return Ok((roots.clone(), None));
    }
    let target = clippy_target_dir(home, project, &unit.cwd(roots.checkout()));
    let cut = portable.then(|| CargoCut::read(&target)).transpose()?;
    let roots = if cut.as_ref().is_some_and(|cut| cut.view.is_vacant()) {
        roots.clone()
    } else {
        place_cargo(roots, &target)?
    };
    Ok((roots, cut))
}

pub(in crate::commands::native_check) struct CargoCut {
    target: PathBuf,
    view: CargoMountView,
}

impl CargoCut {
    fn read(target: &Path) -> Result<Self, Refusal> {
        let view = CargoMountView::read(target).map_err(|why| Refusal::Root {
            path: target.to_owned(),
            why: format!("the cold Cargo recipient could not be verified: {why}"),
        })?;
        Ok(Self {
            target: target.to_owned(),
            view,
        })
    }

    pub(in crate::commands::native_check) fn recheck(&self) -> Result<(), Refusal> {
        if Self::read(&self.target)?.view != self.view {
            return Err(Refusal::Moved {
                path: self.target.clone(),
            });
        }
        Ok(())
    }
}

fn place_cargo(roots: &Roots, target: &Path) -> Result<Roots, Refusal> {
    let class = cargo_class(target);
    if roots.place(&class) == Some(target) {
        return Ok(roots.clone());
    }
    let Root::Artifact(name) = class else {
        unreachable!("a Cargo build directory is an artifact root");
    };
    roots.clone().with_artifacts(name.as_str(), target)
}

/// Distinguishes checkout-local artifact namespaces in mixed Cargo batches.
pub(in crate::commands::native_check) fn cargo_class(target: &Path) -> Root {
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a native Cargo target directory has a generated name");
    Root::artifact(name).expect("the generated name is an artifact identifier")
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

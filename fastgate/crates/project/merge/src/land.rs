//! One landing, stage by stage. Each step does its work and the loop moves on through
//! [`Stage::next`]; the receiving branch moves only in [`Stage::Land`], by one compare and swap.

use crate::resolve::{self, Found, refuse};
use crate::{Driver, Ended, GateVerdict, Report, Request, Stage, Stop, git, lease::Lease, run};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::codes::git as code;
use fastgate_store::checkout_lock;
use fastgate_workspace::git::Repo;
use std::path::Path;
use std::time::Instant;

/// What earlier stages left for later ones.
struct Landing<'a> {
    request: &'a Request,
    driver: &'a mut dyn Driver,
    report: Report,
    found: Option<Found>,
    lease: Option<Lease>,
    /// The tip of the branch to land when the merge began.
    tip: Option<String>,
    /// The commit the gate checks and the receiving branch gets.
    candidate: Option<String>,
    /// The branch checkout's lock, held alone from the fast-forward through the version commit,
    /// so no run there reads a half-moved tree. The gate takes it next.
    held: Option<FileLock>,
}

pub(crate) fn merge(request: &Request, driver: &mut dyn Driver) -> Ended {
    let mut landing = Landing {
        request,
        driver,
        report: Report::new(request),
        found: None,
        lease: None,
        tip: None,
        candidate: None,
        held: None,
    };
    let mut stage = Stage::Resolve;
    while stage != Stage::Done {
        // Once landed, the after-merge command still runs, because the landing is done.
        if stage != Stage::After && landing.driver.interrupted() {
            return landing.end(Some(Stop::Interrupted { stage }));
        }
        let started = Instant::now();
        let result = landing.step(stage);
        landing.report.timed(stage, started.elapsed());
        if let Err(stop) = result {
            return landing.end(Some(stop));
        }
        stage = stage.next(request.dry_run);
    }
    landing.end(None)
}

impl Landing<'_> {
    fn step(&mut self, stage: Stage) -> Result<(), Stop> {
        let refused = |why| Stop::Refused { stage, why };
        match stage {
            Stage::Resolve => self.resolve().map_err(refused),
            Stage::Lease => self.lease().map_err(refused),
            Stage::Merge => self.merge().map_err(refused),
            Stage::Place => self.place().map_err(refused),
            Stage::Version => self.version().map_err(refused),
            Stage::Gate => self.gate(),
            Stage::Land => self.land().map_err(refused),
            Stage::After => {
                self.report.after = self.after().err();
                Ok(())
            }
            Stage::Done => Ok(()),
        }
    }

    fn end(self, stop: Option<Stop>) -> Ended {
        drop(self.lease);
        Ended {
            report: self.report,
            stop,
        }
    }

    fn found(&self) -> &Found {
        self.found.as_ref().expect("the resolve stage ran first")
    }

    fn resolve(&mut self) -> fastgate_diag::Result<()> {
        let found = resolve::resolve(self.request)?;
        self.report.into = Some(found.into.clone());
        self.report.checkout = Some(found.checkout.clone());
        self.report.into_checkout = found.into_checkout.clone();
        self.found = Some(found);
        Ok(())
    }

    fn lease(&mut self) -> fastgate_diag::Result<()> {
        let found = self.found();
        let holder = format!(
            "fastgate merge {} into {} (process {})",
            self.request.branch,
            found.into,
            std::process::id()
        );
        let started = Instant::now();
        let driver = &mut *self.driver;
        let lease = Lease::take(&self.request.lease, &holder, |line| {
            let line = if line.is_empty() {
                "another merge"
            } else {
                line
            };
            driver.say(&format!("waiting for the merge lease: {line} holds it"));
        })
        .map_err(|why| {
            refuse(
                &code::GIT_FAILED,
                format!(
                    "the merge lease {} could not be taken ({why})",
                    self.request.lease.display()
                ),
            )
        })?;
        self.report.waited_ms = Some(fastgate_base::time::millis(started.elapsed()));
        self.lease = Some(lease);
        Ok(())
    }

    /// Reads the receiving branch's tip, then finds the merged tree without touching a checkout.
    fn merge(&mut self) -> fastgate_diag::Result<()> {
        let found = self.found().clone();
        let (into, branch) = (&found.into, &self.request.branch);
        let base = tip(&found.main, into)?;
        let tip = tip(&found.main, branch)?;
        self.report.base = Some(base.clone());
        self.tip = Some(tip.clone());
        if git::contains(&found.main, &tip, &base)? {
            self.driver.say(&format!(
                "{branch} already contains {into}: no merge commit"
            ));
            self.candidate = Some(tip);
            return Ok(());
        }
        let tree = match git::merge_tree(&found.main, &base, &tip)? {
            git::Merged::Clean(tree) => tree,
            git::Merged::Conflicts(paths) => {
                return Err(refuse(
                    &code::MERGE_CONFLICT,
                    format!(
                        "{branch} conflicts with {into} in: {}; merge {into} into {branch} in {} and settle them, then run the merge again",
                        paths.join(", "),
                        found.checkout.display()
                    ),
                ));
            }
        };
        self.report.tree = Some(tree.clone());
        if self.request.dry_run {
            return Ok(());
        }
        let message = format!("Merge branch '{branch}' into {into}");
        let merge = git::commit_tree(&found.main, &tree, &[&base, &tip], &message)?;
        self.driver
            .say(&format!("merged {into} into {branch}: {}", short(&merge)));
        self.report.merge_commit = Some(merge.clone());
        self.candidate = Some(merge);
        Ok(())
    }

    /// Brings the branch's checkout to the merge commit, so the gate builds where it is warm.
    fn place(&mut self) -> fastgate_diag::Result<()> {
        let checkout = self.found().checkout.clone();
        self.held = Some(self.lock(&checkout)?);
        let branch = &self.request.branch;
        if Some(tip(&checkout, branch)?) != self.tip {
            return Err(refuse(
                &code::MERGE_TARGET_MOVED,
                format!("{branch} gained a commit while the merge ran; run the merge again"),
            ));
        }
        let Some(merge) = self.report.merge_commit.clone() else {
            return Ok(());
        };
        resolve::require_clean(&checkout, true)?;
        git::fast_forward(&checkout, &merge)
    }

    /// Takes `checkout`'s lock alone, after any run or gate there ends.
    fn lock(&mut self, checkout: &Path) -> fastgate_diag::Result<FileLock> {
        let git_dir = Repo::open(checkout)?.git_dir;
        let driver = &mut *self.driver;
        checkout_lock::exclusive_waiting(&git_dir, || {
            driver.say(&format!(
                "waiting for the run in {} to end",
                checkout.display()
            ));
        })
        .map_err(|why| {
            refuse(
                &code::GIT_FAILED,
                format!(
                    "the checkout {} could not be locked ({why})",
                    checkout.display()
                ),
            )
        })
    }

    fn version(&mut self) -> fastgate_diag::Result<()> {
        let Some(words) =
            run::words(&self.request.version, "{base}", self.base()).map(|mut words| {
                words.extend(self.request.version_args.iter().cloned());
                words
            })
        else {
            return Ok(());
        };
        let checkout = self.found().checkout.clone();
        let printed = run::project_command("version", &words, &checkout, &self.variables())?;
        if git::changed(&checkout, true)?.is_empty() {
            self.driver.say("the version command changed nothing");
            return Ok(());
        }
        let message = run::version_message(&self.request.branch, &printed);
        let commit = git::commit_all(&checkout, &message)?;
        self.driver
            .say(&format!("committed the versions: {}", short(&commit)));
        self.report.version_commit = Some(commit.clone());
        self.candidate = Some(commit);
        Ok(())
    }

    fn gate(&mut self) -> Result<(), Stop> {
        let checkout = self.found().checkout.clone();
        let candidate = self.candidate().to_owned();
        let stage = Stage::Gate;
        self.held = None;
        match self.driver.gate(&checkout, &candidate) {
            GateVerdict::Passed => Ok(()),
            GateVerdict::Interrupted => Err(Stop::Interrupted { stage }),
            GateVerdict::Failed => Err(Stop::Refused {
                stage,
                why: refuse(
                    &code::MERGE_GATE_RED,
                    gate_said(&self.found().checkout, "failed"),
                ),
            }),
            GateVerdict::CouldNotRun => Err(Stop::Refused {
                stage,
                why: refuse(
                    &code::MERGE_GATE_UNRUN,
                    gate_said(&self.found().checkout, "could not run in full"),
                ),
            }),
        }
    }

    /// Moves the receiving branch to the gated commit, only while it is where the merge found it.
    fn land(&mut self) -> fastgate_diag::Result<()> {
        let found = self.found().clone();
        let (into, branch) = (&found.into, &self.request.branch);
        let (base, candidate) = (self.base().to_owned(), self.candidate().to_owned());
        if tip(&found.main, branch)? != candidate {
            return Err(refuse(
                &code::MERGE_TARGET_MOVED,
                format!(
                    "{branch} moved after its gate, so the gated commit is no longer its tip; run the merge again"
                ),
            ));
        }
        if tip(&found.main, into)? != base {
            return Err(moved(into));
        }
        match &found.into_checkout {
            Some(receiving) => {
                let _held = self.lock(receiving)?;
                resolve::require_clean(receiving, false)?;
                git::fast_forward(receiving, &candidate)?;
            }
            None => {
                let why = format!("fastgate merge: {branch}");
                if !git::swap_ref(&found.main, into, &candidate, &base, &why)? {
                    return Err(moved(into));
                }
            }
        }
        self.report.landed = Some(candidate);
        Ok(())
    }

    fn after(&mut self) -> fastgate_diag::Result<()> {
        let landed = self.report.landed.clone().unwrap_or_default();
        let Some(words) = run::words(&self.request.after, "{commit}", &landed) else {
            return Ok(());
        };
        let found = self.found().clone();
        let place = found.into_checkout.unwrap_or(found.main);
        let mut variables = self.variables();
        variables.push(("FASTGATE_MERGE_COMMIT", landed));
        run::project_command("after", &words, &place, &variables).map(drop)
    }

    fn variables(&self) -> Vec<(&'static str, String)> {
        vec![
            ("FASTGATE_MERGE_BASE", self.base().to_owned()),
            ("FASTGATE_MERGE_BRANCH", self.request.branch.clone()),
            ("FASTGATE_MERGE_INTO", self.found().into.clone()),
        ]
    }

    fn base(&self) -> &str {
        self.report
            .base
            .as_deref()
            .expect("the merge stage read the base")
    }

    fn candidate(&self) -> &str {
        self.candidate
            .as_deref()
            .expect("the merge stage chose the candidate")
    }
}

fn tip(dir: &std::path::Path, branch: &str) -> fastgate_diag::Result<String> {
    git::commit_of(dir, &format!("refs/heads/{branch}"))?
        .ok_or_else(|| refuse(&code::UNKNOWN_REF, format!("the branch `{branch}` is gone")))
}

fn moved(into: &str) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_TARGET_MOVED,
        format!(
            "{into} moved while the merge ran and kept its new commit; run the merge again, and its gate reuses every pass the new commit did not touch"
        ),
    )
}

fn gate_said(checkout: &std::path::Path, how: &str) -> String {
    format!(
        "the gate of the merged tree {how}, so nothing landed; the branch keeps the merge in {}: fix it there, commit, and run the merge again",
        checkout.display()
    )
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

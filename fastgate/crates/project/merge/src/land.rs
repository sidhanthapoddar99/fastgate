//! One landing, stage by stage. Each step does its work and the loop moves on through
//! [`Stage::next`]; the receiving branch moves only in [`Stage::Land`], by one ref transaction.
//!
//! Every step that writes takes the lock of the checkout it writes to, and only then checks again
//! who holds which branch, where each branch is and that the checkout is clean, because all of it
//! can change while the step waits. Each write names the ref it moves and the commit that ref must
//! still hold, so git itself refuses a write the checks could not foresee.

use crate::owner::{self, Untracked};
use crate::resolve::{self, Found, refuse};
use crate::{
    Driver, Ended, GateVerdict, Report, Request, Stage, Stop, git, lease::Lease, moving, run,
};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::codes::git as code;
use fastgate_store::checkout_lock;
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
            Stage::Place => self.place(stage),
            Stage::Version => self.version().map_err(refused),
            Stage::Gate => self.gate(),
            Stage::Land => self.land(stage),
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
        let common = found.common.clone();
        let started = Instant::now();
        let driver = &mut *self.driver;
        let lease = Lease::take(&common, &holder, |line| {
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
                    crate::lease::path(&common).display()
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
        self.driver.say(&format!(
            "merged {into} into {branch}: {}",
            git::short(&merge)
        ));
        self.report.merge_commit = Some(merge.clone());
        self.candidate = Some(merge);
        Ok(())
    }

    /// Brings the branch's checkout to the merge commit, so the gate builds where it is warm. The
    /// checkout's lock is held from here through the version commit, so no run reads a tree half
    /// moved and no edit slips into the version commit.
    fn place(&mut self, stage: Stage) -> Result<(), Stop> {
        let refused = |why| Stop::Refused { stage, why };
        let checkout = self.found().checkout.clone();
        let held = self.lock(&checkout).map_err(refused)?;
        if self.driver.interrupted() {
            return Err(Stop::Interrupted { stage });
        }
        self.held = Some(held);
        let (main, branch) = (self.found().main.clone(), self.request.branch.clone());
        let tip = self.tip.clone().expect("the merge stage read the tip");
        let locks = self.locks();
        moving::settle(&checkout, &locks).map_err(refused)?;
        owner::confirm(&main, &checkout, &branch, &tip, Untracked::Count).map_err(refused)?;
        let Some(merge) = self.report.merge_commit.clone() else {
            return Ok(());
        };
        let moved = moving::advance(&checkout, &branch, (&tip, &merge), &[], &locks);
        if !moved.map_err(refused)? {
            return Err(refused(branch_moved(&branch)));
        }
        Ok(())
    }

    /// The lease and the held checkout lock, which every git writer holds until it ends.
    fn locks(&self) -> Vec<&FileLock> {
        let lease = self.lease.as_ref().map(Lease::lock);
        lease.into_iter().chain(self.held.as_ref()).collect()
    }

    /// Takes `checkout`'s lock alone, after any run or gate there ends.
    fn lock(&mut self, checkout: &Path) -> fastgate_diag::Result<FileLock> {
        let git_dir = git::git_dir(checkout)?;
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

    /// Runs the project's version command on the placed commit, then commits what it changed with
    /// exactly that commit as its parent. The command may run anything, so the branch, its
    /// checkout and its tip are checked again after it, also when it changed nothing.
    fn version(&mut self) -> fastgate_diag::Result<()> {
        let Some(words) =
            run::words(&self.request.version, "{base}", self.base()).map(|mut words| {
                words.extend(self.request.version_args.iter().cloned());
                words
            })
        else {
            return Ok(());
        };
        let (main, checkout) = (self.found().main.clone(), self.found().checkout.clone());
        let branch = self.request.branch.clone();
        let pinned = self.candidate().to_owned();
        let printed = run::project_command("version", &words, &checkout, &self.variables())?;
        owner::confirm_holder(&main, &checkout, &branch, &pinned)?;
        if git::commit_of(&checkout, "HEAD")?.as_deref() != Some(pinned.as_str()) {
            return Err(branch_moved(&branch));
        }
        self.commit_versions(&checkout, &pinned, &printed)
    }

    /// Commits what the version command changed in `checkout`, with exactly `pinned` as its
    /// parent, and moves the branch only while it still points at `pinned`.
    fn commit_versions(
        &mut self,
        checkout: &Path,
        pinned: &str,
        printed: &str,
    ) -> fastgate_diag::Result<()> {
        let dirt = owner::dirt(checkout, pinned, Untracked::Count)?;
        if dirt.is_empty() {
            self.driver.say("the version command changed nothing");
            return Ok(());
        }
        if dirt.hidden.is_some() {
            return owner::require_clean(checkout, pinned, Untracked::Count);
        }
        let branch = &self.request.branch;
        let locks = self.locks();
        let tree = git::stage_all(checkout, &locks)?;
        let message = run::version_message(branch, printed);
        let commit = git::commit_tree(checkout, &tree, &[pinned], &message)?;
        let full = format!("refs/heads/{branch}");
        if !git::transaction(checkout, &[], (&full, &commit, pinned), &locks)? {
            return Err(branch_moved(branch));
        }
        owner::require_clean(checkout, &commit, Untracked::Count)?;
        self.driver
            .say(&format!("committed the versions: {}", git::short(&commit)));
        self.report.version_commit = Some(commit.clone());
        self.candidate = Some(commit);
        Ok(())
    }

    fn gate(&mut self) -> Result<(), Stop> {
        let checkout = self.found().checkout.clone();
        let candidate = self.candidate().to_owned();
        let stage = Stage::Gate;
        // The gate takes the checkout's lock itself.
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

    /// Moves the receiving branch to the gated commit in one ref transaction, which also checks
    /// that the branch still holds that commit. A checkout that holds the receiving branch now,
    /// whether or not it held it when the merge began, takes the commit's files in the same move.
    fn land(&mut self, stage: Stage) -> Result<(), Stop> {
        let refused = |why| Stop::Refused { stage, why };
        self.keeps_both().map_err(refused)?;
        let found = self.found().clone();
        let candidate = self.candidate().to_owned();
        let into_ref = format!("refs/heads/{}", found.into);
        let branch_ref = format!("refs/heads/{}", self.request.branch);
        let verify = [(branch_ref.as_str(), candidate.as_str())];
        let swapped = match owner::holder(&found.main, &found.into).map_err(refused)? {
            Some(receiving) => self.land_in(stage, &receiving, &verify)?,
            None => {
                let update = (into_ref.as_str(), candidate.as_str(), self.base());
                git::transaction(&found.main, &verify, update, &self.locks()).map_err(refused)?
            }
        };
        let now = git::commit_of(&found.main, &into_ref).map_err(refused)?;
        if !swapped || now.as_deref() != Some(candidate.as_str()) {
            return Err(refused(moved(&found.into)));
        }
        self.report.landed = Some(candidate);
        Ok(())
    }

    /// Refuses a commit to land that lost the receiving branch's commit or the branch's tip as
    /// the merge found them, which a version command that rewrote history could cause.
    fn keeps_both(&self) -> fastgate_diag::Result<()> {
        let (found, candidate) = (self.found(), self.candidate());
        let tip = self.tip.as_deref().expect("the merge stage read the tip");
        for (kept, name) in [(self.base(), &found.into), (tip, &self.request.branch)] {
            if !git::contains(&found.main, candidate, kept)? {
                return Err(refuse(
                    &code::MERGE_TARGET_MOVED,
                    format!(
                        "the commit to land no longer contains `{name}` as the merge found it, so nothing landed; run the merge again"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Moves the receiving branch and the files of `receiving`, the checkout that holds it now,
    /// once any run there ends and the checkout is still clean and where the merge found it.
    fn land_in(
        &mut self,
        stage: Stage,
        receiving: &Path,
        verify: &[(&str, &str)],
    ) -> Result<bool, Stop> {
        let refused = |why| Stop::Refused { stage, why };
        let held = self.lock(receiving).map_err(refused)?;
        if self.driver.interrupted() {
            return Err(Stop::Interrupted { stage });
        }
        let found = self.found();
        let (base, candidate) = (self.base(), self.candidate());
        let now = owner::holder(&found.main, &found.into).map_err(refused)?;
        if now.as_deref() != Some(receiving) {
            return Err(refused(moved(&found.into)));
        }
        let locks: Vec<&FileLock> = self.locks().into_iter().chain([&held]).collect();
        moving::settle(receiving, &locks).map_err(refused)?;
        owner::confirm(&found.main, receiving, &found.into, base, Untracked::Allow)
            .map_err(refused)?;
        moving::advance(receiving, &found.into, (base, candidate), verify, &locks).map_err(refused)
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

fn branch_moved(branch: &str) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_TARGET_MOVED,
        format!("`{branch}` moved while the merge ran, so the merge moved nothing; run it again"),
    )
}

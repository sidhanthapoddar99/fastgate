//! One landing, stage by stage. Each step does its work and the loop moves on through
//! [`Stage::next`]; the receiving branch moves only in [`Stage::Land`], by one ref transaction.
//!
//! Every step that writes takes the lock of the checkout it writes to, and only then checks again
//! who holds which branch, where each branch is and that the checkout is clean, because all of it
//! can change while the step waits. Each write names the ref it moves and the commit that ref must
//! still hold, so git itself refuses a write the checks could not foresee. A branch moves before
//! its checkout's files, and is never moved back: files that cannot follow are reported, with the
//! command that finishes the move when the checkout still allows it.

use crate::follow::{self, Behind};
use crate::git::Swap;
use crate::owner::{self, Untracked};
use crate::resolve::{self, Found, refuse};
use crate::{
    Driver, Ended, GateVerdict, Report, Request, Stage, Stop, bound, git, lease::Lease, run,
};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::codes::git as code;
use fastgate_store::checkout_lock;
use std::path::Path;
use std::time::Instant;

mod publish;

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
    held: Option<bound::Held>,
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
            Stage::Lease => self.lease().map_err(|why| self.wait_stop(stage, why)),
            Stage::Merge => self.merge().map_err(refused),
            Stage::Place => self.place(stage),
            Stage::Version => self.version().map_err(refused),
            Stage::Gate => self.gate(),
            Stage::Land => self.land(stage),
            Stage::After => {
                match self.after() {
                    Ok(printed) => self.report.after_output = printed,
                    Err(failed) => self.report.after = Some(failed),
                }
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
        let lease = Lease::take(&common, |line| {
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
        let found = self.found();
        bound::holds(lease.lock(), &crate::lease::path(&common))?;
        bound::same(&common, found.common_id)?;
        git::require_real_history(&found.main, &common)?;
        if self.driver.interrupted() {
            return Ok(());
        }
        lease.announce(&common, &holder);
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

    /// Moves the branch to the merge commit, then its checkout's files, so the gate builds where it
    /// is warm. The checkout's lock is held from here through the version commit, so no run reads
    /// a tree half moved and no edit slips into the version commit.
    fn place(&mut self, stage: Stage) -> Result<(), Stop> {
        let refused = |why| Stop::Refused { stage, why };
        let checkout = self.found().checkout.clone();
        let held = self
            .lock(&checkout)
            .map_err(|why| self.wait_stop(stage, why))?;
        if self.driver.interrupted() {
            return Err(Stop::Interrupted { stage });
        }
        self.held = Some(held);
        let (main, branch) = (self.found().main.clone(), self.request.branch.clone());
        let tip = self.tip.clone().expect("the merge stage read the tip");
        let Some(merge) = self.report.merge_commit.clone() else {
            return owner::confirm(&main, &checkout, &branch, &tip, Untracked::Count)
                .map_err(refused);
        };
        let moves = (tip.as_str(), merge.as_str());
        follow::ready(&main, &checkout, &branch, moves, Untracked::Count).map_err(refused)?;
        let full = format!("refs/heads/{branch}");
        let locks = self.locks().map_err(refused)?;
        let swap = git::transaction(&main, &[], (&full, &merge, &tip), &locks);
        swapped(swap, &branch).map_err(refused)?;
        follow::follow(&main, &checkout, &branch, moves, Untracked::Count, &locks)
            .map_err(|behind| refused(behind_message(&branch, &merge, &checkout, &behind)))
    }

    /// The lease and the held checkout lock, which every git writer holds until it ends, once the
    /// repository is still the one the merge found and each lock is still the file at its path.
    fn locks(&self) -> fastgate_diag::Result<Vec<&FileLock>> {
        let found = self.found();
        bound::same(&found.common, found.common_id)?;
        if let Some(lease) = &self.lease {
            bound::holds(lease.lock(), &crate::lease::path(&found.common))?;
        }
        self.held.as_ref().map_or(Ok(()), bound::Held::check)?;
        Ok(self.writers())
    }

    /// The lease and the held checkout lock, unchecked: for the writers that follow a landing.
    fn writers(&self) -> Vec<&FileLock> {
        let lease = self.lease.as_ref().map(Lease::lock);
        let held = self.held.as_ref().map(|held| &held.lock);
        lease.into_iter().chain(held).collect()
    }

    fn wait_stop(&self, stage: Stage, why: Box<fastgate_diag::Diagnostic>) -> Stop {
        if self.driver.interrupted() {
            Stop::Interrupted { stage }
        } else {
            Stop::Refused { stage, why }
        }
    }

    /// Takes `checkout`'s lock alone, after any run or gate there ends.
    fn lock(&mut self, checkout: &Path) -> fastgate_diag::Result<bound::Held> {
        let git_dir = git::git_dir(checkout)?;
        let was = bound::id(&git_dir)?;
        let driver = &mut *self.driver;
        let lock = checkout_lock::exclusive_waiting(&git_dir, || {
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
        })?;
        bound::same(&git_dir, was)?;
        let held = bound::Held {
            lock,
            path: checkout_lock::path(&git_dir),
        };
        held.check()?;
        Ok(held)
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
        // Anything already in the checkout would be committed as the versions; it is someone
        // else's work, so it stays where it is and nothing runs.
        owner::confirm(&main, &checkout, &branch, &pinned, Untracked::Count)?;
        let printed = run::project_command(
            "version",
            &words,
            &checkout,
            &self.variables(),
            &self.locks()?,
        )?;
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
        // `git add --all` would replace a staged entry with the file, and someone else's staged
        // edit lives only in the index, so the merge stages nothing while one is there.
        let staged = git::staged(checkout, pinned)?;
        if !staged.is_empty() {
            return Err(refuse(
                &code::MERGE_CHECKOUT_DIRTY,
                format!(
                    "{} has staged changes to {} after the version command, and the merge stages only the command's unstaged edits, so it left the index as it is and landed nothing. Inspect the staged changes with `git diff --cached` and the working files with `git diff`. Save any staged-only work before clearing the index: the index may hold its only copy. Retry once the checkout is clean",
                    checkout.display(),
                    staged.join(", ")
                ),
            ));
        }
        let branch = &self.request.branch;
        let locks = self.locks()?;
        let tree = git::stage_all(checkout, &locks)?;
        let message = run::version_message(branch, printed);
        let commit = git::commit_tree(checkout, &tree, &[pinned], &message)?;
        let full = format!("refs/heads/{branch}");
        let main = self.found().main.clone();
        swapped(
            git::transaction(&main, &[], (&full, &commit, pinned), &locks),
            branch,
        )?;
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

    /// Runs the after-merge command in the checkout that holds the landed commit with its files,
    /// and gives back what it printed on standard output, or `None` when the project has none.
    /// With no such checkout it does not run, and says so, because it may read the checkout.
    fn after(&mut self) -> fastgate_diag::Result<Option<String>> {
        let landed = self.report.landed.clone().unwrap_or_default();
        let Some(words) = run::words(&self.request.after, "{commit}", &landed) else {
            return Ok(None);
        };
        let Some(place) = self.report.into_checkout.clone() else {
            return Err(refuse(
                &code::MERGE_COMMAND_FAILED,
                format!(
                    "no checkout holds `{}`, so the after-merge command did not run; run it by hand where the landed commit is checked out",
                    self.found().into
                ),
            ));
        };
        let into = &self.found().into;
        owner::confirm(&self.found().main, &place, into, &landed, Untracked::Allow).map_err(|why| {
            refuse(
                &code::MERGE_COMMAND_FAILED,
                format!(
                    "{} changed after the landing ({}), so the after-merge command did not run; run it by hand where the landed commit is checked out",
                    place.display(),
                    why.cause
                ),
            )
        })?;
        let mut variables = self.variables();
        variables.push(("FASTGATE_MERGE_COMMIT", landed));
        run::project_command("after", &words, &place, &variables, &[]).map(Some)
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

/// Refuses a ref transaction that did not move the branch.
fn swapped(swap: fastgate_diag::Result<Swap>, branch: &str) -> fastgate_diag::Result<()> {
    match swap? {
        Swap::Done => Ok(()),
        Swap::Stale => Err(branch_moved(branch)),
        Swap::Unknown(at) => Err(unknown(branch, at.as_deref())),
        Swap::Failed(why) => Err(why),
    }
}

/// The report of a branch that moved while its checkout's files did not follow.
fn behind_message(
    branch: &str,
    commit: &str,
    checkout: &std::path::Path,
    behind: &Behind,
) -> Box<fastgate_diag::Diagnostic> {
    let mut why = refuse(
        &code::MERGE_CHECKOUT_PENDING,
        format!(
            "`{branch}` now holds {commit}, and keeps it, but the files of {} did not follow: {}",
            checkout.display(),
            behind.why.cause
        ),
    );
    why.next = Some(
        behind
            .finish
            .clone()
            .unwrap_or_else(|| follow::inspect(checkout)),
    );
    why
}

/// A ref transaction whose end git did not report and the ref cannot show.
pub(super) fn unknown(branch: &str, at: Option<&str>) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_UNKNOWN,
        format!(
            "git gave no answer while it moved `{branch}`, which now holds {}; whether the merge moved it is not known, so look at `git reflog {branch}` before you run the merge again",
            at.unwrap_or("nothing that could be read")
        ),
    )
}

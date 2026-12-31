//! Recover one registration at a time. A later stop must never overlap
//! a surviving helper from an interrupted collector.
mod admission;
mod ending;
mod helper;
mod stuck;
use super::fault;
use crate::frame::spec::{Failure, Outcome};
use crate::frame::usage_error::quote;
pub(in crate::commands) use admission::for_admission;
pub(in crate::commands) use ending::{finish, with_launch_error};
use fastgate_diag::{Diagnostic, codes::queue::COMMAND_NOT_RUN};
use fastgate_exec::process::capture::Session;
use fastgate_queue::Store;
use fastgate_queue::store::Leftover;
use fastgate_resources::{Entry, Journal};
use fastgate_run::session::{ResourceFault, is_lost};
use fastgate_schedule::model::Registration;
use fastgate_store::Home;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Retired<'a> {
    store: &'a Store,
    registration: &'a Registration,
}

impl Retired<'_> {
    fn quiet(&self, entries: &[Entry]) -> Result<(), String> {
        for entry in entries {
            if let Some(scope) = entry.stop.as_ref().and_then(|s| s.cleanup_scope.as_ref()) {
                fastgate_exec::process::capture::Session::recover_scope(scope)?;
            }
        }
        Ok(())
    }

    fn confirm_after_failure(&self, root: &str) -> Result<(), String> {
        let owner = self.registration;
        let mut entries = Vec::new();
        for key in self.store.recovering_services(owner).map_err(|d| d.cause)? {
            if let Some(entry) = Entry::decode(&key, root, owner.run.as_str(), owner.seq)? {
                entries.push(entry);
            }
        }
        self.quiet(&entries)
    }
}

impl Journal for Retired<'_> {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
        let old = old.ok_or("a retired worker cannot claim new services")?;
        match new {
            Some(key) => self.store.identify_service(self.registration, old, key),
            None => self
                .store
                .services_retired(self.registration, &BTreeSet::from([old.to_owned()])),
        }
        .map_err(|d| d.cause)
    }
}

const IDLE_MINUTES: u64 = 30;

#[derive(Serialize)]
struct Row {
    #[serde(skip)]
    warm: bool,
    run: String,
    name: String,
    memory: u64,
    state: &'static str,
    /// Always `null`: a resource's own commands say what it runs, and may start no container.
    container: (),
}

/// A service that another fastgate home of this account left. Only that home can end it.
#[derive(Serialize)]
struct Elsewhere {
    name: String,
    memory: u64,
    project: String,
    worktree: PathBuf,
    /// A record of an older fastgate does not say it.
    home: Option<String>,
}

impl Elsewhere {
    fn end(&self) -> String {
        match &self.home {
            Some(home) if Path::new(home).is_dir() => {
                let home = quote(home);
                format!("to end it, run `fastgate resources gc` with FASTGATE_HOME={home}")
            }
            Some(home) => format!(
                "its fastgate home {home} is gone, so no command can end it. End it yourself, then \
                 `FASTGATE_HOME={} fastgate resources gc` gives its memory back",
                quote(home)
            ),
            None => "to end it, run `fastgate resources gc` with FASTGATE_HOME set to the home of \
                     the run that started it"
                .to_owned(),
        }
    }
}

/// What a run pays with for a service that it ends itself.
type Inside = (Arc<Session>, fastgate_run::machine::WorkCheck);

#[derive(Default)]
pub(super) struct Report {
    automatic: bool,
    /// The run in which the services end. Without one each gets a grant of its own for it.
    inside: Option<Inside>,
    awaiting: Option<String>,
    pressure: bool,
    returned: bool,
    rows: Vec<Row>,
    /// Copies the supervisor itself returned, without a reported kill.
    clean: BTreeSet<fastgate_base::RunId>,
    elsewhere: Vec<Elsewhere>,
    errors: Vec<Diagnostic>,
    stuck: Vec<stuck::Stuck>,
}

pub(super) fn root(home: &Path) -> Result<&str, Failure> {
    home.to_str()
        .ok_or_else(|| fault("cannot identify the resource home").into())
}

impl Report {
    /// `root` is the caller's home, which can be gone.
    pub(super) fn collect(
        &mut self,
        store: &Store,
        root: &str,
        gc: bool,
        check: &dyn Fn() -> fastgate_diag::Result<()>,
    ) -> Result<(), Failure> {
        check()?;
        let records = if gc {
            let ours = Entry::home_prefix(root);
            self.end_leftovers(store, &ours)?;
            store.abandoned_services_matching(&ours)?
        } else {
            store.registered_services()?
        };
        self.process(store, root, records, gc, check)?;
        Ok(())
    }

    /// Ends the processes of killed runs, where nobody else does, because a service ends only once
    /// nothing uses it. A run that is about to start does not wait long for them, and leaves the
    /// rest to a later command. It says nothing about a run whose end is not known, because its own
    /// admission refuses with that.
    fn end_leftovers(&mut self, store: &Store, ours: &str) -> Result<(), Failure> {
        let ends = fastgate_exec::isolation::host::LEFTOVERS_RUN_ON;
        let within = Duration::from_secs(if self.automatic { 2 } else { 10 });
        let left = match (ends, self.automatic) {
            (true, _) => store.end_leftovers(ours, within)?,
            (false, false) => store.leftovers(ours)?,
            (false, true) => return Ok(()),
        };
        let told = left.iter().filter(|run| match run.still {
            Ok(_) => ends,
            Err(_) => !self.automatic,
        });
        self.errors.extend(told.map(|run| fault(still_on(run))));
        Ok(())
    }

    /// Names what the other homes of this account left, for a caller whose home is `own`.
    pub(super) fn look_elsewhere(&mut self, store: &Store, own: &str) -> Result<(), Failure> {
        for (who, keys) in store.abandoned_elsewhere(&Entry::home_prefix(own))? {
            let services = keys.iter().filter_map(|key| Entry::stated(key));
            self.elsewhere
                .extend(services.map(|(name, memory)| Elsewhere {
                    name,
                    memory,
                    project: who.project.clone(),
                    worktree: who.worktree.clone(),
                    home: who.home.clone(),
                }));
        }
        Ok(())
    }

    fn process(
        &mut self,
        store: &Store,
        root: &str,
        records: Vec<(Registration, BTreeSet<String>)>,
        gc: bool,
        check: &dyn Fn() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()> {
        let done = self.each(store, root, records, gc, check);
        self.report_stuck();
        done
    }

    /// Once no more services can retire, unresolved copies retain their own failure.
    fn report_stuck(&mut self) {
        self.errors
            .extend(self.stuck.drain(..).map(|copy| copy.error));
    }

    fn each(
        &mut self,
        store: &Store,
        root: &str,
        mut records: Vec<(Registration, BTreeSet<String>)>,
        gc: bool,
        check: &dyn Fn() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()> {
        if gc {
            // A dead borrower must drop its copies before the generation
            // can be released in this same collection. The newest generation goes first, because a
            // service starts after the ones that it needs.
            records.sort_by_cached_key(|(reg, keys)| {
                let entries = keys
                    .iter()
                    .filter_map(|key| Entry::decode(key, root, reg.run.as_str(), reg.seq).ok()?);
                let kept = entries.filter(|entry| entry.kept.is_some());
                kept.map(|entry| std::cmp::Reverse(entry.issued_ms())).min()
            });
        }
        for (registration, keys) in records {
            if self.pressure
                && keys.iter().all(|key| {
                    Entry::decode(key, root, registration.run.as_str(), registration.seq)
                        .ok()
                        .flatten()
                        .is_some_and(|entry| {
                            entry.stop.is_some_and(|stop| {
                                stop.retried
                                    && matches!(stop.phase, fastgate_resources::Phase::Ready { .. })
                            })
                        })
                })
            {
                continue;
            }
            check()?;
            let retired = Retired {
                store,
                registration: &registration,
            };
            if gc {
                if let Some((_lease, current)) = store.claim_service_recovery(&registration)? {
                    check()?;
                    self.inspect(root, &retired, current, true, check)?;
                    if self.pressure && self.returned {
                        // Replan against actual capacity after every returned grant.
                        break;
                    }
                }
            } else {
                self.inspect(root, &retired, keys, false, check)?;
            }
        }
        Ok(())
    }

    fn inspect(
        &mut self,
        root: &str,
        retired: &Retired<'_>,
        keys: BTreeSet<String>,
        gc: bool,
        check: &dyn Fn() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()> {
        let owner = retired.registration;
        if let Some(scope) = helper::scope(root, &keys) {
            if gc {
                match helper::finish(retired, &keys, scope) {
                    Ok(()) => self.returned = true,
                    Err(why) => self.errors.push(fault(why)),
                }
            }
            return Ok(());
        }
        let mut entries = Vec::new();
        for key in keys {
            let entry = match Entry::decode(&key, root, owner.run.as_str(), owner.seq) {
                Ok(None) => continue,
                Ok(Some(entry)) => entry,
                Err(why) => {
                    self.errors.push(fault(why));
                    if gc {
                        return Ok(());
                    }
                    continue;
                }
            };
            entries.push(entry);
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.stop.as_ref().map(|s| s.order)));
        // A killed collector may have run any entry, including one
        // that exhausted its retry. Drain every old scope before the batch.
        if gc && let Err(why) = retired.quiet(&entries) {
            self.errors.push(fault(why));
            return Ok(());
        }
        for entry in entries {
            if gc && !self.available(root, retired, &entry) {
                continue;
            }
            let state = if gc && self.forgets(root, &entry, retired) {
                "retired"
            } else if gc {
                check()?;
                match self.retire(root, &entry, retired) {
                    Ok(clean) => {
                        self.returned(root, retired.store, &entry, clean);
                        "retired"
                    }
                    Err(why) => {
                        let error = why.error(&COMMAND_NOT_RUN, |why| {
                            format!("resource {} remains charged: {why}", entry.name)
                        });
                        if let Err(why) = retired.confirm_after_failure(root) {
                            self.errors.push(error);
                            self.errors.push(fault(why));
                            return Ok(());
                        }
                        let ends =
                            || fastgate_run::session::ends_with_its_service(root.as_ref(), &entry);
                        if self.awaiting.is_none() && ends() {
                            self.stuck.push(stuck::Stuck {
                                owner: owner.clone(),
                                entry: entry.clone(),
                                row: self.rows.len(),
                                error,
                            });
                        }
                        // The waiter scans its pins again after this batch.
                        // An unrelated failed stop stays visible in status
                        // and charged until gc succeeds.
                        else if !self.awaiting.as_ref().is_some_and(|prefix| {
                            entry.encode().is_ok_and(|key| !key.starts_with(prefix))
                        }) {
                            self.errors.push(error);
                        }
                        "retained"
                    }
                }
            } else if entry.stop.as_ref().is_some_and(|s| s.retried) {
                "retained"
            } else if entry.stop.is_some() {
                "registered"
            } else {
                "creating"
            };
            self.rows.push(Row {
                warm: state == "registered"
                    && entry.kept.as_ref().is_some_and(|kept| kept.proof.is_some()),
                run: owner.run.to_string(),
                name: entry.name,
                memory: entry.memory,
                state,
                container: (),
            });
        }
        Ok(())
    }

    fn returned(&mut self, root: &str, store: &Store, entry: &Entry, clean: bool) {
        self.returned = true;
        if clean {
            self.clean.insert(entry.token.clone());
        }
        if entry.kept.is_some() {
            self.ended(root, store, entry);
        }
    }

    /// Whether it gave back what nobody can end any more, because its folder is gone. A run that
    /// needs the place of such a service does not do that, because it may still run there.
    fn forgets(&mut self, root: &str, entry: &Entry, retired: &Retired<'_>) -> bool {
        if self.inside.is_some() || !matches!(is_lost(root.as_ref(), entry), Ok(true)) {
            return false;
        }
        let key = entry.encode();
        if key
            .and_then(|key| retired.change(Some(&key), None))
            .is_err()
        {
            return false;
        }
        self.returned = true;
        if entry.kept.is_some() {
            let why = format!(
                "the folder of the service {} is gone from the fastgate home {root}, so fastgate \
                 could not end it. Its {} are free for other runs now. It may still run: end it \
                 yourself",
                entry.name,
                fastgate_base::format::bytes(entry.memory)
            );
            self.errors.push(Diagnostic::warning(&COMMAND_NOT_RUN, why));
        }
        true
    }

    fn available(&mut self, root: &str, retired: &Retired<'_>, entry: &Entry) -> bool {
        let Some(kept) = &entry.kept else {
            return true;
        };
        let given_up = |who: &_, key: &_| self.is_stuck(root, who, key);
        let check = || {
            if super::grant::kept::pinned(retired.store, &entry.owner, given_up)? {
                return Ok(false);
            }
            if is_lost(root.as_ref(), entry)? {
                return Ok(true);
            }
            if self.automatic && !self.pressure && kept.proof.is_some() {
                let area = fastgate_store::Area::Resources.path(root.as_ref());
                let age = fastgate_resources::Pin::for_service(entry)?.idle(&area)?;
                return Ok(age >= std::time::Duration::from_mins(IDLE_MINUTES));
            }
            Ok(true)
        };
        check().unwrap_or_else(|why: String| {
            self.errors.push(fault(why));
            false
        })
    }

    fn retire(
        &self,
        root: &str,
        entry: &Entry,
        retired: &Retired<'_>,
    ) -> Result<bool, ResourceFault> {
        if let Some((capture, check)) = self.inside.as_ref().filter(|_| entry.kept.is_some()) {
            return fastgate_run::session::end_inside(
                root.as_ref(),
                entry,
                retired,
                (capture, check),
            )
            .map(|()| false);
        }
        helper::with_grant(root, entry, retired, self.automatic, |capture, funding| {
            fastgate_run::session::recover_resource(
                std::path::Path::new(root),
                entry,
                retired,
                self.automatic,
                capture,
                |key| {
                    let store = retired.store.clone();
                    let owner = retired.registration.clone();
                    let funding = funding.clone();
                    std::sync::Arc::new(move |_, deadline, allow| {
                        store.authorize_service_stop(
                            &owner,
                            &key,
                            funding.as_ref(),
                            deadline,
                            allow,
                        )
                    })
                },
            )
        })
    }

    pub(super) fn checked(self) -> Result<(), Failure> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(Failure(self.errors))
        }
    }

    pub(super) fn outcome(self, gc: bool) -> Outcome {
        let mut text = String::new();
        for row in &self.rows {
            let _ = writeln!(
                text,
                "{}  {}  {}  {}",
                row.run,
                row.name,
                row.state,
                fastgate_base::format::bytes(row.memory)
            );
            if row.warm {
                let _ = writeln!(
                    text,
                    "  kept for reuse until idle for {IDLE_MINUTES} min, or released sooner if memory is needed"
                );
            }
        }
        if self.rows.is_empty() {
            let kind = if gc { "abandoned" } else { "registered" };
            let whose = if self.elsewhere.is_empty() {
                ""
            } else {
                " of this home"
            };
            let _ = writeln!(text, "no {kind} external resources{whose}");
        }
        for service in &self.elsewhere {
            let _ = writeln!(
                text,
                "{}  {}  left by another fastgate home, for {}: {}",
                service.name,
                fastgate_base::format::bytes(service.memory),
                service.worktree.display(),
                service.end()
            );
        }
        Outcome::new()
            .text(text)
            .field("resources", &self.rows)
            .field("elsewhere", &self.elsewhere)
            .diagnostics(self.errors)
    }
}

/// Why the services of a killed run stay on, and what to do.
fn still_on(killed: &Leftover) -> String {
    let run = &killed.run;
    match &killed.still {
        Ok(pids) => {
            let pids: Vec<_> = pids.iter().map(u32::to_string).collect();
            let named = if pids.is_empty() { "" } else { ", as process " };
            format!(
                "the run {run} was killed, and a command of it still runs{named}{}, so its \
                 services stay on. Wait until it ends, or end it. Then run `fastgate resources gc`",
                pids.join(", ")
            )
        }
        Err(why) => format!(
            "it is not known whether the run {run} has ended, so its services stay on: {why}. Run \
             `fastgate resources gc` in a terminal of your own. If it says the same there, restart \
             the computer first"
        ),
    }
}

#[test]
fn a_killed_run_is_named_with_its_processes_or_with_what_hides_them() {
    let killed = |still| {
        let run = fastgate_base::RunId::new("one").unwrap();
        still_on(&Leftover { run, still })
    };
    let said = killed(Ok(vec![12, 34]));
    assert!(said.starts_with(
        "the run one was killed, and a command of it still runs, as process 12, 34, so its"
    ));
    assert!(killed(Ok(Vec::new())).contains("still runs, so its services stay on"));
    assert!(killed(Err("no note".into())).contains("has ended, so its services stay on: no note."));
}

/// A registration and the receipts that it holds.
pub(super) type Record = (Registration, BTreeSet<String>);
pub(super) type Records = Vec<Record>;

/// Ends the services in `records` from `inside` a run, else as `fastgate resources gc` does. Gives
/// those that a run still uses, which then stay.
pub(super) fn end_versions(
    store: &Store,
    root: &str,
    records: Records,
    inside: Inside,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<String>, ResourceFault> {
    let kept = |(who, keys): &Record| {
        let mut entries = keys
            .iter()
            .filter_map(|key| Entry::decode(key, root, who.run.as_str(), who.seq).ok()?);
        entries.any(|entry| entry.kept.is_some())
    };
    let services = records.iter().filter(|record| kept(record));
    let services: Vec<_> = services.map(|(who, _)| who.run.to_string()).collect();
    let mut report = Report {
        inside: Some(inside),
        ..Default::default()
    };
    let check = || match stopped() {
        true => Err(fault("the end of an older service was interrupted").boxed()),
        false => Ok(()),
    };
    let done = report.process(store, root, records, true, &check);
    done.map_err(|why| why.cause)?;
    let left = |id: &String| {
        let mut rows = report.rows.iter();
        !rows.any(|row| row.run == *id && row.state == "retired")
    };
    let used = services.into_iter().filter(left).collect();
    matching_stops(report.errors)?;
    Ok(used)
}

/// A generation can start draining after the admission sweep, and its
/// borrower can die while we wait. Collect that registration only, with
/// the usual proof that its tree and previous cleanup helpers have ended.
pub(super) fn return_copies(
    store: &Store,
    root: &str,
    prefix: &str,
    owner: &Registration,
    interrupted: impl Fn() -> bool,
) -> Result<(), ResourceFault> {
    let records = store
        .abandoned_services_for(prefix, |lease| {
            !lease.kept_service() && lease.ticket.registration() == *owner
        })
        .map_err(|why| why.cause)?;
    let mut report = Report {
        automatic: true,
        awaiting: Some(prefix.into()),
        ..Default::default()
    };
    report
        .process(store, root, records, true, &|| {
            if interrupted() {
                Err(fault("generation drain interrupted").boxed())
            } else {
                Ok(())
            }
        })
        .map_err(|why| why.cause)?;
    matching_stops(report.errors)
}

fn matching_stops(errors: Vec<Diagnostic>) -> Result<(), ResourceFault> {
    // Each receipt represents an independent stop, even when commands
    // print identical lines or their output must be withheld.
    let mut errors = errors.into_iter();
    let Some(mut first) = errors.next() else {
        return Ok(());
    };
    for next in errors {
        first.cause.push_str(". ");
        first.cause.push_str(&next.cause);
        first.notes.extend(next.notes);
    }
    Err(first.into())
}

/// The store holds no such receipt, so a try to return the charge would fail with other words.
#[test]
fn a_receipt_that_names_no_release_is_an_error_and_keeps_its_charge() {
    let dir = tempfile::tempdir().unwrap();
    let retired = Retired {
        store: &Store::at(&dir.path().join("queue")).unwrap(),
        registration: &Registration {
            run: fastgate_base::RunId::new("run").unwrap(),
            seq: 7,
            ledger_root: None,
        },
    };
    let entry = fastgate_resources::Owner::new("home", "command/1", "run", 7).intent("mail", 1);
    let kept = Report::default().retire("home", &entry, &retired);
    let error = kept.unwrap_err().error(&COMMAND_NOT_RUN, str::to_owned);
    assert_eq!(error.cause, "missing stop receipt");
}

#[test]
fn a_drain_keeps_identical_failures_from_separate_receipts() {
    let stops = [1, 2].map(|_| fault("copy stop failed").note("output withheld"));
    let error = matching_stops(stops.into())
        .unwrap_err()
        .error(&COMMAND_NOT_RUN, str::to_owned);
    assert_eq!(error.cause.matches("copy stop failed").count(), 2);
    assert_eq!(error.notes, ["output withheld", "output withheld"]);
}

#[test]
fn a_drain_keeps_all_matching_stop_reasons() {
    let stops =
        ["one", "two"].map(|case| fault(format!("stop for {case}")).note(format!("failed {case}")));
    let error = matching_stops(stops.into())
        .unwrap_err()
        .error(&COMMAND_NOT_RUN, str::to_owned);
    assert_eq!(error.notes, ["failed one", "failed two"]);
    assert!(error.cause.contains("stop for one") && error.cause.contains("stop for two"));
}

/// Collect before publishing the request. A new run may take all
/// available threads, leaving none for a release helper.
pub(in crate::commands) fn before_admission(
    store: &Store,
    home: &Home,
    warnings: &mut Vec<Diagnostic>,
    check: &dyn Fn() -> fastgate_diag::Result<()>,
) -> Result<(), Failure> {
    let mut report = Report {
        automatic: true,
        ..Default::default()
    };
    report.collect(store, root(home.root())?, true, check)?;
    for why in report.errors {
        warnings.push(Diagnostic {
            severity: fastgate_diag::Severity::Warning,
            ..why
        });
    }
    Ok(())
}

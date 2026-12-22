//! The same owner for runs kept serial by a write cap or shared output paths.
//! The session checks every pass after this owner retires.
use super::{RunServices, SharedTicket};
use crate::session::{Request, ResourceFault, graph::Graph, target::In};
use crate::verdict_cache::Mark;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_workspace::config::JobId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::session) struct Serial {
    services: RunServices,
    faults: Vec<Diagnostic>,
    /// The leaves that used a shared service and whose older pass still stands.
    borrowers: BTreeSet<String>,
    uncertain: bool,
    sweep: bool,
}

impl Serial {
    pub(in crate::session) fn new(req: &Request<'_>) -> fastgate_diag::Result<Self> {
        let Some((loaded, grant)) = req.languages.resources else {
            return Ok(Default::default());
        };
        if req.part.is_some()
            || grant.remote()
            || !loaded
                .project
                .resource
                .values()
                .any(|s| s.value.share == fastgate_workspace::config::keys::resource::Share::Run)
        {
            return Ok(Default::default());
        }
        let graph = Graph::<()>::select(&req.config.graph, req.targets, req.filter, req.fail_fast)
            .map_err(|target| {
                Diagnostic::error(&CANNOT_START, format!("missing resource consumer {target}"))
            })?;
        let services = RunServices::new(
            loaded,
            graph.nodes().cloned(),
            grant.memory(),
            true,
            req.filter,
        )
        .map_err(|why| Diagnostic::error(&CANNOT_START, why))?;
        Ok(Self {
            services,
            ..Default::default()
        })
    }

    pub(in crate::session::resources) fn block_admission(&mut self) {
        self.uncertain = true;
    }

    pub(in crate::session) fn acquire(
        &mut self,
        req: &Request<'_>,
        t: &In<'_>,
    ) -> Result<BTreeMap<String, SharedTicket>, ResourceFault> {
        if self.uncertain {
            return Err("resource retirement is unconfirmed on this grant".into());
        }
        if !self.services.active() {
            return Ok(Default::default());
        }
        if !self.faults.is_empty() || self.services.lost() {
            return Err("cannot borrow a failed shared service".into());
        }
        let (loaded, grant) = req.languages.resources.ok_or("missing resource grant")?;
        match self.services.claim(loaded, &id(t))? {
            Some(request) => {
                // A later service may fail after the first has started.
                self.sweep = true;
                self.borrowers.insert(t.name.to_owned());
                request.acquire(loaded, t.slice, grant)
            }
            None => Ok(Default::default()),
        }
    }

    /// Says that the run looked `leaf` up, so its start ended its older pass.
    pub(in crate::session) fn settled(&mut self, leaf: &str) {
        self.borrowers.remove(leaf);
    }

    pub(in crate::session) fn finished(&mut self, req: &Request<'_>, t: &In<'_>, gone: bool) {
        if self.services.active()
            && let Some((_, grant)) = req.languages.resources
        {
            self.uncertain |= !gone;
            if let Err(why) = self.services.release(grant, &id(t), gone) {
                self.faults.push(why.error(&CANNOT_START, str::to_owned));
            }
        }
    }

    pub(in crate::session) fn close(mut self, req: &Request<'_>) -> Vec<Diagnostic> {
        if self.services.active()
            && let Some((_, grant)) = req.languages.resources
            && let Err(why) = self.services.close(grant, !self.uncertain)
        {
            self.faults.push(why.error(&CANNOT_START, str::to_owned));
        }
        if self.sweep {
            let (retired, why) = fastgate_exec::process::native_case::finish_group(
                fastgate_exec::process::RETIREMENT_GRACE,
            );
            if retired != fastgate_exec::process::Retire::Clean || why.is_some() {
                self.faults.push(Diagnostic::error(
                    &CANNOT_START,
                    why.unwrap_or_else(|| "a shared resource left a live child".into()),
                ));
            }
        }
        if !self.faults.is_empty() && !self.borrowers.is_empty() {
            // Nobody knows since when they had no service they could rely on.
            let borrowers: Vec<&str> = self.borrowers.iter().map(String::as_str).collect();
            (req.mark)(&borrowers, Mark::Red { since: None });
        }
        self.faults
    }
}

fn id(t: &In<'_>) -> JobId {
    match t.part {
        Some(part) => JobId::Part {
            parent: part.parent.to_owned(),
            name: t.name.to_owned(),
        },
        None => JobId::Target(t.name.to_owned()),
    }
}

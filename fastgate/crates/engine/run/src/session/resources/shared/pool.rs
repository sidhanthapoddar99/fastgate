//! Shared ownership across a run, whether workers are local or supervised separately.
use super::{
    SharedService, SharedTicket,
    order::{self, Claims},
};
use crate::session::ResourceGrant;
use fastgate_workspace::config::{JobId, Loaded, keys::resource::Share};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct RunServices {
    claims: Option<Claims>,
    live: Vec<(String, SharedService)>,
    order: usize,
    lifetime: Duration,
    readiness: BTreeMap<String, Duration>,
    uncertain: bool,
}

impl RunServices {
    pub fn new(
        loaded: &Loaded,
        jobs: impl Iterator<Item = JobId>,
        slots: usize,
        fixed: bool,
    ) -> Result<Self, String> {
        if !loaded
            .project
            .resource
            .values()
            .any(|s| s.value.share == Share::Run)
        {
            return Ok(Self::default());
        }
        let mut lifetime = Duration::ZERO;
        let selected = order::requests(
            loaded,
            jobs.inspect(|id| {
                lifetime = lifetime.saturating_add(loaded.config.runs[id.run_name()].timeout);
            }),
        );
        if !selected.iter().any(|(_, claim)| !claim.shared.is_empty()) {
            return Ok(Self::default());
        }
        let mut readiness = BTreeMap::new();
        for (id, claim) in &selected {
            for name in &claim.shared {
                let max = readiness.entry(name.clone()).or_insert(Duration::ZERO);
                *max = (*max).max(loaded.config.runs[id.run_name()].timeout);
            }
        }
        let claims = Claims::new(selected, slots, fixed)?;
        Ok(Self {
            claims: Some(claims),
            lifetime,
            readiness,
            ..Default::default()
        })
    }

    pub fn includes(&self, id: &JobId) -> bool {
        self.claims.as_ref().is_some_and(|c| c.includes(id))
    }
    pub fn active(&self) -> bool {
        self.claims.is_some()
    }
    pub fn ready(&self) -> BTreeSet<JobId> {
        self.claims
            .as_ref()
            .map(|c| c.ready().into_iter().collect())
            .unwrap_or_default()
    }
    pub fn allows(&self, id: &JobId, allowed: &BTreeSet<JobId>) -> bool {
        self.claims
            .as_ref()
            .is_none_or(|c| !c.includes(id) || allowed.contains(id))
    }

    pub fn acquire(
        &mut self,
        loaded: &Loaded,
        parent: Option<&fastgate_exec::isolation::Unit>,
        grant: &dyn ResourceGrant,
        id: &JobId,
    ) -> Result<BTreeMap<String, SharedTicket>, String> {
        let mut tickets = BTreeMap::new();
        let Some(claims) = &mut self.claims else {
            return Ok(tickets);
        };
        if !claims.includes(id) {
            return Ok(tickets);
        }
        claims.begin(id)?;
        let run = &loaded.config.runs[id.run_name()];
        for name in &run.resources {
            if loaded.project.resource[name].value.share != Share::Run {
                continue;
            }
            let service = match self.live.iter().position(|(key, _)| key == name) {
                Some(i) => &self.live[i].1,
                None => {
                    let until = Instant::now()
                        .checked_add(self.lifetime)
                        .ok_or("resource deadline overflow")?;
                    let service = SharedService::start(
                        loaded,
                        name,
                        grant,
                        parent,
                        (until, self.readiness[name]),
                        self.order,
                    )?;
                    self.order += 1;
                    self.live.push((name.clone(), service));
                    &self.live.last().expect("just acquired").1
                }
            };
            if service.lost() {
                return Err(format!("shared resource {name} exited before launch"));
            }
            tickets.insert(name.clone(), service.ticket());
        }
        Ok(tickets)
    }

    pub fn lost(&self) -> bool {
        self.live.iter().any(|(_, s)| s.lost())
    }

    pub fn release(
        &mut self,
        grant: &dyn ResourceGrant,
        id: &JobId,
        gone: bool,
    ) -> Result<(), String> {
        let Some(claims) = &mut self.claims else {
            return Ok(());
        };
        self.uncertain |= !gone;
        let last = claims.remove(id);
        self.retire(grant, |name| last.contains(name))
    }

    pub fn close(&mut self, grant: &dyn ResourceGrant, safe: bool) -> Result<(), String> {
        self.uncertain |= !safe;
        self.retire(grant, |_| true)
    }

    fn retire(
        &mut self,
        grant: &dyn ResourceGrant,
        ready: impl Fn(&String) -> bool,
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        for index in (0..self.live.len()).rev() {
            if !ready(&self.live[index].0) {
                continue;
            }
            let (name, service) = self.live.remove(index);
            if let Err(why) = service.retire(grant, !self.uncertain) {
                failures.push(format!("shared resource {name}: {why}"));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join(". "))
        }
    }
}

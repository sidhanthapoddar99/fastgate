//! Track resource allocations beneath grants already charged to the machine.

use super::{Live, Reason};
use crate::model::{Registration, Ticket};
use crate::store::OutputDebit;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub(super) struct Children(BTreeMap<Registration, Account>);

#[derive(Clone, Debug)]
struct Account {
    project: String,
    checkout: PathBuf,
    parent: Option<Registration>,
    alone: bool,
    memory_grant: u64,
    threads: i64,
    memory: i128,
    children: bool,
    exclusive: Option<Registration>,
}

#[derive(Default)]
pub(super) struct ShareCredit {
    pub(super) project: (u32, u64),
    pub(super) checkout: (u32, u64),
}

impl Children {
    pub(super) fn from_live(leases: &[Live]) -> Self {
        let mut children = Self::default();
        for live in leases {
            let lease = &live.lease;
            children.insert(&lease.ticket, lease.grant.threads, lease.grant.memory);
        }
        for live in leases {
            let lease = &live.lease;
            children.debit(&lease.ticket, live.charged_threads(), lease.grant.memory);
        }
        children
    }

    pub(super) fn fit(
        &self,
        ticket: &Ticket,
        parent: &Registration,
        hard_max: u64,
    ) -> Result<i64, Reason> {
        let account = self.0.get(parent).ok_or_else(|| Reason::ParentGrant {
            run: parent.run.clone(),
        })?;
        if let Some(owner) = &account.exclusive {
            return Err(Reason::BehindAlone {
                run: owner.run.clone(),
            });
        }
        if ticket.ask.alone && (account.children || !account.alone) {
            return Err(Reason::RunsAlone);
        }
        let (threads, _) = account.remaining();
        let memory = (account.memory - i128::from(account.memory_grant.saturating_sub(hard_max)))
            .max(0) as u64;
        if ticket.ask.threads_min > threads {
            return Err(Reason::Threads {
                need: ticket.ask.threads_min,
                free: threads,
            });
        }
        if ticket.ask.memory > memory {
            return Err(Reason::Memory {
                need: ticket.ask.memory,
                free: memory,
            });
        }
        Ok(i64::from(threads))
    }

    /// Whether `ticket` is charged to the machine: no grant in this ledger holds it.
    pub(super) fn charges_machine(&self, ticket: &Ticket) -> bool {
        ticket
            .earlier_allocation_parent()
            .is_none_or(|parent| !self.0.contains_key(parent))
    }

    pub(super) fn has_ancestor(&self, ticket: &Ticket, parent: &Registration) -> bool {
        ticket.parent.as_ref() == Some(parent)
            || self
                .ancestors(ticket.parent.as_ref(), ticket.seq)
                .any(|(key, _)| key == parent)
    }

    pub(super) fn coverage(&self, ticket: &Ticket) -> (bool, bool) {
        self.covered(
            ticket.allocation_parent(),
            ticket.seq,
            &ticket.who.project,
            &ticket.who.worktree,
        )
    }

    pub(super) fn share_credit(&self, ticket: &Ticket) -> ShareCredit {
        let Some(account) = ticket
            .allocation_parent()
            .and_then(|parent| self.0.get(parent))
        else {
            return ShareCredit::default();
        };
        let remaining = account.remaining();
        let (project, checkout) = self.coverage(ticket);
        ShareCredit {
            project: if project { remaining } else { (0, 0) },
            checkout: if checkout { remaining } else { (0, 0) },
        }
    }

    pub(super) fn take(&mut self, ticket: &Ticket, threads: u32, memory: u64) {
        self.debit(ticket, threads, memory);
        self.insert(ticket, threads, memory);
    }

    pub(super) fn output_room(
        &mut self,
        debit: &OutputDebit,
        threads: i64,
        memory: i64,
    ) -> Option<(bool, bool)> {
        let parent = debit.parent.as_ref()?;
        let account = self.0.get_mut(parent)?;
        account.threads -= threads;
        account.memory -= i128::from(memory);
        Some(self.covered(Some(parent), u64::MAX, &debit.project, &debit.checkout))
    }

    fn covered(
        &self,
        parent: Option<&Registration>,
        seq: u64,
        project: &str,
        checkout: &Path,
    ) -> (bool, bool) {
        let mut ancestor_project = false;
        let mut ancestor_checkout = false;
        for (_, ancestor) in self.ancestors(parent, seq) {
            if ancestor.project == project {
                ancestor_project = true;
                ancestor_checkout |= ancestor.checkout == checkout;
            }
        }
        (ancestor_project, ancestor_checkout)
    }

    fn ancestors<'a>(
        &'a self,
        mut next: Option<&'a Registration>,
        mut seq: u64,
    ) -> impl Iterator<Item = (&'a Registration, &'a Account)> {
        // A child is registered after its parent. Even a damaged ledger cannot make this walk
        // follow a cycle.
        std::iter::from_fn(move || {
            let key = next?;
            if key.seq >= seq {
                return None;
            }
            let account = self.0.get(key)?;
            seq = key.seq;
            next = account.parent.as_ref();
            Some((key, account))
        })
    }

    fn insert(&mut self, ticket: &Ticket, threads: u32, memory: u64) {
        if !ticket.ask.claims_only() {
            self.0.insert(
                ticket.registration(),
                Account {
                    project: ticket.who.project.clone(),
                    checkout: ticket.who.worktree.clone(),
                    parent: ticket.allocation_parent().cloned(),
                    alone: ticket.ask.alone,
                    memory_grant: memory,
                    threads: i64::from(threads),
                    memory: i128::from(memory),
                    children: false,
                    exclusive: None,
                },
            );
        }
    }

    fn debit(&mut self, ticket: &Ticket, threads: u32, memory: u64) {
        if let Some(account) = ticket
            .allocation_parent()
            .and_then(|parent| self.0.get_mut(parent))
        {
            account.threads -= i64::from(threads);
            account.memory -= i128::from(memory);
            account.children = true;
            if ticket.ask.alone {
                account.exclusive = Some(ticket.registration());
            }
        }
    }
}

impl Account {
    fn remaining(&self) -> (u32, u64) {
        (self.threads.max(0) as u32, self.memory.max(0) as u64)
    }
}

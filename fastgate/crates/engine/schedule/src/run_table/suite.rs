//! The processes of a suite that starts them one by one, each on a slot of its own.

use super::{Answer, Room, Table};

impl Table {
    /// The suite of `member` goes on with `wanted` processes, which take at most `each` bytes. The
    /// slots beyond them go back, all but one: its worker holds that until it ends, for what it still
    /// does. It gets more only where nothing else of the run waits, because a process of a suite may
    /// run for long and would keep its slot from a case or from a suite in line.
    pub(super) fn processes(
        &mut self,
        member: &str,
        (wanted, each): (u32, u64),
    ) -> Result<Answer, String> {
        let each = self.allowance.charge(each);
        let spare = self.spare(each);
        let room = self.suites.get_mut(member);
        let room = room.ok_or("a suite that holds nothing asked for more")?;
        let had = room.slots;
        let slots = wanted.max(1).min(had.saturating_add(spare));
        if slots != had {
            let more = u64::from(slots.saturating_sub(had)).saturating_mul(each);
            let most = u64::from(slots).saturating_mul(each);
            (room.slots, room.bytes) = (slots, room.bytes.saturating_add(more).min(most));
        }
        match wanted > slots {
            true => self.wishes.insert(member.to_owned()),
            false => self.wishes.remove(member),
        };
        self.within();
        Ok(Answer::Granted(Room {
            slots,
            ..Room::default()
        }))
    }

    /// How many processes of `each` bytes could start now that no other work waits for.
    fn spare(&self, each: u64) -> u32 {
        if !self.line.is_empty() || !self.waiting.is_empty() {
            return 0;
        }
        let free = self.free(true);
        let slots = free.slots.saturating_sub(self.rust_kept());
        let fit = free.bytes.checked_div(each).unwrap_or(u64::MAX);
        slots.min(u32::try_from(fit).unwrap_or(u32::MAX))
    }

    /// The slots that each suite holds.
    pub fn suites(&self) -> impl Iterator<Item = (&str, u32)> {
        let suites = self.suites.iter();
        suites.map(|(member, room)| (member.as_str(), room.slots))
    }

    /// Whether a suite has work for one more process than it may start.
    pub fn wishes(&self) -> bool {
        !self.wishes.is_empty()
    }
}

impl Table {
    /// Resize a compiler row that can yield its cores to other checks. Offer
    /// only jobs paid in full. A job in flight keeps its memory and its slot
    /// until the tool returns its token, even above the new width.
    pub fn compiler_row(
        &mut self,
        member: &str,
        each: u64,
        wanted: u32,
        change: impl FnOnce(u32) -> u32,
    ) -> Option<u32> {
        let free = self.free(true);
        let row = self.suites.get_mut(member)?;
        let bytes = row.bytes.saturating_add(free.bytes);
        let fit = u32::try_from(bytes.checked_div(each)?).unwrap_or(u32::MAX);
        let slots = if row.slots > 0 {
            free.slots.saturating_add(row.slots)
        } else {
            self.slots
        };
        let jobs = change(wanted.min(slots).min(fit).max(1));
        if row.slots > 0 {
            row.slots = jobs;
        }
        row.bytes = each.saturating_mul(jobs.into()).min(bytes);
        Some(jobs)
    }
}

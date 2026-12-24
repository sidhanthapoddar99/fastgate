//! How the judge writes down what it is told.

use super::Judge;
use crate::model::*;
use rusqlite::{ToSql, params};

impl Judge {
    pub(super) fn seq(&self) -> Seq {
        self.run("update counter set seq = seq + 1", []);
        Seq(self.one("select seq from counter", []).expect("a counter") as u64)
    }

    /// The number of the row with `print`, which is made by `make` when there is none.
    pub(super) fn number(&self, table: &str, print: Print, make: impl FnOnce(u32)) -> u32 {
        let known = format!("select id from {table} where print = ?1");
        if let Some(id) = self.one(&known, [print.0]) {
            return id as u32;
        }
        let next = format!("select count(*) from {table}");
        let id = self.one(&next, []).expect("a count") as u32;
        make(id);
        id
    }

    pub(super) fn link(&self, name: Name, way: &str, to: u32) {
        self.run(
            "insert or ignore into link values (?1, ?2, ?3)",
            params![name.0, way, to],
        );
    }

    pub(super) fn red(&self, scope: Print) {
        let seq = self.seq();
        self.run(
            "insert into scope values (?1, ?2) on conflict do update set last_red = ?2",
            params![scope.0, seq.0],
        );
    }

    pub(super) fn put_things(&self, piece: &Piece, added: &mut Added) {
        for n in &piece.names {
            let id = self.number("name", n.print, |id| {
                let row = params![id, n.kind, n.print.0, n.text];
                self.run("insert into name values (?1, ?2, ?3, ?4, 0)", row);
            });
            added.names.push(Name(id));
        }
        for s in &piece.sets {
            let id = self.number("name_set", s.print, |id| {
                self.run(
                    "insert into name_set values (?1, ?2)",
                    params![id, s.print.0],
                );
                for e in &s.entries {
                    let row = params![id, e.role, e.name.0];
                    self.run("insert into entry values (?1, ?2, ?3)", row);
                }
            });
            added.sets.push(NameSet(id));
        }
        for d in &piece.details {
            let id = self.number("detail", d.print, |id| {
                let row = params![id, d.print.0, d.version, d.bytes];
                self.run("insert into detail values (?1, ?2, ?3, ?4)", row);
            });
            added.details.push(Detail(id));
        }
        for &(name, set) in &piece.groups {
            self.link(name, "read", set.0);
        }
        for s in &piece.snapshots {
            let id = self
                .one("select count(*) from snapshot", [])
                .expect("a count") as u32;
            let row = params![id, s.parent.map(|p| p.0)];
            self.run("insert into snapshot values (?1, ?2)", row);
            for (name, content) in &s.files {
                let row = params![id, name.0, content.0];
                self.run(
                    "insert or replace into snapshot_file values (?1, ?2, ?3)",
                    row,
                );
            }
            added.snapshots.push(Snapshot(id));
        }
    }

    /// Whether the outcome may still be told: its attempt is open, and nothing newer than its start
    /// speaks against it.
    fn in_time(&self, attempt: &Attempt) -> bool {
        let sql = "select 1 from attempt a join work w on w.print = a.work
            join scope s on s.print = a.scope join name n on n.id = w.name
            where a.started = ?1 and a.work = ?2 and a.open
              and a.started > s.last_red and a.started > n.withdrawn";
        self.one(sql, params![attempt.started.0, attempt.work.0])
            .is_some()
    }

    pub(super) fn end(&self, end: &End, added: &mut Added) {
        let Attempt {
            work,
            scope,
            started,
        } = end.attempt;
        let in_time = self.in_time(&end.attempt);
        let sql = "update attempt set open = 0 where started = ?1 and work = ?2 and open";
        let was_open = self.run(sql, params![started.0, work.0]) == 1;
        match &end.how {
            How::Judged(o) if o.state == State::Green && !in_time => {
                added.refused.push(end.attempt);
                if was_open {
                    self.seq();
                }
            }
            How::Judged(outcome) => {
                let seq = match outcome.state {
                    State::Green => self.seq(),
                    State::Red | State::Flaky => {
                        self.red(scope);
                        Seq(self.one("select seq from counter", []).expect("a counter") as u64)
                    }
                };
                self.outcome(work, started, seq, outcome);
            }
            How::Lost if was_open => self.red(scope),
            How::Stopped if was_open => {
                self.seq();
            }
            How::Lost | How::Stopped => {}
        }
    }

    /// As a green end, but nobody asks whether its attempt is still open.
    pub(super) fn waited(&self, waiting: &Waiting, added: &mut Added) {
        let Attempt { work, started, .. } = waiting.attempt;
        let sql = "select 1 from attempt a join work w on w.print = a.work
            join scope s on s.print = a.scope join name n on n.id = w.name
            where a.started = ?1 and a.work = ?2
              and a.started > s.last_red and a.started > n.withdrawn";
        if self.one(sql, params![started.0, work.0]).is_none() {
            added.refused.push(waiting.attempt);
            return;
        }
        let sql = "update attempt set open = 0 where started = ?1 and work = ?2";
        self.run(sql, params![started.0, work.0]);
        self.outcome(work, started, self.seq(), &waiting.outcome);
    }

    fn outcome(&self, work: Print, started: Seq, seq: Seq, o: &Outcome) {
        let row: [&dyn ToSql; 13] = [
            &seq.0,
            &work.0,
            &started.0,
            &o.proof.0,
            &o.asked.0,
            &o.reads.0,
            &o.found.map(|f| f.names.0),
            &o.found.map(|f| f.complete),
            &(o.state as u8),
            &(o.run as i64),
            &(o.at as i64),
            &o.tied.0,
            &o.snapshot.map(|s| s.0),
        ];
        let sql = "insert into outcome values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)";
        self.run(sql, &row[..]);
        let owner = "select name from work where print = ?1";
        let name = Name(self.one(owner, [work.0]).expect("a known work") as u32);
        self.link(name, "read", o.reads.0);
        if let Some(found) = o.found {
            self.link(name, "found", found.names.0);
        }
        for (place, (output, content)) in o.made.iter().enumerate() {
            let row = params![seq.0, place, output.0, content.0];
            self.run("insert into made values (?1, ?2, ?3, ?4)", row);
            self.link(name, "made", output.0);
        }
        for (place, (role, detail)) in o.details.iter().enumerate() {
            let row = params![seq.0, place, role, detail.0];
            self.run("insert into has_detail values (?1, ?2, ?3, ?4)", row);
        }
    }

    pub(super) fn start(&self, start: &Start) -> Attempt {
        let Start {
            work,
            name,
            scope,
            run,
        } = *start;
        let started = self.seq();
        self.run(
            "insert or ignore into work values (?1, ?2, ?3)",
            params![work.0, name.0, scope.0],
        );
        self.run("insert or ignore into scope values (?1, 0)", [scope.0]);
        self.run(
            "insert into attempt values (?1, ?2, ?3, ?4, 1)",
            params![started.0, work.0, scope.0, run as i64],
        );
        Attempt {
            work,
            scope,
            started,
        }
    }
}

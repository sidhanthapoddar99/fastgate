//! The same calls over `SQLite`, with the rules written as queries. It shares no code with the
//! graph, so an answer that both give is not one mistake made twice.

mod told;

use crate::model::*;
use crate::{Answer, Folded, RunGraph};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::{BTreeSet, HashMap};

pub(in crate::tests) struct Judge(Connection);

type Sql<T> = rusqlite::Result<T>;

fn print(row: &Row<'_>, at: usize) -> Sql<Print> {
    row.get(at).map(Print)
}

fn state(n: u8) -> State {
    [State::Green, State::Red, State::Flaky][usize::from(n)]
}

/// The greens of a work that count, and of those that say the same the one that started last.
const PROOFS: &str = "
    with counting as (
        select o.* from outcome o join work w on w.print = o.work
        join scope s on s.print = w.scope join name n on n.id = w.name
        where o.work = ?1 and o.state = 0 and o.complete is not 0
          and o.started > s.last_red and o.started > n.withdrawn)
    select * from counting c where not exists (
        select 1 from counting d where d.proof = c.proof and d.asked = c.asked and d.tied = c.tied
        and d.started > c.started)
    order by seq";

impl Judge {
    pub(in crate::tests) fn new() -> Self {
        let sql = Connection::open_in_memory().expect("a store in memory");
        sql.execute_batch(include_str!("judge.sql"))
            .expect("the tables");
        Self(sql)
    }

    fn run(&self, sql: &str, with: impl rusqlite::Params) -> usize {
        self.0
            .prepare_cached(sql)
            .expect("a query")
            .execute(with)
            .expect("a change")
    }

    fn all<T>(
        &self,
        sql: &str,
        with: impl rusqlite::Params,
        row: impl FnMut(&Row<'_>) -> Sql<T>,
    ) -> Vec<T> {
        let mut query = self.0.prepare_cached(sql).expect("a query");
        let rows = query.query_map(with, row).expect("an answer");
        rows.collect::<Sql<_>>().expect("whole rows")
    }

    fn one(&self, sql: &str, with: impl rusqlite::Params) -> Option<i64> {
        let mut query = self.0.prepare_cached(sql).expect("a query");
        let found = query.query_row(with, |r| r.get::<_, Option<i64>>(0));
        found.optional().expect("an answer").flatten()
    }

    /// How many names, sets, details and snapshots there are, and the last place in the order.
    pub(in crate::tests) fn counts(&self) -> ([u32; 4], Seq) {
        let count = |table: &str| self.one(&format!("select {table}"), []).expect("a count") as u32;
        let tables = ["name", "name_set", "detail", "snapshot"];
        let counts = tables.map(|table| count(&format!("count(*) from {table}")));
        (counts, Seq(u64::from(count("seq from counter"))))
    }

    fn proof(&self, row: &Row<'_>) -> Sql<Proof> {
        let seq: u64 = row.get("seq")?;
        let found: Option<u32> = row.get("found")?;
        let complete: Option<bool> = row.get("complete")?;
        let outcome = Outcome {
            proof: Print(row.get("proof")?),
            asked: Print(row.get("asked")?),
            reads: NameSet(row.get("reads")?),
            found: found.map(|names| Found {
                names: NameSet(names),
                complete: complete == Some(true),
            }),
            state: state(row.get("state")?),
            run: row.get::<_, i64>("run")? as u64,
            at: row.get::<_, i64>("at")? as u64,
            tied: Print(row.get("tied")?),
            snapshot: row.get::<_, Option<u32>>("snapshot")?.map(Snapshot),
            made: self.all(
                "select name, content from made where outcome = ?1 order by place",
                [seq],
                |r| Ok((Name(r.get(0)?), print(r, 1)?)),
            ),
            details: self.all(
                "select role, detail from has_detail where outcome = ?1 order by place",
                [seq],
                |r| Ok((r.get(0)?, Detail(r.get(1)?))),
            ),
        };
        Ok(Proof {
            outcome,
            started: Seq(row.get("started")?),
            seq: Seq(seq),
        })
    }

    fn work(&self, work: Print) -> Option<Work> {
        let sql = "select w.name, w.scope, s.last_red, n.withdrawn from work w
            join scope s on s.print = w.scope join name n on n.id = w.name where w.print = ?1";
        let mut found = self.all(sql, [work.0], |r| {
            Ok(Work {
                name: Name(r.get(0)?),
                scope: print(r, 1)?,
                last_red: Seq(r.get(2)?),
                withdrawn: Seq(r.get(3)?),
                open: Vec::new(),
                proofs: self.all(PROOFS, [work.0], |r| self.proof(r)),
                last: self
                    .all(
                        "select * from outcome where work = ?1 order by seq desc limit 1",
                        [work.0],
                        |r| self.proof(r),
                    )
                    .pop(),
            })
        });
        let mut found = found.pop()?;
        let sql =
            "select started, work, run from attempt where scope = ?1 and open order by started";
        found.open = self.all(sql, [found.scope.0], |r| {
            Ok(Open {
                started: Seq(r.get(0)?),
                work: print(r, 1)?,
                run: r.get::<_, i64>(2)? as u64,
            })
        });
        Some(found)
    }
}

impl RunGraph for Judge {
    fn add(&mut self, piece: &Piece) -> Answer<Added> {
        let mut added = Added::default();
        self.run("savepoint piece", []);
        self.put_things(piece, &mut added);
        for name in &piece.withdrawn {
            let seq = self.seq();
            let row = params![name.0, seq.0];
            self.run("update name set withdrawn = ?2 where id = ?1", row);
        }
        for &scope in &piece.reds {
            self.red(scope);
        }
        for end in &piece.ends {
            self.end(end, &mut added);
        }
        for waiting in &piece.waited {
            self.waited(waiting, &mut added);
        }
        added.attempts = piece.starts.iter().map(|s| self.start(s)).collect();
        for w in &piece.worktrees {
            let sql =
                "insert into worktree values (?1, ?2) on conflict do update set snapshot = ?2";
            self.run(sql, params![w.path.0, w.snapshot.0]);
            for (name, work) in &w.used {
                let row = params![w.path.0, name.0, work.0];
                self.run("insert or replace into used values (?1, ?2, ?3)", row);
            }
        }
        self.run("release piece", []);
        Ok(added)
    }

    fn find(&mut self, works: &[Print]) -> Answer<Vec<Option<Work>>> {
        Ok(works.iter().map(|&w| self.work(w)).collect())
    }

    /// Written out once more as one query, and not made from `find`.
    fn accept(&mut self, chosen: &[Chosen]) -> Answer<Vec<bool>> {
        let sql = "select 1 from outcome o join work w on w.print = o.work
            join scope s on s.print = w.scope join name n on n.id = w.name
            where o.work = ?1 and o.proof = ?2 and o.asked = ?3 and o.state = 0
              and o.complete is not 0 and o.started > max(s.last_red, n.withdrawn)
              and not exists (select 1 from attempt a where a.open and a.scope = w.scope
                              and a.started is not ?4)";
        let holds = |c: &Chosen| {
            let mine = c.mine.map_or(Value::Null, |m| Value::Integer(m.0 as i64));
            self.one(sql, params![c.work.0, c.proof.0, c.asked.0, mine])
                .is_some()
        };
        Ok(chosen.iter().map(holds).collect())
    }

    fn entries(&mut self, set: NameSet) -> Answer<Vec<Entry>> {
        let sql = "select distinct role, name from entry where name_set = ?1 order by role, name";
        Ok(self.all(sql, [set.0], |r| {
            Ok(Entry {
                role: r.get(0)?,
                name: Name(r.get(1)?),
            })
        }))
    }

    fn detail(&mut self, detail: Detail) -> Answer<(u16, Vec<u8>)> {
        let sql = "select version, bytes from detail where id = ?1";
        let mut found = self.all(sql, [detail.0], |r| Ok((r.get(0)?, r.get(1)?)));
        Ok(found.pop().expect("a detail that was given out"))
    }

    fn numbers(&mut self, names: &[Print]) -> Answer<Vec<Option<Name>>> {
        let number = |p: &Print| self.one("select id from name where print = ?1", [p.0]);
        let names = names.iter().map(|p| number(p).map(|id| Name(id as u32)));
        Ok(names.collect())
    }

    fn text(&mut self, name: Name) -> Answer<(u8, Vec<u8>)> {
        let sql = "select kind, text from name where id = ?1";
        let mut found = self.all(sql, [name.0], |r| Ok((r.get(0)?, r.get(1)?)));
        Ok(found.pop().expect("a name that was given out"))
    }

    fn walk(&mut self, from: &[Name], way: Way) -> Answer<Vec<Name>> {
        let mut hangs: HashMap<u32, Vec<u32>> = HashMap::new();
        for (upper, lower) in self.all("select upper, lower from hangs", [], |r| {
            Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?))
        }) {
            let (from, to) = match way {
                Way::Up => (lower, upper),
                Way::Down => (upper, lower),
            };
            hangs.entry(from).or_default().push(to);
        }
        let mut reached: BTreeSet<Name> = BTreeSet::new();
        let mut next: Vec<u32> = from.iter().map(|name| name.0).collect();
        while let Some(name) = next.pop() {
            if reached.insert(Name(name)) {
                next.extend(hangs.get(&name).into_iter().flatten());
            }
        }
        Ok(reached.into_iter().collect())
    }

    fn worktrees(&mut self) -> Answer<Vec<Worktree>> {
        let sql = "select path, snapshot from worktree order by path";
        Ok(self.all(sql, [], |r| {
            let path = print(r, 0)?;
            let used = "select name, work from used where path = ?1 order by name";
            Ok(Worktree {
                path,
                snapshot: Snapshot(r.get(1)?),
                used: self.all(used, [path.0], |r| Ok((Name(r.get(0)?), print(r, 1)?))),
            })
        }))
    }

    fn contents(&mut self, at: Snapshot) -> Answer<Vec<(Name, Print)>> {
        let sql = "with recursive line (id, depth) as (values (?1, 0) union all
                select s.parent, l.depth + 1 from line l join snapshot s on s.id = l.id
                where s.parent is not null)
            select f.name, f.content, min(l.depth) from line l
            join snapshot_file f on f.snapshot = l.id group by f.name order by f.name";
        let mut files = self.all(sql, [at.0], |r| Ok((Name(r.get(0)?), print(r, 1)?)));
        files.retain(|(_, content)| *content != Print::ABSENT);
        Ok(files)
    }

    fn fold(&mut self, _: &dyn Fn() -> bool) -> Answer<Folded> {
        Ok(Folded::Done)
    }
}

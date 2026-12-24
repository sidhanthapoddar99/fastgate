//! The table: what each list says, and what was read from each lockfile. SQLite in WAL mode lets
//! every check read while one refresh writes, and shows a list's change whole or not at all.

use super::changes::moment;
use super::record::{Advisory, Affected, Kind, Versions};
use crate::check::Match;
use crate::language::Language;
use crate::lockfile::{Lock, Summary};
use crate::severity::Severity;
use fastgate_store::{Area, Home};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

/// The form of the table. Another form is another file, so two fastgates on one machine never read
/// each other's.
const FILE: &str = "list-v1.sqlite";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS list (
    language TEXT PRIMARY KEY,
    generation INTEGER NOT NULL DEFAULT 0,
    refreshed_ms INTEGER, tried_ms INTEGER, full_ms INTEGER,
    error TEXT, etag TEXT,
    malware INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS advisory (
    number INTEGER PRIMARY KEY,
    language TEXT NOT NULL, id TEXT NOT NULL,
    aliases TEXT NOT NULL, modified TEXT NOT NULL, title TEXT NOT NULL,
    severity TEXT, kind TEXT NOT NULL,
    UNIQUE (language, id)
);
CREATE TABLE IF NOT EXISTS affected (
    language TEXT NOT NULL, name TEXT NOT NULL,
    advisory INTEGER NOT NULL, versions TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS affected_name ON affected (language, name);
CREATE INDEX IF NOT EXISTS affected_advisory ON affected (advisory);
CREATE TABLE IF NOT EXISTS lockfile (
    key TEXT PRIMARY KEY,
    language TEXT NOT NULL, summary TEXT NOT NULL, packages TEXT NOT NULL,
    generation INTEGER NOT NULL, matches TEXT NOT NULL,
    used_ms INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS project (
    root TEXT PRIMARY KEY, name TEXT NOT NULL,
    checked_ms INTEGER NOT NULL, noted TEXT NOT NULL
) WITHOUT ROWID;
";

/// How long the first opening and a refresh wait for another writer. A check never waits.
const PATIENCE: Duration = Duration::from_secs(10);

/// A lockfile no check read for this long is forgotten.
const FORGOTTEN_MS: u64 = 60 * 24 * 60 * 60 * 1000;

type Sql<T> = rusqlite::Result<T>;

/// The table of this machine.
pub struct Table {
    conn: Connection,
}

/// Where one language's list stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListState {
    /// Goes up with every change of the list. 0 means that nothing was ever read.
    pub(crate) generation: u64,
    /// The last time the list was as its source had it.
    pub refreshed_ms: Option<u64>,
    pub tried_ms: Option<u64>,
    pub(crate) full_ms: Option<u64>,
    /// Why the last try failed.
    pub error: Option<String>,
    pub(crate) etag: Option<String>,
    /// Whether it holds the records of malicious packages.
    pub malware: bool,
    /// Records this fastgate could not read.
    pub unread: u64,
}

/// One advisory as the table keeps it, without its ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub language: Language,
    pub id: String,
    pub aliases: Vec<String>,
    pub title: String,
    pub severity: Option<Severity>,
    pub kind: Kind,
}

/// Every file of the table, for a clear and a count.
fn files(home: &Home) -> [PathBuf; 3] {
    let at = |end: &str| (home.path(Area::Vulnerabilities)).join(format!("{FILE}{end}"));
    [at(""), at("-wal"), at("-shm")]
}

/// Removes the table, after a refresh that runs now. The next refresh reads the lists again.
pub fn clear(home: &Home) -> Result<(), String> {
    let _turn = super::refresh::turn(home)?;
    for file in files(home) {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{} could not be removed: {e}", file.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

impl Table {
    /// Opens the table, made when it is not there.
    pub fn open(home: &Home) -> Result<Self, String> {
        let [path, ..] = files(home);
        if let Some(full) = path.parent().and_then(fastgate_base::fs::mapped::refused) {
            return Err(format!("{} could not be opened: {full}", path.display()));
        }
        let open = || -> Sql<Self> {
            let conn = Connection::open(&path)?;
            conn.busy_timeout(PATIENCE)?;
            let made: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
            if made == 0 {
                conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
                conn.execute_batch(&format!(
                    "BEGIN IMMEDIATE; {SCHEMA} PRAGMA user_version = 1; COMMIT;"
                ))?;
            }
            conn.pragma_update(None, "synchronous", "NORMAL")?;
            // A whole list goes through the log once. This gives its room back.
            conn.pragma_update(None, "journal_size_limit", 1 << 20)?;
            Ok(Self { conn })
        };
        open().map_err(|e| format!("{} could not be opened: {e}", path.display()))
    }

    /// The bytes the table takes on disk.
    pub fn size(home: &Home) -> u64 {
        let size = |file: &PathBuf| std::fs::metadata(file).map_or(0, |file| file.len());
        files(home).iter().map(size).sum()
    }

    /// The table's main file.
    pub fn file(home: &Home) -> PathBuf {
        let [path, ..] = files(home);
        path
    }

    /// Where the list of `language` stands. `None` when no project here needed it yet.
    pub fn state(&self, language: Language) -> Result<Option<ListState>, String> {
        let read = |row: &Row<'_>| {
            Ok(ListState {
                generation: row.get(0)?,
                refreshed_ms: row.get(1)?,
                tried_ms: row.get(2)?,
                full_ms: row.get(3)?,
                error: row.get(4)?,
                etag: row.get(5)?,
                malware: row.get(6)?,
                unread: row.get(7)?,
            })
        };
        let sql = "SELECT generation, refreshed_ms, tried_ms, full_ms, error, etag, malware, unread
                   FROM list WHERE language = ?1";
        let state = self.conn.query_row(sql, [language.id()], read).optional();
        state.map_err(unread)
    }

    /// The languages that projects on this machine use.
    pub fn languages(&self) -> Result<Vec<Language>, String> {
        let read = || -> Sql<Vec<String>> {
            let mut asked = self.conn.prepare("SELECT language FROM list")?;
            asked.query_map([], |row| row.get(0))?.collect()
        };
        let ids = read().map_err(unread)?;
        Ok(ids.iter().filter_map(|id| Language::named(id)).collect())
    }

    /// Notes that a project here uses these languages, so a refresh reads their lists.
    pub(crate) fn want(&mut self, languages: &[Language]) -> Result<(), String> {
        self.write(|tx| wanted(tx, languages))
    }

    /// As [`Table::want`] for a check, which leaves it to the next one while a refresh writes.
    pub(crate) fn meets(&mut self, languages: &[Language]) {
        self.try_write(|tx| wanted(tx, languages));
    }

    /// Notes that a refresh of these lists began. A try later than the last success is one that
    /// runs, failed or was stopped, and [`super::refresh::Every::due`] waits after each.
    pub(crate) fn began(&mut self, languages: &[Language], now: u64) -> Result<(), String> {
        self.write(|tx| {
            for language in languages {
                let sql = "UPDATE list SET tried_ms = ?2 WHERE language = ?1";
                tx.execute(sql, params![language.id(), now])?;
            }
            Ok(())
        })
    }

    /// Runs `write` in one transaction: all of it happens, or none of it.
    fn write<T>(&mut self, write: impl FnOnce(&Transaction<'_>) -> Sql<T>) -> Result<T, String> {
        let run = || -> Sql<T> {
            let tx = (self.conn).transaction_with_behavior(TransactionBehavior::Immediate)?;
            let done = write(&tx)?;
            tx.commit()?;
            Ok(done)
        };
        run().map_err(|e| format!("the list of vulnerabilities could not be written: {e}"))
    }

    /// Notes a try that failed. The list stays as it was.
    pub(crate) fn failed(&mut self, language: Language, now: u64, why: &str) -> Result<(), String> {
        self.write(|tx| {
            let sql = "UPDATE list SET tried_ms = ?2, error = ?3 WHERE language = ?1";
            tx.execute(sql, params![language.id(), now, why]).map(drop)
        })
    }

    /// Puts a whole list in the place of the old one.
    pub(crate) fn replace(
        &mut self,
        language: Language,
        now: u64,
        list: &super::archive::Records,
        etag: Option<&str>,
        malware: bool,
    ) -> Result<(), String> {
        self.write(|tx| {
            for table in ["affected", "advisory"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE language = ?1"),
                    [language.id()],
                )?;
            }
            insert(tx, language, &list.advisories)?;
            tx.execute(
                "UPDATE list SET generation = generation + 1, refreshed_ms = ?2, tried_ms = ?2,
                    full_ms = ?2, error = NULL, etag = ?3, malware = ?4, unread = ?5
                 WHERE language = ?1",
                params![language.id(), now, etag, malware, list.unread as u64],
            )?;
            Ok(())
        })?;
        // The log holds the whole list now. Folding it in frees its room; a reader that still
        // holds the old list only puts that off.
        drop(self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"));
        Ok(())
    }

    /// Puts the changed records in. `whole` says that the source has no other whole list either.
    pub(crate) fn change(
        &mut self,
        language: Language,
        now: u64,
        changed: &[Advisory],
        whole: bool,
    ) -> Result<(), String> {
        self.write(|tx| {
            for advisory in changed {
                let ours = params![language.id(), advisory.id];
                let sql = "DELETE FROM affected WHERE advisory IN
                           (SELECT number FROM advisory WHERE language = ?1 AND id = ?2)";
                tx.execute(sql, ours)?;
                tx.execute("DELETE FROM advisory WHERE language = ?1 AND id = ?2", ours)?;
            }
            insert(tx, language, changed)?;
            tx.execute(
                "UPDATE list SET generation = generation + ?3, refreshed_ms = ?2, tried_ms = ?2,
                    full_ms = CASE WHEN ?4 THEN ?2 ELSE full_ms END, error = NULL
                 WHERE language = ?1",
                params![language.id(), now, !changed.is_empty(), whole],
            )?;
            Ok(())
        })
    }

    /// The time of the last change of each record, by ID.
    pub(crate) fn known(&self, language: Language) -> Result<HashMap<String, String>, String> {
        let read = || -> Sql<_> {
            let sql = "SELECT id, modified FROM advisory WHERE language = ?1";
            let mut asked = self.conn.prepare(sql)?;
            asked
                .query_map([language.id()], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        };
        read().map_err(unread)
    }

    /// What the list says of one package, by its name in the registry's own spelling.
    pub(crate) fn about(
        &self,
        language: Language,
        name: &str,
    ) -> Result<Vec<(Detail, Versions)>, String> {
        let read = || -> Sql<Vec<_>> {
            let sql = "SELECT a.language, a.id, a.aliases, a.title, a.severity, a.kind, f.versions
                       FROM affected f JOIN advisory a ON a.number = f.advisory
                       WHERE f.language = ?1 AND f.name = ?2";
            let mut asked = self.conn.prepare_cached(sql)?;
            asked
                .query_map([language.id(), name], |row| {
                    Ok((detail(row)?, json(&row.get::<_, String>(6)?)?))
                })?
                .collect()
        };
        read().map_err(unread)
    }

    /// Shows this table one state of the lists until [`Table::release`], also while a refresh
    /// changes them.
    pub(crate) fn hold(&self) -> Result<(), String> {
        self.conn.execute_batch("BEGIN").map_err(unread)
    }

    pub(crate) fn release(&self) -> Result<(), String> {
        self.conn.execute_batch("COMMIT").map_err(unread)
    }

    /// The advisory called `id`, in any language that has it.
    pub fn find(&self, id: &str) -> Result<Vec<Detail>, String> {
        if id.is_empty() || id.contains(' ') {
            return Ok(Vec::new());
        }
        let read = || -> Sql<Vec<_>> {
            let sql = "SELECT language, id, aliases, title, severity, kind FROM advisory
                       WHERE id = ?1 COLLATE NOCASE
                       OR instr(' ' || lower(aliases) || ' ', ' ' || lower(?1) || ' ') > 0";
            let mut asked = self.conn.prepare(sql)?;
            asked.query_map([id], detail)?.collect()
        };
        read().map_err(unread)
    }

    /// The severity another record of the same list gives, by its ID.
    pub(crate) fn severity(
        &self,
        language: Language,
        id: &str,
    ) -> Result<Option<Severity>, String> {
        let sql = "SELECT severity FROM advisory WHERE language = ?1 AND id = ?2";
        let read = || -> Sql<Option<Option<String>>> {
            let mut asked = self.conn.prepare_cached(sql)?;
            asked
                .query_row([language.id(), id], |row| row.get(0))
                .optional()
        };
        let word = read().map_err(unread)?.flatten();
        Ok(word.as_deref().and_then(Severity::named))
    }

    /// What was read from the lockfile of this key, and its matches when they were made with the
    /// list as it is.
    pub(crate) fn kept(&self, key: &str, generation: u64) -> Result<Option<Kept>, String> {
        let read = |row: &Row<'_>| {
            let same = row.get::<_, u64>(1)? == generation;
            let matches = match same {
                true => Some(json(&row.get::<_, String>(2)?)?),
                false => None,
            };
            Ok(Kept {
                summary: json(&row.get::<_, String>(0)?)?,
                matches,
                used_ms: row.get(3)?,
            })
        };
        let sql = "SELECT summary, generation, matches, used_ms FROM lockfile WHERE key = ?1";
        let kept = self.conn.query_row(sql, [key], read).optional();
        kept.map_err(unread)
    }

    /// The packages of the kept lockfile of this key, which only a match needs.
    pub(crate) fn packages(&self, key: &str) -> Result<Lock, String> {
        let sql = "SELECT packages FROM lockfile WHERE key = ?1";
        let read = |row: &Row<'_>| json(&row.get::<_, String>(0)?);
        self.conn.query_row(sql, [key], read).map_err(unread)
    }

    /// Notes that the lockfiles of these keys are still in use, once a day.
    pub(crate) fn used(&mut self, keys: &[&str], now: u64) {
        if keys.is_empty() {
            return;
        }
        self.try_write(|tx| {
            for key in keys {
                tx.execute(
                    "UPDATE lockfile SET used_ms = ?2 WHERE key = ?1",
                    params![key, now],
                )?;
            }
            Ok(())
        });
    }

    /// Writes what the next check would write too, so it never waits for another writer.
    fn try_write(&mut self, write: impl FnOnce(&Transaction<'_>) -> Sql<()>) {
        if self.conn.busy_timeout(Duration::ZERO).is_ok() {
            drop(self.write(write));
        }
        drop(self.conn.busy_timeout(PATIENCE));
    }

    /// When the checkout at `root` was checked last, and what was noted of it.
    pub(crate) fn noted(&self, root: &str) -> Result<Option<(u64, String)>, String> {
        let sql = "SELECT checked_ms, noted FROM project WHERE root = ?1";
        let read = |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?));
        let noted = self.conn.query_row(sql, [root], read).optional();
        noted.map_err(unread)
    }

    /// Every checkout with its project's name, the one checked last first.
    pub(crate) fn every_noted(&self) -> Result<Vec<(String, String, u64, String)>, String> {
        let read = || -> Sql<Vec<_>> {
            let sql = "SELECT root, name, checked_ms, noted FROM project ORDER BY checked_ms DESC";
            let mut asked = self.conn.prepare(sql)?;
            let row = |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
            asked.query_map([], row)?.collect()
        };
        read().map_err(unread)
    }

    /// The checkouts that were checked: each one's project, its folder and when.
    pub(crate) fn checkouts(&self) -> Result<Vec<(String, String, u64)>, String> {
        let read = || -> Sql<Vec<_>> {
            let mut asked = self
                .conn
                .prepare("SELECT name, root, checked_ms FROM project")?;
            let row = |row: &Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
            asked.query_map([], row)?.collect()
        };
        read().map_err(unread)
    }

    /// Drops what was noted of every checkout of `project` up to `until_ms`.
    pub(crate) fn forget_project(&mut self, project: &str, until_ms: i64) -> Result<(), String> {
        self.write(|tx| {
            let sql = "DELETE FROM project WHERE name = ?1 AND checked_ms <= ?2";
            tx.execute(sql, params![project, until_ms]).map(drop)
        })
    }

    pub(crate) fn note(&mut self, root: &str, project: &str, now: u64, noted: &str) {
        self.try_write(|tx| {
            let sql = "INSERT OR REPLACE INTO project VALUES (?1, ?2, ?3, ?4)";
            tx.execute(sql, params![root, project, now, noted])
                .map(drop)
        });
    }

    pub(crate) fn forget(&mut self, root: &str) {
        self.try_write(|tx| {
            let sql = "DELETE FROM project WHERE root = ?1";
            tx.execute(sql, [root]).map(drop)
        });
    }

    /// Keeps what a check found.
    pub(crate) fn keep(&mut self, lockfiles: &[Keep<'_>], now: u64) {
        if lockfiles.is_empty() {
            return;
        }
        self.try_write(|tx| {
            for kept in lockfiles {
                tx.execute(
                    "INSERT OR REPLACE INTO lockfile VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        kept.key,
                        kept.language.id(),
                        text(&kept.lock.summary())?,
                        text(kept.lock)?,
                        kept.generation,
                        text(kept.matches)?,
                        now
                    ],
                )?;
            }
            Ok(())
        });
    }

    /// The lockfiles whose matches are older than their list, after those that no check read for
    /// long are forgotten.
    pub(crate) fn behind(
        &mut self,
        now: u64,
    ) -> Result<Vec<(String, Language, u64, Lock)>, String> {
        self.write(|tx| {
            let old = now.saturating_sub(FORGOTTEN_MS);
            tx.execute("DELETE FROM lockfile WHERE used_ms < ?1", [old])?;
            tx.execute("DELETE FROM project WHERE checked_ms < ?1", [old])?;
            let sql = "SELECT k.key, k.language, l.generation, k.packages FROM lockfile k
                       JOIN list l ON l.language = k.language WHERE k.generation != l.generation";
            let mut asked = tx.prepare(sql)?;
            let rows = asked.query_map([], |row| {
                let language = Language::named(&row.get::<_, String>(1)?);
                Ok((
                    row.get(0)?,
                    language,
                    row.get(2)?,
                    json(&row.get::<_, String>(3)?)?,
                ))
            })?;
            let rows: Vec<(String, Option<Language>, u64, Lock)> = rows.collect::<Sql<_>>()?;
            Ok((rows.into_iter())
                .filter_map(|(key, language, now, lock)| Some((key, language?, now, lock)))
                .collect())
        })
    }

    /// Puts new matches beside lockfiles that are kept already: the key of each, the generation of
    /// the list they were made with, and the matches.
    pub(crate) fn matched(&mut self, all: &[(String, u64, Vec<Match>)]) -> Result<(), String> {
        if all.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let sql = "UPDATE lockfile SET generation = ?2, matches = ?3 WHERE key = ?1";
            let mut put = tx.prepare(sql)?;
            for (key, generation, matches) in all {
                put.execute(params![key, generation, text(matches)?])?;
            }
            Ok(())
        })
    }
}

/// What a check kept of a lockfile.
pub(crate) struct Kept {
    pub(crate) summary: Summary,
    /// `None` when the list changed since.
    pub(crate) matches: Option<Vec<Match>>,
    pub(crate) used_ms: u64,
}

/// One lockfile to keep.
pub(crate) struct Keep<'a> {
    pub(crate) key: &'a str,
    pub(crate) language: Language,
    pub(crate) lock: &'a Lock,
    pub(crate) generation: u64,
    pub(crate) matches: &'a [Match],
}

fn wanted(tx: &Transaction<'_>, languages: &[Language]) -> Sql<()> {
    for language in languages {
        let sql = "INSERT OR IGNORE INTO list (language) VALUES (?1)";
        tx.execute(sql, [language.id()])?;
    }
    Ok(())
}

fn insert(tx: &Transaction<'_>, language: Language, advisories: &[Advisory]) -> Sql<()> {
    let mut row = tx.prepare(
        "INSERT OR REPLACE INTO advisory (language, id, aliases, modified, title, severity, kind)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    let mut part = tx.prepare("INSERT INTO affected VALUES (?1, ?2, ?3, ?4)")?;
    for advisory in advisories {
        let number = row.insert(params![
            language.id(),
            advisory.id,
            advisory.aliases.join(" "),
            moment(&advisory.modified),
            advisory.title,
            advisory.severity.map(Severity::word),
            kind_word(advisory.kind),
        ])?;
        for Affected { name, versions } in &advisory.affected {
            part.execute(params![language.id(), name, number, text(versions)?])?;
        }
    }
    Ok(())
}

const fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Notice => "notice",
        Kind::Vulnerability => "vulnerability",
        Kind::Malware => "malware",
    }
}

fn detail(row: &Row<'_>) -> Sql<Detail> {
    let bad = |column| {
        let text = rusqlite::types::Type::Text;
        rusqlite::Error::InvalidColumnType(column, "a word of this table".to_owned(), text)
    };
    let kind: String = row.get(5)?;
    let kinds = [Kind::Notice, Kind::Vulnerability, Kind::Malware];
    Ok(Detail {
        language: Language::named(&row.get::<_, String>(0)?).ok_or_else(|| bad(0))?,
        id: row.get(1)?,
        aliases: (row.get::<_, String>(2)?.split(' '))
            .filter(|alias| !alias.is_empty())
            .map(str::to_owned)
            .collect(),
        title: row.get(3)?,
        severity: row
            .get::<_, Option<String>>(4)?
            .as_deref()
            .and_then(Severity::named),
        kind: (kinds.into_iter().find(|k| kind_word(*k) == kind)).ok_or_else(|| bad(5))?,
    })
}

fn text(value: &(impl serde::Serialize + ?Sized)) -> Sql<String> {
    serde_json::to_string(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))
}

fn json<T: serde::de::DeserializeOwned>(text: &str) -> Sql<T> {
    let kind = rusqlite::types::Type::Text;
    serde_json::from_str(text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, kind, e.into()))
}

fn unread(e: rusqlite::Error) -> String {
    format!("the list of vulnerabilities could not be read: {e}")
}

//! Failed launches whose connections the test server refused, read from the server's own log. A
//! project's code often retries and swallows such an error, so the case fails with a plain
//! timeout; PostgreSQL still logs the refusal. Each copy signs in as a role of its own, named as
//! the copy and dropped with it, so a refusal of that role while the launch ran is the launch's.
//! Only an exact match counts: a line the prefix does not frame, or a refusal whose words do not
//! say whose limit it met, claims nothing, and the case stays a plain failure.

use crate::runfile::RunFile;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The prefix of every server log line: the time in Unix milliseconds, the process, the SQLSTATE
/// and the user. The server is told to write its messages in English, unless the project chose
/// another language, so the message says whose limit a refusal met.
pub(crate) const LOG_PREFIX: &str = "%n [%p] %e %u ";

/// SQLSTATE `too_many_connections`.
const CODE: &str = "53300";

/// Whose limit a refusal met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// The copy's role.
    Role,
    /// A database's or the whole server's.
    Server,
}

/// How PostgreSQL words a refusal in English, by whose limit it met.
const WORDS: [(&str, Limit); 4] = [
    ("too many connections for role", Limit::Role),
    ("too many connections for database", Limit::Server),
    ("remaining connection slots are reserved", Limit::Server),
    ("too many clients already", Limit::Server),
];

/// How much later than the server's own stamp Docker may have taken a line in.
const LATE: Duration = Duration::from_secs(5);

/// A failed launch to look for: its copy, and when it started and ended.
pub struct Launch<'a> {
    pub copy: &'a str,
    pub from: SystemTime,
    pub to: SystemTime,
}

/// The shard each copy of a session was made on.
#[derive(Default)]
pub(crate) struct Shards(HashMap<String, usize>);

impl Shards {
    pub(crate) fn add(&mut self, copy: &str, shard: usize) {
        self.0.insert(copy.to_owned(), shard);
    }
}

/// For each of `launches` that the server refused a connection while it ran, its index in
/// `launches`, whose limit the refusal met and the server's line. Each shard's log is read once,
/// over the time its launches span.
pub(crate) fn refused(
    file: &RunFile,
    shards: &Shards,
    launches: &[Launch<'_>],
) -> Vec<(usize, Limit, String)> {
    let Ok(Some(record)) = crate::server::read_record(&file.server_dir()) else {
        return Vec::new();
    };
    let mut by_shard: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, launch) in launches.iter().enumerate() {
        if let Some(shard) = shards.0.get(launch.copy) {
            by_shard.entry(*shard).or_default().push(index);
        }
    }
    let mut found = Vec::new();
    for (shard, indexes) in by_shard {
        let span = indexes.iter().map(|i| &launches[*i]);
        let from = span.clone().map(|l| l.from).min().expect("a launch");
        let to = span.map(|l| l.to).max().expect("a launch");
        let Some(container) = record.shards.get(shard) else {
            continue;
        };
        let Some(log) = crate::docker::logs(&container.container_id, from, to + LATE) else {
            continue;
        };
        let index = Index::of(&log);
        for i in indexes {
            if let Some((limit, line)) = index.find(&launches[i]) {
                found.push((i, limit, line.to_owned()));
            }
        }
    }
    found.sort_by_key(|(i, _, _)| *i);
    found
}

/// The refusals of one log, by the role they refused, each with its time in milliseconds.
struct Index<'a>(HashMap<&'a str, Vec<(u128, Limit, &'a str)>>);

impl<'a> Index<'a> {
    fn of(log: &'a str) -> Self {
        let mut index: HashMap<_, Vec<_>> = HashMap::new();
        for line in log.lines() {
            if let Some(refusal) = Line::read(line).and_then(|l| l.refusal()) {
                index
                    .entry(refusal.0)
                    .or_default()
                    .push((refusal.1, refusal.2, line));
            }
        }
        Self(index)
    }

    /// The first refusal of `launch`'s copy between its start and its end. The server stamps the
    /// time cut to the millisecond, so the start is cut the same way.
    fn find(&self, launch: &Launch<'_>) -> Option<(Limit, &'a str)> {
        let ms = |t: SystemTime| t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis());
        let (from, to) = (ms(launch.from)?, ms(launch.to)?.saturating_add(1));
        self.0
            .get(launch.copy)?
            .iter()
            .find(|(at, _, _)| (from..=to).contains(at))
            .map(|(_, limit, line)| (*limit, line.trim()))
    }
}

/// One log line, framed by [`LOG_PREFIX`].
struct Line<'a> {
    ms: u128,
    state: &'a str,
    user: &'a str,
    level: &'a str,
    message: &'a str,
}

impl<'a> Line<'a> {
    /// The fields of `line`, or `None` when the prefix does not frame it.
    fn read(line: &'a str) -> Option<Self> {
        let (time, rest) = line.split_once(" [")?;
        let (seconds, millis) = time.split_once('.')?;
        let digits = |s: &str, n: Option<usize>| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && n.is_none_or(|n| s.len() == n)
        };
        if !digits(seconds, None) || !digits(millis, Some(3)) {
            return None;
        }
        let ms = seconds.parse::<u128>().ok()? * 1000 + millis.parse::<u128>().ok()?;
        let (pid, rest) = rest.split_once("] ")?;
        if !digits(pid, None) {
            return None;
        }
        let (state, rest) = rest.split_once(' ')?;
        let (user, rest) = rest.split_once(' ')?;
        let (level, message) = rest.split_once(':')?;
        let sqlstate = state.len() == 5 && state.bytes().all(|b| b.is_ascii_alphanumeric());
        sqlstate.then_some(Self {
            ms,
            state,
            user,
            level,
            message,
        })
    }

    /// The role, time and limit of a refused connection.
    fn refusal(&self) -> Option<(&'a str, u128, Limit)> {
        if self.state != CODE || self.level != "FATAL" || self.user.is_empty() {
            return None;
        }
        let (_, limit) = WORDS
            .iter()
            .find(|(words, _)| self.message.contains(words))?;
        Some((self.user, self.ms, *limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(copy: &str, from: u64, to: u64) -> Launch<'_> {
        let at = |ms| UNIX_EPOCH + Duration::from_millis(ms);
        Launch {
            copy,
            from: at(from),
            to: at(to),
        }
    }

    const LOG: &str = "\
1766224800.100 [41] 00000  LOG:  database system is ready to accept connections
1766224801.200 [42] 53300 fgc_ab12 FATAL:  too many connections for role \"fgc_ab12\"
1766224801.300 [43] 53300 fgc_cd34 FATAL:  sorry, too many clients already
1766224801.400 [44] 53300 fgc_ef56 FATAL:  demasiadas conexiones para el rol «fgc_ef56»
1766224801.500 [45] 23505 fgc_gh78 ERROR:  duplicate key value 53300 for role
[53300] 23505 fgc_gh78 ERROR:  too many connections for role
1766224801.600 [46] 53300 fgc_gh78 ERROR:  too many connections for role
";

    #[test]
    fn a_refusal_is_its_copys_own_in_its_launch() {
        let index = Index::of(LOG);
        let (limit, line) = index
            .find(&launch("fgc_ab12", 1_766_224_801_000, 1_766_224_801_200))
            .unwrap();
        assert_eq!(limit, Limit::Role);
        assert!(line.contains("FATAL"));
        assert_eq!(
            index
                .find(&launch("fgc_cd34", 1_766_224_801_000, 1_766_224_802_000))
                .unwrap()
                .0,
            Limit::Server
        );
        let before = launch("fgc_ab12", 1_766_224_801_201, 1_766_224_802_000);
        assert!(
            index.find(&before).is_none(),
            "a refusal before the launch is not its"
        );
        let after = launch("fgc_ab12", 1_766_224_800_000, 1_766_224_801_100);
        assert!(index.find(&after).is_none(), "nor one after it");
        assert!(index.find(&launch("fgc_ab1", 0, u64::MAX >> 12)).is_none());
    }

    #[test]
    fn only_a_framed_fatal_refusal_in_known_words_counts() {
        let index = Index::of(LOG);
        let all = |copy| launch(copy, 0, u64::MAX >> 12);
        assert!(
            index.find(&all("fgc_ef56")).is_none(),
            "words that say no limit"
        );
        assert!(
            index.find(&all("fgc_gh78")).is_none(),
            "another state, no frame, no FATAL"
        );
        assert!(Line::read("1766224801.5 [45] 53300 x FATAL: a").is_none());
        assert!(Line::read("ab.123 [45] 53300 x FATAL: a").is_none());
    }
}

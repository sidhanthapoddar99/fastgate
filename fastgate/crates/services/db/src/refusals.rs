//! Cases whose connections the test server refused for their role's limit, read from the server's
//! own log. A project's code often retries and swallows such an error, so the case fails with a
//! plain timeout; PostgreSQL still logs the refusal with its SQLSTATE and the role. Each copy has
//! a login role of its own with a random name, so a refusal that names the role is that copy's.

use crate::runfile::RunFile;
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

/// SQLSTATE `too_many_connections`, which the server's log line prefix shows.
const CODE: &str = "53300";

/// How an English server words the refusal for a role, for a log without the code.
const ROLE: &str = "too many connections for role";

/// One copy a session gave: the case it was for, its name, its shard and when it was asked for.
struct Use {
    case: String,
    copy: String,
    shard: usize,
    at: SystemTime,
}

/// The copies a session gave, in order.
#[derive(Default)]
pub(crate) struct Uses(Vec<Use>);

impl Uses {
    pub(crate) fn add(&mut self, case: &str, copy: &str, shard: usize, at: SystemTime) {
        let (case, copy) = (case.to_owned(), copy.to_owned());
        self.0.push(Use {
            case,
            copy,
            shard,
            at,
        });
    }
}

/// The cases among `failed` whose copy's role the server refused, with the server's line for each,
/// in the order the copies were made. The log is read once per shard, from the first such copy on.
/// Empty when the log cannot be read: no refusal is claimed then.
pub(crate) fn refused(
    file: &RunFile,
    uses: &Uses,
    failed: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let asked: Vec<_> = uses.0.iter().filter(|u| failed.contains(&u.case)).collect();
    let Some(since) = asked.iter().map(|u| u.at).min() else {
        return Vec::new();
    };
    let Ok(Some(record)) = crate::server::read_record(&file.server_dir()) else {
        return Vec::new();
    };
    let mut logs = BTreeMap::new();
    let mut found = Vec::new();
    for Use {
        case, copy, shard, ..
    } in asked
    {
        let log = logs.entry(*shard).or_insert_with(|| {
            let shard = record.shards.get(*shard)?;
            crate::docker::logs(&shard.container_id, since)
        });
        if let Some(line) = log.as_deref().and_then(|log| refusal(log, copy)) {
            found.push((case.clone(), line.trim().to_owned()));
        }
    }
    found
}

/// The first line of `log` that refuses the role `copy` with SQLSTATE 53300.
fn refusal<'a>(log: &'a str, copy: &str) -> Option<&'a str> {
    log.lines().find(|line| {
        let mut words = line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
        let (mut role, mut code) = (false, line.contains(ROLE));
        for word in words.by_ref() {
            role |= word == copy;
            code |= word == CODE;
        }
        role && code
    })
}

#[cfg(test)]
mod tests {
    use super::refusal;

    #[test]
    fn a_refusal_names_the_copys_role_and_the_code() {
        let log = "2026-12-20T10:00:00Z 2026-12-20 10:00:00 UTC [41] 00000 fastgate LOG:  ready\n\
                   2026-12-20T10:00:01Z 2026-12-20 10:00:01 UTC [42] 53300 fgc_ab12 FATAL:  \
                   demasiadas conexiones para el rol «fgc_ab12»\n";
        assert!(refusal(log, "fgc_ab12").unwrap().contains("FATAL"));
        assert!(refusal(log, "fgc_ab1").is_none(), "a role is a whole word");
        assert!(refusal(log, "fgc_cd34").is_none());
        let english = "[43] FATAL:  too many connections for role \"fgc_cd34\"";
        assert!(refusal(english, "fgc_cd34").is_some());
        assert!(refusal("[44] 53300 fgc_ef56_x FATAL: x", "fgc_ef56").is_none());
    }
}

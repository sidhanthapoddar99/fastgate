//! What `fastgate analyze` and `fastgate improve` say of made-up runs, for the words that the
//! pages ask with.

mod quality;

use super::story::{AGENT_KS, FASTGATE, HARBOR, NOW, insights};
use crate::analysis::{Analyzed, Answer, Ask, Improved, Others, Says, Side, Worth};
use fastgate_analyze::example::Example;
use fastgate_analyze::{Finding, MOST};
use fastgate_status::Insight;
use std::path::PathBuf;
use std::time::Duration;

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;
/// The days that Improve and Compare read by themselves.
const WEEK_MS: i64 = 7 * DAY_MS;
const PROJECTS: [&str; 3] = [HARBOR, FASTGATE, AGENT_KS];
/// The exports in the story's folder of downloads.
pub(crate) const EXPORTS: [&str; 2] = [
    "/home/dev/Downloads/fastgate-export-2026-12-11.zip",
    "/home/dev/Downloads/fastgate-export-2026-12-03.zip",
];

#[derive(Default)]
pub(crate) struct Runs {
    /// The store holds none, as before the first run.
    pub(crate) none: bool,
    /// Most runs do not say where their time went.
    pub(crate) untold: bool,
    /// Some runs have targets whose processor time nobody measured.
    pub(crate) unmeasured: bool,
    /// Why the store cannot be read.
    pub(crate) broken: Option<&'static str>,
    /// The key of another suggestion that is followed in `harbor`.
    pub(crate) follows: Option<&'static str>,
}

/// The words after `fastgate analyze`, as far as the pages use them.
struct Words<'a>(&'a [String]);

impl<'a> Words<'a> {
    fn after(&self, name: &str, nth: usize) -> Option<&'a str> {
        let at = self.0.iter().position(|word| word == name)?;
        self.0.get(at + nth).map(String::as_str)
    }

    fn since(&self) -> i64 {
        match self.after("--since", 1) {
            None => NOW - WEEK_MS,
            Some(word) => match (word.strip_suffix('d'), word.strip_suffix('h')) {
                (Some(days), _) => NOW - days.parse::<i64>().expect("days") * DAY_MS,
                (_, Some(hours)) => NOW - hours.parse::<i64>().expect("hours") * HOUR_MS,
                // The start of today: it is 14:32 in the story.
                _ => NOW - 14 * HOUR_MS,
            },
        }
    }
}

impl Runs {
    pub(crate) fn example(&self) -> Example {
        let all = Example::new(NOW, PROJECTS);
        let all = if self.none { all.of(None, (0, 0)) } else { all };
        let all = if self.untold { all.untold() } else { all };
        if self.unmeasured {
            all.unmeasured()
        } else {
            all
        }
    }

    pub(crate) fn answer(&self, ask: &Ask) -> Result<Answer, String> {
        match (self.broken, ask) {
            (Some(why), _) => Err(why.to_owned()),
            (None, Ask::Analyze(words)) => {
                let analyzed = self.analyze(&Words(words));
                Ok(Answer::Analyzed(Box::new(analyzed)))
            }
            (None, Ask::Code { words, .. }) => {
                let period = (Words(words).since(), NOW);
                let analyzed = quality::answer(period, self.none);
                Ok(Answer::Analyzed(Box::new(analyzed)))
            }
            (None, Ask::Improve { project }) => {
                Ok(Answer::Improved(Box::new(self.improve(project.as_deref()))))
            }
        }
    }

    fn analyze(&self, words: &Words<'_>) -> Analyzed {
        let (all, since) = (self.example(), words.since());
        let project = words.after("--project", 1);
        let period = (since, NOW + 1);
        let runs = all.of(project, period);
        let read = runs.read();
        let says = match words.0.first().map(String::as_str) {
            Some("compare") => {
                let length = NOW - since;
                let sides = match words
                    .after("--fastgate", 1)
                    .zip(words.after("--fastgate", 2))
                {
                    Some((before, after)) => [before, after].map(|version| {
                        let kept = all.of(project, (0, NOW + 1)).by(version);
                        ((0, NOW + 1), Some(version.to_owned()), kept)
                    }),
                    None => [(since - length, since), (since, NOW + 1)]
                        .map(|period| (period, None, all.of(project, period))),
                };
                let found = sides[0].2.compare(&sides[1].2);
                let [before, after] = sides.map(|(period, fastgate, runs)| Side {
                    period,
                    fastgate,
                    read: runs.read(),
                });
                Says::Compare {
                    before,
                    after,
                    found: Box::new(found),
                }
            }
            Some("machine") => Says::Machine {
                read,
                machine: runs.machine(),
            },
            Some("reuse") => Says::Reuse {
                read,
                reuse: runs.reuse(),
            },
            Some("failures") => Says::Failures {
                read,
                failures: runs.failures(),
            },
            _ => Says::Summary {
                period,
                read,
                summary: Box::new(runs.summary()),
                worth: worth(&runs, MOST),
            },
        };
        Analyzed {
            says,
            skipped: Vec::new(),
            others: Others {
                export: words.after("--from", 1).map(PathBuf::from),
                projects: PROJECTS.map(str::to_owned).to_vec(),
                versions: Example::versions(),
                exports: EXPORTS.map(PathBuf::from).to_vec(),
            },
        }
    }

    fn improve(&self, project: Option<&str>) -> Improved {
        let since = NOW - WEEK_MS;
        let runs = self.example().of(project, (since, NOW + 1));
        let followed = insights().projects.into_iter().flat_map(|of| {
            let own = of.tracked.into_iter();
            own.map(move |tracked| {
                let found = of.suggestions.iter().find(|s| s.key() == tracked.key);
                (of.project.clone(), tracked, found.and_then(measured))
            })
        });
        let followed = followed.filter(|(of, ..)| project.is_none_or(|project| project == of));
        let wins = followed.map(|(of, tracked, most)| {
            let first_ms = i64::try_from(tracked.first_ms).expect("a time");
            let wins = runs.can_win(&of, (&tracked.key, first_ms), since, most);
            ((of, tracked.key), wins)
        });
        let other = self.follows.map(|key| {
            let wins = runs.can_win(HARBOR, (key, since), since, None);
            ((HARBOR.to_owned(), key.to_owned()), wins)
        });
        Improved {
            writes: Vec::new(),
            rebuilds: Vec::new(),
            misses: Vec::new(),
            read: runs.read(),
            cost: runs.summary().cost,
            worth: worth(&runs, usize::MAX),
            wins: wins.chain(other).collect(),
        }
    }
}

/// What the suggestion measured of one run, and the limit that only a stopped run reaches, as the
/// program reads them.
fn measured(found: &Insight) -> Option<(Duration, Option<Duration>)> {
    let ms = |name| Some(Duration::from_millis(*found.evidence.get(name)?));
    match (ms("limit_ms"), ms("alone_ms").or(ms("most_saved_ms"))) {
        (Some(limit), _) => Some((limit - ms("proposed_ms")?, Some(limit))),
        (None, Some(most)) => Some((most, None)),
        (None, None) => Some((ms("median_ms")? - ms("peer_floor_ms")?, None)),
    }
}

fn worth(runs: &Example, most: usize) -> Worth {
    let found = runs.findings(most);
    let next = |finding: Finding| {
        let mut words: Vec<String> = ["fastgate", "analyze", "--project", &finding.project]
            .map(str::to_owned)
            .into();
        if let Some(target) = &finding.target {
            words.extend(["--target".to_owned(), target.clone()]);
        }
        (finding, words)
    };
    Worth {
        first: found.first.into_iter().map(next).collect(),
        more: found.more,
        temporary: Some(Default::default()),
    }
}

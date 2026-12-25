//! What a step that failed kept from running. The run says it once for each target that needed the
//! step. A view for a person says it once for the step, because the targets have no fault of their
//! own. Both sentences stand here, so every view tells the same.

use std::fmt::{self, Display, Formatter};

/// Between what failed and the path of its log.
const LOG: &str = "; see ";

/// A recipe that failed, as one sentence: ``recipe `gen` failed: <why>; see <log>``.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed<'a> {
    pub step: &'a str,
    /// Why it failed, when that is known.
    pub why: Option<&'a str>,
    pub log: Option<&'a str>,
}

impl Display for Failed<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "recipe `{}` failed", self.step)?;
        self.rest(f)
    }
}

impl<'a> Failed<'a> {
    fn rest(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if let Some(why) = self.why {
            write!(f, ": {why}")?;
        }
        self.log.map_or(Ok(()), |log| write!(f, "{LOG}{log}"))
    }

    /// Reads the sentence back, also as a run of fastgate 0.8 kept it, which said `step`. `None`
    /// for any other text.
    fn read(text: &'a str) -> Option<Self> {
        let named = ["recipe `", "step `"]
            .iter()
            .find_map(|word| text.strip_prefix(word))?;
        let (step, rest) = named.split_once("` failed")?;
        let (why, log) = match rest.rsplit_once(LOG) {
            Some((why, log)) => (why, Some(log)),
            None => (rest, None),
        };
        let why = match why {
            "" => None,
            why => Some(why.strip_prefix(": ")?),
        };
        Some(Self { step, why, log })
    }
}

/// One target that did not run, because a step it needs failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blocked<'a> {
    pub target: &'a str,
    pub by: Failed<'a>,
}

impl Display for Blocked<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "target `{}` did not run: {}", self.target, self.by)
    }
}

impl<'a> Blocked<'a> {
    /// Reads the cause that a run gave for a target. `None` when it was not a step that failed.
    pub fn read(cause: &'a str) -> Option<Self> {
        let rest = cause.strip_prefix("target `")?;
        let (target, by) = rest.split_once("` did not run: ")?;
        let by = Failed::read(by)?;
        Some(Self { target, by })
    }
}

/// A step that failed and every target that it kept from running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step<'a> {
    pub by: Failed<'a>,
    /// In the order of the causes, each once.
    pub targets: Vec<&'a str>,
}

impl<'a> Step<'a> {
    /// The steps that `causes` name, each once with all its targets. Other causes are passed over.
    pub fn all(causes: impl IntoIterator<Item = &'a str>) -> Vec<Self> {
        let mut steps: Vec<Self> = Vec::new();
        for blocked in causes.into_iter().filter_map(Blocked::read) {
            // Targets that prepare apart each have a log of their own, so the name joins them.
            match steps.iter_mut().find(|s| s.by.step == blocked.by.step) {
                Some(step) if step.targets.contains(&blocked.target) => {}
                Some(step) => step.targets.push(blocked.target),
                None => steps.push(Self {
                    by: blocked.by,
                    targets: vec![blocked.target],
                }),
            }
        }
        steps
    }

    /// `` `gen` failed, so 4 targets did not run``.
    pub fn said(&self) -> String {
        let targets = match self.targets.len() {
            1 => "1 target".to_owned(),
            n => format!("{n} targets"),
        };
        format!("`{}` failed, so {targets} did not run", self.by.step)
    }
}

/// [`Step::said`], then why it failed and its log.
impl Display for Step<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.said())?;
        self.by.rest(f)
    }
}

#[cfg(test)]
mod tests {
    use super::{Blocked, Failed, Step};

    const LOGGED: Failed<'_> = Failed {
        step: "gen",
        why: None,
        log: Some("/h/logs/step.gen.log"),
    };

    #[test]
    fn the_sentence_of_a_target_reads_back_as_it_was_written() {
        let whys = [None, Some("it ran past its limit; see the docs: `60m`")];
        for why in whys {
            for log in [None, LOGGED.log] {
                // Without a log, a `; see ` in the reason would read as one.
                let why = why.filter(|_| log.is_some());
                let by = Failed { why, log, ..LOGGED };
                let blocked = Blocked { target: "api", by };
                assert_eq!(Blocked::read(&blocked.to_string()), Some(blocked));
            }
        }
        for other in [
            "target `api` did not run: its folder is gone",
            "target `api` did not run: recipe `gen` failed over there",
            "target `api`: Cargo failed to build the tests",
            "recipe `gen` failed; see /h/logs/step.gen.log",
            "",
        ] {
            assert_eq!(Blocked::read(other), None, "{other}");
        }
    }

    #[test]
    fn a_step_is_said_once_with_the_number_of_its_targets() {
        let cause = |target: &str, step: &str, log: &str| {
            format!("target `{target}` did not run: recipe `{step}` failed; see {log}")
        };
        let causes = [
            cause("api", "gen", "/a.log"),
            cause("web", "gen", "/b.log"),
            "target `lint` failed".to_owned(),
            cause("web", "gen", "/b.log"),
            cause("e2e", "bundle", "/c.log"),
        ];
        let steps = Step::all(causes.iter().map(String::as_str));
        let said: Vec<String> = steps.iter().map(Step::to_string).collect();
        assert_eq!(
            said,
            [
                "`gen` failed, so 2 targets did not run; see /a.log",
                "`bundle` failed, so 1 target did not run; see /c.log",
            ]
        );
        assert_eq!(steps[0].targets, ["api", "web"]);
    }
}

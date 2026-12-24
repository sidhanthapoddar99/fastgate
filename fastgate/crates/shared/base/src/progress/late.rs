//! What of a run goes on far longer than it usually does, and the words for it.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The least that something is past its usual time before it counts as far over it. A test that
/// takes a millisecond takes a hundred on a busy machine, and nobody wants to hear of that.
const SLACK: Duration = Duration::from_secs(10);
/// The part of its time limit that something may use before a reader hears of it, when nobody
/// knows what is usual for it.
const PART_OF_CAP: u32 = 10;
/// How many of the tests that still ran are named.
const NAMED: usize = 5;

/// Whether what started `spent` ago has gone on far longer than it usually does: more than twice
/// its `usual` time, and at least ten seconds over it. With no usual time, more than a tenth of
/// the `cap` it may take at most. One rule for a test and for a whole target, in every view. It
/// only says who gets named: nothing is stopped or judged by it.
pub fn far_over(spent: Duration, usual: Option<Duration>, cap: Option<Duration>) -> bool {
    let most = match (usual, cap) {
        (Some(usual), _) => usual.saturating_mul(2).max(usual.saturating_add(SLACK)),
        (None, Some(cap)) => (cap / PART_OF_CAP).max(SLACK),
        (None, None) => return false,
    };
    spent > most
}

/// A test, or a whole target, that goes on, with its usual time. A view gets those that are
/// [`far_over`] it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Late {
    /// `None` for the target as a whole, when nothing says which of its tests it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
    pub started_ms: u64,
    /// The time that 19 of 20 passes of the test stayed within, or the target's usual time.
    /// `None` with no history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_ms: Option<u64>,
    /// The time it may take at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_ms: Option<u64>,
    /// How many of the target's tests have not ended, as far as its last run says how many it has.
    /// Only with the target as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_back: Option<u64>,
}

impl Late {
    /// `web: a::hangs has run 2m03s, usually within 400ms`, at `now_ms`, for the target `who`.
    /// `took` writes a time in the words of the view.
    pub fn said(&self, who: &str, now_ms: u64, took: impl Fn(u64) -> String) -> String {
        let named = self.named(Some(who));
        format!("{named} has run {}", self.time(now_ms, took))
    }

    fn named(&self, who: Option<&str>) -> String {
        let names = who.into_iter().chain(self.test.as_deref());
        names.collect::<Vec<_>>().join(": ")
    }

    /// `2m03s, usually within 400ms`.
    pub fn time(&self, now_ms: u64, took: impl Fn(u64) -> String) -> String {
        let mut said = took(now_ms.saturating_sub(self.started_ms));
        let usual = self.usual_ms.map(&took);
        match (usual, &self.test) {
            (Some(usual), Some(_)) => said.push_str(&format!(", usually within {usual}")),
            (Some(usual), None) => said.push_str(&format!(", usually {usual}")),
            (None, _) => {
                said.push_str(", with no usual time yet");
                let cap = self.cap_ms.map(took);
                said.extend(cap.map(|cap| format!(" and a limit of {cap}")));
            }
        }
        match self.not_back {
            None => {}
            Some(0) => said.push_str(", and all its tests are back"),
            Some(1) => said.push_str(", and 1 of its tests is not back"),
            Some(n) => said.push_str(&format!(", and {n} of its tests are not back")),
        }
        said
    }
}

/// The one that has gone on longest of what is `late`, each with its target, and how many more
/// are: `web: a::hangs has run 2m03s, usually within 400ms; 3 more far over their usual time`.
pub fn longest_late<'l>(
    late: impl Iterator<Item = (&'l str, &'l Late)>,
    now_ms: u64,
    took: impl Fn(u64) -> String,
) -> Option<String> {
    let mut late: Vec<_> = late.collect();
    late.sort_by_key(|(_, late)| late.started_ms);
    let (who, first) = late.first()?;
    let said = first.said(who, now_ms, took);
    Some(match late.len() - 1 {
        0 => said,
        more => format!("{said}; {more} more far over their usual time"),
    })
}

/// What a stopped run says of what had not ended, the longest first, each with its target where
/// the reader does not know it: `ran until the stop: web: a::hangs, for 14m02s, usually within 400ms`.
pub fn ran_until_stop(running: &[(Option<&str>, Late)], now_ms: u64) -> Vec<String> {
    let named = running.iter().take(NAMED).map(|(who, late)| {
        let time = late.time(now_ms, crate::format::duration);
        format!("ran until the stop: {}, for {time}", late.named(*who))
    });
    let more = running.len().saturating_sub(NAMED);
    let more = (more > 0).then(|| format!("ran until the stop: {more} more"));
    named.chain(more).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    fn hangs() -> Late {
        Late {
            test: Some("a::hangs".into()),
            started_ms: 1_000,
            usual_ms: Some(400),
            cap_ms: Some(900_000),
            not_back: None,
        }
    }

    #[test]
    fn far_over_is_twice_the_usual_time_and_ten_seconds_or_a_tenth_of_the_limit() {
        let cap = Some(secs(900));
        // Ten times as long and still nothing to tell of.
        assert!(!far_over(secs(10), Some(Duration::from_millis(900)), cap));
        assert!(far_over(secs(11), Some(Duration::from_millis(900)), cap));
        assert!(!far_over(secs(120), Some(secs(60)), cap));
        assert!(far_over(secs(121), Some(secs(60)), cap));
        // The history counts, not the limit.
        assert!(!far_over(secs(800), Some(secs(600)), cap));
        assert!(!far_over(secs(90), None, cap));
        assert!(far_over(secs(91), None, cap));
        assert!(!far_over(secs(9), None, Some(secs(30))));
        assert!(far_over(secs(11), None, Some(secs(30))));
        assert!(!far_over(secs(9_000), None, None));
    }

    #[test]
    fn what_is_late_says_which_test_how_long_and_what_is_usual() {
        let said = |late: &Late| late.said("web", 124_000, crate::format::duration);
        assert_eq!(
            said(&hangs()),
            "web: a::hangs has run 2m03s, usually within 400ms"
        );
        let new = Late {
            usual_ms: None,
            ..hangs()
        };
        assert_eq!(
            said(&new),
            "web: a::hangs has run 2m03s, with no usual time yet and a limit of 15m00s"
        );
        let whole = |not_back| Late {
            test: None,
            usual_ms: Some(50_000),
            not_back,
            ..hangs()
        };
        let begins = "web has run 2m03s, usually 50s";
        assert_eq!(said(&whole(None)), begins);
        let tests = "of its tests are not back";
        assert_eq!(said(&whole(Some(14))), format!("{begins}, and 14 {tests}"));
        let back = format!("{begins}, and all its tests are back");
        assert_eq!(said(&whole(Some(0))), back);
    }

    #[test]
    fn the_one_that_goes_on_longest_stands_for_all() {
        let later = Late {
            started_ms: 60_000,
            ..hangs()
        };
        let said = |late: &[(&str, &Late)]| {
            longest_late(late.iter().copied(), 124_000, crate::format::duration)
        };
        let one = "web: a::hangs has run 2m03s, usually within 400ms";
        assert_eq!(said(&[]), None);
        assert_eq!(said(&[("web", &hangs())]).as_deref(), Some(one));
        assert_eq!(
            said(&[("api", &later), ("web", &hangs())]),
            Some(format!("{one}; 1 more far over their usual time"))
        );
    }

    #[test]
    fn a_stopped_run_names_what_ran_longest_and_counts_the_others() {
        let said = ran_until_stop(&[(Some("web"), hangs()), (None, hangs())], 124_000);
        let time = "a::hangs, for 2m03s, usually within 400ms";
        assert_eq!(
            said,
            [
                format!("ran until the stop: web: {time}"),
                format!("ran until the stop: {time}")
            ]
        );
        let many = [const { None }; 8].map(|who| (who, hangs()));
        let said = ran_until_stop(&many, 124_000);
        assert_eq!(
            (said.len(), said[5].as_str()),
            (6, "ran until the stop: 3 more")
        );
        assert!(ran_until_stop(&[], 0).is_empty());
    }
}

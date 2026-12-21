//! How bad a finding is, in the words GitHub's advisories use.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// The severity a source gives in a word. GitHub says "moderate" for medium.
    pub(crate) fn named(word: &str) -> Option<Self> {
        match word.to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" | "moderate" => Some(Self::Medium),
            "high" => Some(Self::High),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }

    /// The severity a CVSS vector stands for. A score of zero is no severity.
    pub(crate) fn scored(vector: &str) -> Option<Self> {
        let vector: cvss::Cvss = vector.trim().parse().ok()?;
        match vector.severity() {
            cvss::Severity::None => None,
            cvss::Severity::Low => Some(Self::Low),
            cvss::Severity::Medium => Some(Self::Medium),
            cvss::Severity::High => Some(Self::High),
            cvss::Severity::Critical => Some(Self::Critical),
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_and_a_vector_give_a_severity_or_none() {
        assert_eq!(Severity::named("MODERATE"), Some(Severity::Medium));
        assert_eq!(Severity::named("UNKNOWN"), None);
        let scored = [
            (
                "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H",
                Some(Severity::Critical),
            ),
            (
                "CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N/VC:N/VI:N/VA:H/SC:N/SI:N/SA:N",
                Some(Severity::High),
            ),
            ("CVSS:3.1/AV:L/AC:H/PR:H/UI:R/S:U/C:N/I:N/A:N", None),
            ("CVSS:9.0/AV:N", None),
        ];
        for (vector, severity) in scored {
            assert_eq!(Severity::scored(vector), severity, "{vector}");
        }
        assert!(Severity::Critical > Severity::High && Severity::Medium > Severity::Low);
    }
}

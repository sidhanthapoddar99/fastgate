//! Decode CPU charges from older launch records until their child leases retire.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Loan {
    pub(crate) pid: u32,
    pub(crate) start: u64,
    pub(crate) extra: u32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Phase {
    #[default]
    Base,
    Charged(Loan),
}

impl Phase {
    pub(crate) fn is_base(&self) -> bool {
        *self == Self::Base
    }

    pub(crate) fn loan(self) -> Option<Loan> {
        match self {
            Self::Base => None,
            Self::Charged(loan) => Some(loan),
        }
    }

    pub(crate) fn threads(self) -> u32 {
        self.loan().map_or(0, |loan| loan.extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_charge_is_still_decoded() {
        let raw = r#"{"charged":{"pid":41,"start":78,"extra":3}}"#;
        let charged: Phase = serde_json::from_str(raw).unwrap();
        assert_eq!(charged.threads(), 3);
        assert_eq!(serde_json::to_string(&charged).unwrap(), raw);
    }
}

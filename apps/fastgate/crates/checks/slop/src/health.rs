//! Read-only evidence and findings for optional project analyzers.

use fastgate_diag::{Diagnostic, Result};

/// A checkout-relative path and its captured contents.
pub struct HealthFile<'a> {
    pub path: &'a str,
    pub contents: &'a [u8],
}

/// Captured evidence supplied by the host, with removed files represented by the diff.
pub struct HealthInput<'a> {
    pub diff: &'a [u8],
    pub files: &'a [HealthFile<'a>],
}

pub trait HealthAnalyzer {
    fn analyze(&self, evidence: &HealthInput<'_>) -> Result<Vec<Diagnostic>>;
}

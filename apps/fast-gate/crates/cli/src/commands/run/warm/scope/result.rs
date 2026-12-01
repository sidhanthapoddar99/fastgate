//! Report the comparison and durably switch a tool off when it disagrees.

use super::{
    super::{credit, server},
    Earn,
};
use serde::Serialize;
use std::{io, path::Path};

pub(super) fn comparison(result: io::Result<ComparisonResult>) -> ComparisonResult {
    result.unwrap_or_else(|error| ComparisonResult::Unavailable {
        why: error.to_string(),
    })
}

pub(super) fn finish_comparison(
    marker: &Path,
    client: server::Client,
    checked: server::Checked,
    earn: Option<Earn<'_>>,
    verify: impl FnOnce(&server::Checked) -> io::Result<bool>,
) -> io::Result<ComparisonResult> {
    let agreed = verify(&checked)?;
    let warm_ms = checked.wall_ms;
    record_agreement(marker, agreed)?;
    if agreed {
        if let Some(earn) = earn.filter(|_| checked.exit == 0) {
            let offer = client.offer.as_ref().expect("comparison offer");
            let sampled = earn.sample && offer.count >= credit::REQUIRED;
            let scope = offer.generation.clone();
            let agreements = client.agree(earn.proof)?;
            return Ok(ComparisonResult::Compared {
                warm_ms,
                scope,
                agreements,
                sampled,
            });
        }
        client.finish(true)?;
        Ok(ComparisonResult::Agreed { warm_ms })
    } else {
        let _ = client.finish(false);
        Ok(ComparisonResult::Disagreed { warm_ms })
    }
}

pub(super) fn disabled(marker: &Path) -> io::Result<bool> {
    match marker.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn record_agreement(marker: &Path, agreed: bool) -> io::Result<()> {
    if !agreed {
        let result = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(marker);
        match result {
            Ok(file) => file.sync_all()?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        if let Some(folder) = marker.parent() {
            std::fs::File::open(folder)?.sync_all()?;
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub(in crate::commands::run::warm) enum ComparisonResult {
    Agreed {
        warm_ms: u64,
    },
    Compared {
        warm_ms: u64,
        scope: String,
        agreements: u8,
        sampled: bool,
    },
    Used {
        warm_ms: u64,
        scope: String,
        agreements: u8,
    },
    Disagreed {
        warm_ms: u64,
    },
    Disabled,
    Unavailable {
        why: String,
    },
}

impl ComparisonResult {
    pub(in crate::commands::run::warm) fn summary(&self) -> String {
        match self {
            Self::Agreed { warm_ms } => format!("agreed with cold in {warm_ms} ms"),
            Self::Compared { agreements, .. } => format!("cold and warm agreed ({agreements}/3)"),
            Self::Used { warm_ms, .. } => format!("warm verdict in {warm_ms} ms"),
            Self::Disagreed { warm_ms } => format!("disabled after disagreement in {warm_ms} ms"),
            Self::Disabled => "disabled after an earlier disagreement".into(),
            Self::Unavailable { why } => why.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_disagreement_disables_the_tool_across_invocations() {
        let folder = tempfile::tempdir().unwrap();
        let marker = folder.path().join("disabled");
        super::record_agreement(&marker, true).unwrap();
        assert!(!super::disabled(&marker).unwrap());
        super::record_agreement(&marker, false).unwrap();
        assert!(super::disabled(&marker).unwrap());
        super::record_agreement(&marker, false).unwrap();
    }
}

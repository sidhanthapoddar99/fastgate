//! Bind the inputs the native adapter resolves before rustfmt or Cargo starts.

use super::normalized;
use fastgate_lint::run::{RustfmtEdition, RustfmtSource};
use fastgate_tree::Value;
use std::path::Path;

pub(super) fn binding(sources: &[RustfmtSource], root: &Path) -> Value {
    Value::List(
        sources
            .iter()
            .flat_map(|source| {
                let config = source
                    .config
                    .as_ref()
                    .map_or_else(Vec::new, |path| normalized(path.as_os_str(), root));
                let (kind, edition) = match &source.edition {
                    RustfmtEdition::Config => (b"config".to_vec(), Vec::new()),
                    RustfmtEdition::Explicit(edition) => {
                        (b"explicit".to_vec(), edition.as_bytes().to_vec())
                    }
                    RustfmtEdition::Manifest(path) => {
                        (b"manifest".to_vec(), normalized(path.as_os_str(), root))
                    }
                };
                [source.path.as_bytes().to_vec(), config, kind, edition]
            })
            .collect(),
    )
}

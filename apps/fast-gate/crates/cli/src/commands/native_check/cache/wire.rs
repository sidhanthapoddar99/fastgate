//! Carry shared stamps once between the worker and the publication process.

use super::{Pending, Proof};
use fast_gate_observe::ordinary::InputStamp;
use std::collections::BTreeMap;

impl<I> Pending<I> {
    fn map_inputs<'a, O, E>(
        &'a self,
        map: impl FnMut(&'a I) -> Result<O, E>,
    ) -> Result<Pending<O>, E> {
        let convert = |proof: &'a Proof<I>| -> Result<Proof<O>, E> {
            Ok(Proof {
                unit: proof.unit.clone(),
                launch: proof.launch.clone(),
                inputs: proof.inputs.iter().map(map).collect::<Result<_, _>>()?,
                reset: proof.reset.clone(),
            })
        };
        Ok(match self {
            Self::Hit(proof) => Pending::Hit(convert(proof)?),
            Self::Disable(proof) => Pending::Disable(convert(proof)?),
            Self::Pass {
                proof,
                selector,
                origin,
                coverage,
            } => Pending::Pass {
                proof: convert(proof)?,
                selector: selector.clone(),
                origin: origin.clone(),
                coverage: *coverage,
            },
        })
    }
}

pub(in crate::commands::native_check) fn encode<'a>(
    records: impl Iterator<Item = &'a Pending>,
) -> (Vec<Pending<usize>>, Vec<&'a InputStamp>) {
    let mut known = BTreeMap::<_, Vec<usize>>::new();
    let mut stamps: Vec<&InputStamp> = Vec::new();
    let indices = records
        .map(|record| {
            record
                .map_inputs(|input| {
                    // InputStamp equality compares content. Keep different stat revisions intact.
                    let revisions = known.entry(input).or_default();
                    let index = revisions
                        .iter()
                        .copied()
                        .find(|&index| stamps[index].same_revision(input))
                        .unwrap_or_else(|| {
                            let index = stamps.len();
                            stamps.push(input);
                            revisions.push(index);
                            index
                        });
                    Ok::<_, std::convert::Infallible>(index)
                })
                .expect("indexing shared stamps cannot fail")
        })
        .collect();
    (indices, stamps)
}

pub(in crate::commands::native_check) fn optional_size(record: &Pending) -> Option<usize> {
    match record {
        Pending::Pass { proof, .. } => Some(proof.inputs.len()),
        _ => None,
    }
}

pub(in crate::commands::native_check) fn decode(
    records: Vec<Pending<usize>>,
    stamps: &[InputStamp],
) -> Result<Vec<Pending>, &'static str> {
    records
        .iter()
        .map(|record| {
            record.map_inputs(|index| {
                stamps
                    .get(*index)
                    .cloned()
                    .ok_or("unknown shared input stamp")
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_lint::run::CacheLaunch;
    use fast_gate_observe::{
        InputKind,
        ordinary::{declared_input, refresh_inputs_at},
    };
    use std::time::{Duration, Instant, SystemTime};

    fn stamped(fixture: &std::path::Path, path: std::path::PathBuf) -> InputStamp {
        let mut stamp = declared_input(fixture, path, InputKind::NativeContent).unwrap();
        let found = refresh_inputs_at(
            fixture,
            std::slice::from_mut(&mut stamp),
            Instant::now() + Duration::from_secs(5),
            SystemTime::now() + Duration::from_secs(60),
        );
        assert_eq!(found, Some(true));
        stamp
    }

    #[test]
    fn shared_wire_stamps_keep_their_revisions_and_unknown_indices_fail() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("dependency");
        std::fs::write(&path, "unchanged bytes").unwrap();
        let first = stamped(fixture.path(), path.clone());
        let replacement = fixture.path().join("replacement");
        std::fs::write(&replacement, "unchanged bytes").unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let later = stamped(fixture.path(), path);
        assert_eq!(first, later);
        assert!(!first.same_revision(&later));

        let generation: fast_gate_cache::ordinary::ResetToken =
            serde_json::from_value(serde_json::json!([1, 2, 3])).unwrap();
        let hit = |unit: &str, stamp: InputStamp| {
            Pending::Hit(Proof {
                unit: unit.to_owned(),
                launch: CacheLaunch {
                    paths: Default::default(),
                    trees: Default::default(),
                },
                inputs: vec![stamp],
                reset: generation.clone(),
            })
        };
        let original = [
            hit("a", first.clone()),
            hit("b", first.clone()),
            hit("c", later.clone()),
        ];
        let (wire, stamps) = encode(original.iter());
        assert_eq!(stamps.len(), 2);
        let table: Vec<_> = stamps.into_iter().cloned().collect();
        let rebuilt = decode(wire, &table).unwrap();
        for (record, expected) in rebuilt.iter().zip([&first, &first, &later]) {
            let Pending::Hit(proof) = record else {
                panic!("hit expected")
            };
            assert!(proof.inputs[0].same_revision(expected));
            assert_eq!(proof.reset, generation);
        }
        let (wire, _) = encode(original.iter());
        assert!(decode(wire, &table[..1]).is_err());
    }
}

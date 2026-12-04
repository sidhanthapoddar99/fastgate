use super::{Lane, all_hit::Samples, lane_args};
use crate::commands::worktree_cache::Recipe;
use fastgate_cache::ordinary::SampleRate;
use fastgate_tree::Digest;

#[test]
fn the_edit_lane_receives_the_exact_clippy_aliases_for_a_shared_hedge() {
    let samples = Samples {
        native_shared_clippy: ["workspace-types".into()].into(),
        ..Samples::default()
    };
    let edit: Samples = serde_json::from_str(&samples.encode_for(Lane::Edit).unwrap()).unwrap();
    assert_eq!(edit.native_shared_clippy, samples.native_shared_clippy);
    let suite: Samples = serde_json::from_str(&samples.encode_for(Lane::Suite).unwrap()).unwrap();
    assert!(suite.native_shared_clippy.is_empty());
}

#[test]
fn a_large_file_batch_leaves_sampling_to_the_admitted_worker() {
    let rate = SampleRate::from_basis_points(10_000).unwrap();
    let gate = Samples {
        test_tree: (0_u64..512)
            .map(|index| {
                let weak = Digest::of(&index.to_le_bytes());
                let recipe = Recipe {
                    weak,
                    strong: Digest::of(&[252; 32]),
                    producer: Some(Digest::of(b"producer")),
                    cross_key: Some(Digest::of(&[252; 32])),
                    elevated: true,
                    counts: (1, 0),
                    generation: 3,
                };
                (weak.0, recipe.draw(rate).unwrap())
            })
            .collect(),
        ..Samples::default()
    };
    assert_eq!(
        lane_args(Lane::Suite, "binding".into(), Some(&gate)).len(),
        2
    );
    let edit = lane_args(Lane::Edit, "binding".into(), Some(&gate));
    assert_eq!(edit.len(), 3);
    let edit: Samples = serde_json::from_str(&edit[2]).unwrap();
    assert!(edit.test_tree.is_empty());
}

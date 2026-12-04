//! The one reuse protocol that every unit kind follows: a test target, a lint or typecheck unit,
//! a version probe and an opted-in hook.
//!
//! A hit reads the checkout's seal, takes the candidate question trees, checks them against the
//! live tree so that every answer holds at one instant, folds the answers into X, builds K and
//! looks the pass up, with no write. A miss runs the attempt lifecycle: a pending begin before the
//! run, then a credited publication or a refusal, then the end mark, and a new seal only after a
//! run. Whether to sample a hit stays with the caller.

mod attempt;
mod batch;
mod candidates;
mod landing;
mod seal;
mod signer;

pub use attempt::{
    Attempt, CargoProofs, Completed, Disposition, Finished, Outcome, PassDetails, Verdict, Writer,
    combined_cargo_shape,
};
pub use batch::{
    Batch, BatchTiming, CheckedCut, CheckedInputs, Hit, Lookup, Miss, ProducerCheckout,
    RebuildAnswer, RebuildSnapshot, RuntimeRevisions, Unit, validate_batch, validate_cargo_inputs,
    validate_cut, validate_landing_batch, validate_landing_rust_cut, validate_runtime_rust_cut,
    validate_rust_cut,
};
pub use landing::{LANDING_PASS_AGE, landing_lane, landing_pass};
pub use seal::{CutCaseDraft, CutLabel, CutSeal, CutTarget, CutTargetDraft, CutUnit};
pub use signer::{TreeSigner, open_existing_store, open_store};

use fastgate_passes::Checkout;
use fastgate_tree::{Digest, Facts};

fn checkout_digest(checkout: &Checkout) -> Digest {
    Digest::of(&checkout.identity())
}

/// Adds a checkout's identity to X when artifact evidence is local to that checkout.
fn checkout_facts(facts: &Facts, checkout: &Checkout) -> fastgate_tree::Result<Facts> {
    let mut bound = facts.clone();
    bound.insert("fastgate.checkout-binding", &checkout.identity())?;
    Ok(bound)
}

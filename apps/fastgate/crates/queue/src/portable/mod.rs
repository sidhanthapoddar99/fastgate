//! Queue backends for Darwin and Windows. The scheduler and its records share the common model.

pub mod admit;
pub mod builds;
pub mod disk;
pub mod launch;
pub mod lease;
pub mod machine;
pub mod pressure;
pub mod scope;
pub mod steer;
pub mod store;

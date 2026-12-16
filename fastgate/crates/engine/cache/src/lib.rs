//! The inputs of a target, as a key holds them, and passing result records.

pub mod declared;
mod evidence;
pub mod files;
mod globs;
pub mod input;
mod inventory;
mod key;
pub mod maintenance;
pub mod ordinary;
pub mod outputs;
mod probe;
#[cfg(test)]
mod test_temp;

pub use evidence::Unkeyable;

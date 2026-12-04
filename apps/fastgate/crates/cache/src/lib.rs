//! Declared input inventories and passing result records.

pub mod declared;
#[cfg(target_os = "linux")]
mod engine;
mod evidence;
pub mod input;
mod inventory;
mod key;
pub mod maintenance;
pub mod ordinary;

pub use evidence::Unkeyable;
pub use inventory::declared_paths;

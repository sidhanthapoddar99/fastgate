//! The lockfiles of the npm registry, one reader per package manager.

pub(super) mod bun;
pub(super) mod npm;
pub(super) mod pnpm;
pub(super) mod yarn;

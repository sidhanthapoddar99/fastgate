//! Which test programs keep their pass. A test program is one thing a build makes and a run starts:
//! a Rust test executable, a Go package's test binary, a CTest executable or a .NET test assembly.
//! It passes again, without running, while everything it is built from and everything it reads is
//! unchanged since it passed. The build tool names what it is built from; the committed reads table
//! names what it reads. The language crates run their tools and hand their facts in; this crate
//! holds the one rule of what reaches a program and what keeps its pass. For a Python or web
//! suite the table names the whole target. Its import scan can add inputs or veto narrowing.

pub mod compiled;
pub mod observe;
pub mod program;
pub mod rust;
pub mod table;
pub mod whole;

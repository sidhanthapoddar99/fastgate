//! Reads the live tree and answers the questions a passing run asked.
//!
//! It takes each object's stamp with `statx`, decides when a stamp has settled, qualifies the file
//! system, pins the roots, and resolves a path one component at a time, keeping the errno of a
//! step that failed. From that it gives content, link, listing and exec answers, reads guarded by
//! a lease seam, a parallel stat pass, and an in-memory memo from a stamp to its content digest
//! that records when each entry was made. A file system or a read whose proof is weaker is
//! answered in the operational lane with its reason, never as strict.
//!
//! It never opens a name the forbidden-name rule refuses.

// Each dependency the crate declares but no code calls yet is held here, so Cargo's
// unused-dependency lint stays quiet. Remove a line once code uses the crate.
use fastgate_tree as _;
use rustix as _;
use sha2 as _;

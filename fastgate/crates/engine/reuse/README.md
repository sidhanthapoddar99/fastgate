# fastgate-reuse

Says what a program was built from and what it reads, as far as that can be known without a word of the project. The language crates run their own tools and hand the facts in.

`compiled` holds what a build read, as its tool recorded it. `program` holds the facts behind one test program's own pass, and `storable` decides whether its result may be kept. `reads` answers for the globs and paths that a config names. `rust` lexes Rust source and finds the files its doctests read.

`observe` watches the files that Git ignores and nobody declared. It works on Linux only, through inotify. A folder it could not watch is a `Gap`, which is shown once and never withholds a pass.

The base crate supplies paths and file reads. The unit tests sit beside the code (`cargo test -p fastgate-reuse`).

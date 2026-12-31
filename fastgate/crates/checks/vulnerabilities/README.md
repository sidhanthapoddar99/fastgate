# fastgate-vulnerabilities

Says which packages of a project have a known vulnerability, and which steps of its CI. It covers Rust, npm, Python, Go, .NET and GitHub's workflows.

`refresh` is the only part that uses the network. It copies OSV's public lists into fastgate's home. `check` reads the project's lockfiles, its CI files and that copy, so it waits for no server and no name leaves the machine. Each format has its reader in `src/lockfile/`. A new CI system is one row in `src/lockfile/ci/mod.rs`, a reader beside GitHub's and, when it has a list of its own, a `Language`; nothing after the reader knows which system it was.

A CI file can name a loose version, such as `v4` or a branch. `named` says what such a text can mean, and the check answers only where the answer is the same for each version. `unread` counts the images, copied libraries and installs that no reader looks at, so they never look clean.

`Policy` holds the project's rules, such as the findings it accepts for a time. `Report` judges what a check found by those rules, and every command and view shows that same report. `Step` groups open findings by what a person can do about them. `projects` gives the last check of each project on this machine without reading its folder.

The store supplies the home. SQLite holds the lists, and the feature `bundled-sqlite`, on by default, builds it in. The unit tests sit beside the code (`cargo test -p fastgate-vulnerabilities`). `testing` has a made-up list and a server on this machine, also for the tests of other crates, so none asks the network.

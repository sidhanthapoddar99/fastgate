# fastgate-vulnerabilities

Says which packages of a project have a known vulnerability. It covers Rust, npm, Python, Go and .NET.

`refresh` is the only part that uses the network. It copies OSV's public lists into fastgate's home. `check` reads the project's lockfiles and that copy, so it waits for no server and no package name leaves the machine. Each lockfile format has its reader in `src/lockfile/`.

`Policy` holds the project's rules, such as the findings it accepts for a time. `Report` judges what a check found by those rules, and every command and view shows that same report. `Step` groups open findings by what a person can do about them. `projects` gives the last check of each project on this machine without reading its folder.

The store supplies the home. SQLite holds the lists, and the feature `bundled-sqlite`, on by default, builds it in. The unit tests sit beside the code (`cargo test -p fastgate-vulnerabilities`). `testing` has a made-up list and a server on this machine, also for the tests of other crates, so none asks the network.

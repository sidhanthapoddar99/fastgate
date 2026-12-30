# fastgate-fake-systemd

A stand-in for the user's systemd bus, for tests on Linux. No shipped code uses it.

`FakeSystemd::start(rules)` serves a bus in a runtime folder of its own, and `point` sends a command there. A test build of fastgate finds it through `FG_TEST_MANAGER`. The fake forwards every call to the real user manager, except the calls that a test's `Rule` answers, holds or loses. So a test speaks the real protocol and changes only what it names.

`calls` lists what reached the fake. Dropping the fake removes the bus, so later clients find none.

It uses `zbus` for the protocol and no other crate of the workspace. Its own tests are in `tests/fake.rs` (`cargo test -p fastgate-fake-systemd`).

//! What a shared-state finding says: what collides, why, and the fix in the test's language.

use super::{Act, Share, Spot};
use crate::lang::Lang;
use crate::policy::Rule;

pub(super) fn message(s: &Share) -> String {
    let who = s
        .test
        .as_ref()
        .map_or_else(|| "test code".to_owned(), |t| format!("test `{t}`"));
    let (verb, why) = verb_and_why(s);
    format!(
        "{who} {verb} {} (`{}`): {why}. Instead, {}",
        s.what,
        s.call,
        fix(s)
    )
}

fn verb_and_why(s: &Share) -> (&'static str, &'static str) {
    match (s.rule, s.act) {
        (Rule::TestFixedPort, Act::Takes) => (
            "binds",
            "two runs or two worktrees at once cannot both hold a fixed port",
        ),
        (Rule::TestFixedPort, _) => (
            "connects to",
            "it reaches whatever another run, worktree or the development stack holds there",
        ),
        (Rule::TestSharedDatabase, Act::Takes) => (
            "changes",
            "a fixed name is one database for every run and worktree on that server",
        ),
        (Rule::TestSharedDatabase, _) => (
            "connects to",
            "a fixed name is one database for every run and worktree on that server",
        ),
        (Rule::TestGlobalEnv, _) => (
            "changes",
            "nothing restores it, so the tests that run after it in the same process see the change",
        ),
        _ => match s.place {
            Some(Spot::SharedTemp) => (
                "writes",
                "every run and every worktree writes the same file in the shared temp folder",
            ),
            Some(Spot::Home) => (
                "writes",
                "it changes the developer's own home, shared by every run and worktree",
            ),
            Some(Spot::Absolute) => (
                "writes",
                "every run and every worktree writes the same file",
            ),
            Some(Spot::Checkout) => (
                "writes",
                "every test of the checkout that runs at the same time writes the same file",
            ),
            _ => (
                "writes",
                "it lands in the working directory, usually the checkout, where parallel tests and git see it",
            ),
        },
    }
}

fn fix(s: &Share) -> &'static str {
    match (s.rule, s.lang) {
        (Rule::TestFixedPort, Lang::Rust) => {
            "bind port 0, as `TcpListener::bind(\"127.0.0.1:0\")`, and read the port the system assigned with `local_addr()`"
        }
        (Rule::TestFixedPort, Lang::Python) => {
            "bind port 0, as `sock.bind((\"127.0.0.1\", 0))`, and read the assigned port with `getsockname()`"
        }
        (Rule::TestFixedPort, _) => {
            "listen on port 0, as `Bun.serve({ port: 0 })` or `server.listen(0)`, and read the assigned port from `server.port` or `server.address().port`"
        }
        (Rule::TestSharedDatabase, _) => {
            "use the copy the database broker gives each test, through the `DATABASE_URL` it sets, so no two tests share a name"
        }
        (Rule::TestGlobalEnv, Lang::Rust) => {
            "pass the value in, or set it with a guard that restores it on drop; fastgate's built-in Rust runner isolates each test in its own process, but `cargo test` runs tests as threads of one process"
        }
        (Rule::TestGlobalEnv, Lang::Python) => {
            "use pytest's `monkeypatch.setenv` or `monkeypatch.chdir`, or `mock.patch.dict(os.environ, ..)`, which restore it"
        }
        (Rule::TestGlobalEnv, _) => {
            "save the old value and restore it in `afterEach` or a `finally`, or pass the value in"
        }
        (_, Lang::Rust) => "write under a folder the test owns, from `tempfile::tempdir()`",
        (_, Lang::Python) => "write under pytest's `tmp_path`, a folder each test owns",
        _ => "write under a folder the test owns, from `mkdtempSync(join(tmpdir(), \"name-\"))`",
    }
}

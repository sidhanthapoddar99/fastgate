//! The `go test` command line of a target.

use super::selection::Selection;
use crate::{cache::trimpath::Trimpath, goflags, trust::Trust};
use fastgate_run::contract::RunCtx;
use fastgate_workspace::config::GoTest;

pub(super) struct Options {
    /// How many packages build and run at once, and how many parallel tests each runs. Go takes
    /// both from `GOMAXPROCS`. A `-parallel` flag would be in the key of each saved result, so a
    /// run of another width would find none.
    pub(super) width: u32,
    trimpath: Trimpath,
    /// Whether Go compiles every package again, whatever its build cache holds.
    pub rebuild: bool,
    pub(super) goflags: Vec<u8>,
}

impl Options {
    pub(super) fn of(go: &GoTest, ctx: &RunCtx<'_>) -> Self {
        Self {
            width: fastgate_run::width::test_width(go.parallel, ctx.width),
            trimpath: Trimpath::of(go.trimpath, &ctx.run.env),
            rebuild: false,
            goflags: goflags::of(&ctx.run.env),
        }
    }

    pub(super) fn environment(&self) -> [(String, String); 1] {
        [("GOMAXPROCS".into(), self.width.to_string())]
    }

    /// The flag in `GOFLAGS` that would leave cases out, if any. Each target runs all its cases,
    /// so the command line sets it back.
    pub(super) fn overruled(&self) -> Option<&'static str> {
        ["run", "skip"].into_iter().find(|flag| self.sets(flag))
    }

    /// Whether `GOFLAGS` has a flag that asks for a real run, or that makes one do more than a
    /// saved result holds.
    pub(super) fn unkeyed_flag(&self) -> bool {
        ["count", "exec", "coverprofile"]
            .into_iter()
            .any(|flag| self.sets(flag))
    }

    fn sets(&self, flag: &str) -> bool {
        goflags::last(&self.goflags, flag).is_some()
    }

    /// The command that tests `selection`. Only with `trust` may Go answer from saved results.
    pub(super) fn test(&self, selection: &Selection, trust: Option<&Trust>) -> Vec<String> {
        let mut argv: Vec<String> = ["go", "test", "-json"].map(str::to_owned).into();
        argv.extend(trust.is_none().then(|| "-count=1".into()));
        argv.extend(self.rebuild.then(|| "-a".into()));
        argv.extend(self.trimpath.argument().map(str::to_owned));
        match &selection.pattern {
            Some(pattern) => argv.push(format!("-run={pattern}")),
            None => argv.extend(self.sets("run").then(|| "-run=".into())),
        }
        match trust.map(Trust::skip) {
            Some(skip) => argv.push(skip),
            None => argv.extend(self.sets("skip").then(|| "-skip=".into())),
        }
        argv.extend(selection.packages.iter().cloned());
        argv
    }
}

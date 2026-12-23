//! Go's settings as `go env -json` prints them, with those of its own settings file, and what they
//! say about a pass: the flags in `GOFLAGS` that give no key or leave the reads unlisted, the C
//! compilers, the profile, and the files that name the modules.

use crate::goflags;
use fastgate_run::language::Fact;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Settings that change no result: where Go keeps its files, and one that holds a new temporary
/// folder each time.
const WITHOUT: [&str; 5] = [
    "GOCACHE",
    "GOGCCFLAGS",
    "GOTELEMETRY",
    "GOTELEMETRYDIR",
    "GOTMPDIR",
];

/// Flags in `GOFLAGS` that name a file with other sources or other modules, which no key holds.
const ELSEWHERE: [&str; 2] = ["modfile", "overlay"];

/// Flags in `GOFLAGS` that name a program Go starts around its tools or the tests. It can read any
/// file.
const AROUND: [&str; 2] = ["toolexec", "exec"];

/// Flags in `GOFLAGS` that change only how the programs build and run, as the key holds `GOFLAGS`
/// itself, and name no file. Any other one may, such as `-gcflags=-I..` or `-coverpkg`. `-pgo` names
/// a profile, which counts by content.
const PLAIN: [&str; 31] = [
    "a",
    "asan",
    "bench",
    "benchmem",
    "benchtime",
    "buildvcs",
    "count",
    "cover",
    "covermode",
    "cpu",
    "failfast",
    "fullpath",
    "json",
    "mod",
    "modcacherw",
    "msan",
    "n",
    "p",
    "parallel",
    "race",
    "run",
    "short",
    "shuffle",
    "skip",
    "tags",
    "timeout",
    "trimpath",
    "v",
    "vet",
    "work",
    "x",
];

/// The values of `-buildvcs` that stamp no Git state into a test program; Go stamps tests only
/// when asked to. Any other value stamps the commit and whether the checkout has edits, which no
/// key holds.
const UNSTAMPED: [&[u8]; 8] = [b"", b"auto", b"false", b"0", b"f", b"F", b"FALSE", b"False"];

/// Go's C flags when nobody sets them, and the C compiler's own include paths, which it reads from
/// the environment. Either can lead C code that is not the person's own into the checkout.
const C_DEFAULTS: [(&str, &str); 5] = [
    ("CGO_CFLAGS", "-O2 -g"),
    ("CGO_CPPFLAGS", ""),
    ("CGO_CXXFLAGS", "-O2 -g"),
    ("CGO_FFLAGS", "-O2 -g"),
    ("CGO_LDFLAGS", "-O2 -g"),
];
const C_INCLUDES: [&str; 4] = [
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH",
];

/// Go's settings, also those of its own settings file.
pub(crate) struct Settings(BTreeMap<String, String>);

impl Settings {
    pub(crate) fn read(printed: &str) -> Result<Self, String> {
        let settings: BTreeMap<String, String> = serde_json::from_str(printed)
            .map_err(|why| format!("`go env` printed something else than settings: {why}"))?;
        let settings = Self(settings);
        let flags = settings.get("GOFLAGS").as_bytes();
        if let Some(flag) = ELSEWHERE
            .iter()
            .find(|flag| goflags::last(flags, flag).is_some())
        {
            return Err(format!("`GOFLAGS` has `-{flag}`, whose file no key holds"));
        }
        let stamped = goflags::last(flags, "buildvcs")
            .is_some_and(|value| !value.is_some_and(|value| UNSTAMPED.contains(&value)));
        if stamped {
            return Err(
                "`GOFLAGS` has `-buildvcs`, which stamps the tests with the Git state \
                        that no key holds"
                    .into(),
            );
        }
        Ok(settings)
    }

    pub(crate) fn get(&self, name: &str) -> &str {
        self.0.get(name).map_or("", String::as_str)
    }

    /// The settings as a key holds them. One can hold a credential, such as that of a private
    /// proxy in `GOPROXY`.
    pub(crate) fn fact(&self, root: &Path) -> Fact {
        Fact::set_by_a_person("go env", &self.counted(), root)
    }

    /// The settings that count, one a line, so a path of the checkout in one reads alike in every
    /// worktree. No name starts with a space, so a line that does goes on with the value above it.
    pub(crate) fn counted(&self) -> String {
        let kept = self.0.iter();
        let kept = kept.filter(|(name, _)| !WITHOUT.contains(&name.as_str()));
        let lines: Vec<_> = kept
            .map(|(name, value)| format!("{name}={}", value.replace('\n', "\n ")))
            .collect();
        lines.join("\n")
    }

    /// Each setting of a C compiler that Go calls, by its name, while cgo is on.
    pub(crate) fn compilers(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let names = ["CC", "CXX"].into_iter();
        let names = names.filter(|_| self.get("CGO_ENABLED") == "1");
        names
            .map(|name| (name, self.get(name)))
            .filter(|(_, setting)| !setting.is_empty())
    }

    /// Why Go may read files that no tool names: a program that `GOFLAGS` names, which can read
    /// any file, or a flag that may name one.
    pub(crate) fn unlisted(&self) -> Option<String> {
        let flags = self.get("GOFLAGS").as_bytes();
        if let Some(flag) = AROUND
            .iter()
            .find(|flag| goflags::last(flags, flag).is_some())
        {
            return Some(format!(
                "`GOFLAGS` has `-{flag}`, whose program can read files that no tool names"
            ));
        }
        for flag in goflags::flags(flags) {
            let Some((name, value)) = flag else {
                return Some("`GOFLAGS` holds a word that is no flag".into());
            };
            let name = String::from_utf8_lossy(name);
            let known = match &*name {
                "pgo" => value.is_some(),
                name => PLAIN.contains(&name),
            };
            if !known {
                return Some(format!(
                    "`GOFLAGS` has `-{name}`, which may name files that no tool reports"
                ));
            }
        }
        None
    }

    /// The profile that `-pgo` names, relative to the folder Go runs in, unless it asks for
    /// `default.pgo` in a package's own folder or for none. One that is no file builds no test.
    pub(crate) fn profile(&self, cwd: &Path) -> Option<PathBuf> {
        let value = goflags::last(self.get("GOFLAGS").as_bytes(), "pgo")??;
        if matches!(value, b"auto" | b"off") {
            return None;
        }
        let profile = cwd.join(String::from_utf8_lossy(value).as_ref());
        profile.is_file().then_some(profile)
    }

    /// The folders Go writes as it builds the tests, as Go itself reports them: its build cache
    /// and the folder it links the test programs in, each relative to `cwd` where Go gives a
    /// relative one. Go keeps nothing there that a test reads.
    pub(crate) fn outputs(&self, cwd: &Path) -> Vec<PathBuf> {
        let named = ["GOCACHE", "GOTMPDIR"].map(|name| self.get(name));
        let named = named
            .into_iter()
            .filter(|path| !matches!(*path, "" | "off"));
        named.map(|path| cwd.join(path)).collect()
    }

    /// The workspace file, when Go reads one.
    pub(crate) fn workspace(&self) -> Option<&Path> {
        let work = Some(self.get("GOWORK")).filter(|work| !matches!(*work, "" | "off"));
        work.map(Path::new)
    }

    /// The workspace file and its sums, which say which modules the tests are built from.
    pub(crate) fn work(&self) -> Vec<PathBuf> {
        let files = [self.workspace().map(Path::to_owned), self.work_sums()];
        let there = files.into_iter().flatten().filter(|path| path.is_file());
        there.collect()
    }

    /// Where Go keeps the sums of the workspace, a file that it writes itself.
    pub(crate) fn work_sums(&self) -> Option<PathBuf> {
        let mut sums = self.workspace()?.as_os_str().to_owned();
        sums.push(".sum");
        Some(sums.into())
    }

    /// The list of the vendored modules, which Go checks them against. It lies beside the file
    /// that names the main modules.
    pub(crate) fn vendor(&self) -> Option<PathBuf> {
        let main = self
            .workspace()
            .unwrap_or_else(|| Path::new(self.get("GOMOD")));
        Some(main.parent()?.join("vendor/modules.txt")).filter(|list| list.is_file())
    }

    /// The first setting of the C compiler that differs from Go's default, or one of its include
    /// paths that the environment `env`, else fastgate's own, sets.
    pub(crate) fn c_changed(&self, env: &BTreeMap<String, String>) -> Option<&'static str> {
        let set = |name: &str| {
            let value = env.get(name).cloned().or_else(|| std::env::var(name).ok());
            value.is_some_and(|value| !value.is_empty())
        };
        C_DEFAULTS
            .iter()
            .find(|(name, default)| self.get(name) != *default)
            .map(|(name, _)| *name)
            .or_else(|| C_INCLUDES.into_iter().find(|name| set(name)))
    }
}

//! The rules, their limits and their levels: one policy for the project, and overrides for the
//! paths a glob names, the last matching override winning key by key.

use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_findings::Level;
use globset::{Glob, GlobMatcher};
use serde::{Deserialize, Serialize};

/// The test-code rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// A test over its limit of lines of code, literal data apart.
    TestLength,
    /// A test file, or a Rust `#[cfg(test)]` module, over its limit of lines of code.
    TestFileLength,
    /// A test whose cyclomatic or cognitive complexity is over its limit. A heuristic, so it
    /// warns at most: a project may not set it to fail.
    TestLogic,
    /// A fixed sleep in test code. A heuristic, so it warns at most.
    TestSleep,
    /// An assertion that real time passed, so the test waits for a real timer. A heuristic, so
    /// it warns at most.
    TestRealClock,
    /// A fixed port bound or connected to. The four rules on shared state are heuristics, so
    /// they warn at most.
    TestFixedPort,
    /// A file written at a fixed path outside a temporary folder the test owns.
    TestSharedPath,
    /// A change to the process's environment or working directory that nothing restores.
    TestGlobalEnv,
    /// A fixed database name changed or connected to on a shared server.
    TestSharedDatabase,
}

/// The rule id of a finding about an allow comment itself, such as one with no reason.
pub const ALLOW: &str = "allow";

impl Rule {
    pub const ALL: [Rule; 9] = [
        Self::TestLength,
        Self::TestFileLength,
        Self::TestLogic,
        Self::TestSleep,
        Self::TestRealClock,
        Self::TestFixedPort,
        Self::TestSharedPath,
        Self::TestGlobalEnv,
        Self::TestSharedDatabase,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::TestLength => "test-length",
            Self::TestFileLength => "test-file-length",
            Self::TestLogic => "test-logic",
            Self::TestSleep => "test-sleep",
            Self::TestRealClock => "test-real-clock",
            Self::TestFixedPort => "test-fixed-port",
            Self::TestSharedPath => "test-shared-path",
            Self::TestGlobalEnv => "test-global-env",
            Self::TestSharedDatabase => "test-shared-database",
        }
    }

    /// Whether a project may set the rule to fail: only a length, which is a count, may.
    pub const fn may_fail(self) -> bool {
        matches!(self, Self::TestLength | Self::TestFileLength)
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.id() == id)
    }
}

/// What a rule's finding does to a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Enforce {
    Off,
    /// Reported; the run still passes.
    Warn,
    /// Reported as an error; the run fails.
    Fail,
}

impl Enforce {
    /// The level a finding takes, or `None` when the rule is off.
    pub const fn level(self) -> Option<Level> {
        match self {
            Self::Off => None,
            Self::Warn => Some(Level::Warning),
            Self::Fail => Some(Level::Error),
        }
    }
}

/// The limits and levels that apply to one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Policy {
    /// Lines of code a test may have, literal data apart. `AGENTS.md`'s function limit.
    pub test_length: u32,
    pub test_length_level: Enforce,
    /// Lines of code a test file may have, where `ctl check` warns about a long file.
    pub test_file_length: u32,
    pub test_file_length_level: Enforce,
    /// The `project-testing` skill's complexity floor.
    pub cyclomatic: u32,
    pub cognitive: u32,
    pub test_logic_level: Enforce,
    pub test_sleep_level: Enforce,
    pub test_real_clock_level: Enforce,
    pub test_fixed_port_level: Enforce,
    pub test_shared_path_level: Enforce,
    pub test_global_env_level: Enforce,
    pub test_shared_database_level: Enforce,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            test_length: 40,
            test_length_level: Enforce::Warn,
            test_file_length: 500,
            test_file_length_level: Enforce::Warn,
            cyclomatic: 10,
            cognitive: 15,
            test_logic_level: Enforce::Warn,
            test_sleep_level: Enforce::Warn,
            test_real_clock_level: Enforce::Warn,
            test_fixed_port_level: Enforce::Warn,
            test_shared_path_level: Enforce::Warn,
            test_global_env_level: Enforce::Warn,
            test_shared_database_level: Enforce::Warn,
        }
    }
}

impl Policy {
    /// Validates the limits and supported enforcement levels.
    pub fn validate(&self) -> fast_gate_diag::Result<()> {
        check_limits(self)
    }

    pub const fn enforce(&self, rule: Rule) -> Enforce {
        match rule {
            Rule::TestLength => self.test_length_level,
            Rule::TestFileLength => self.test_file_length_level,
            Rule::TestLogic => self.test_logic_level,
            Rule::TestSleep => self.test_sleep_level,
            Rule::TestRealClock => self.test_real_clock_level,
            Rule::TestFixedPort => self.test_fixed_port_level,
            Rule::TestSharedPath => self.test_shared_path_level,
            Rule::TestGlobalEnv => self.test_global_env_level,
            Rule::TestSharedDatabase => self.test_shared_database_level,
        }
    }

    /// Whether any rule is set to fail, so a file that could not be read is an error.
    pub fn any_fail(&self) -> bool {
        Rule::ALL.iter().any(|r| self.enforce(*r) == Enforce::Fail)
    }
}

/// The keys an override sets; the others keep the project's value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Patch {
    pub test_length: Option<u32>,
    pub test_length_level: Option<Enforce>,
    pub test_file_length: Option<u32>,
    pub test_file_length_level: Option<Enforce>,
    pub cyclomatic: Option<u32>,
    pub cognitive: Option<u32>,
    pub test_logic_level: Option<Enforce>,
    pub test_sleep_level: Option<Enforce>,
    pub test_real_clock_level: Option<Enforce>,
    pub test_fixed_port_level: Option<Enforce>,
    pub test_shared_path_level: Option<Enforce>,
    pub test_global_env_level: Option<Enforce>,
    pub test_shared_database_level: Option<Enforce>,
}

impl Patch {
    fn apply(&self, p: &mut Policy) {
        p.test_length = self.test_length.unwrap_or(p.test_length);
        p.test_length_level = self.test_length_level.unwrap_or(p.test_length_level);
        p.test_file_length = self.test_file_length.unwrap_or(p.test_file_length);
        p.test_file_length_level = self
            .test_file_length_level
            .unwrap_or(p.test_file_length_level);
        p.cyclomatic = self.cyclomatic.unwrap_or(p.cyclomatic);
        p.cognitive = self.cognitive.unwrap_or(p.cognitive);
        p.test_logic_level = self.test_logic_level.unwrap_or(p.test_logic_level);
        p.test_sleep_level = self.test_sleep_level.unwrap_or(p.test_sleep_level);
        p.test_real_clock_level = self
            .test_real_clock_level
            .unwrap_or(p.test_real_clock_level);
        let keep = |new: Option<Enforce>, old: Enforce| new.unwrap_or(old);
        p.test_fixed_port_level = keep(self.test_fixed_port_level, p.test_fixed_port_level);
        p.test_shared_path_level = keep(self.test_shared_path_level, p.test_shared_path_level);
        p.test_global_env_level = keep(self.test_global_env_level, p.test_global_env_level);
        p.test_shared_database_level = keep(
            self.test_shared_database_level,
            p.test_shared_database_level,
        );
    }
}

#[derive(Debug, Clone)]
struct Override {
    matcher: GlobMatcher,
    patch: Patch,
}

/// The project's policy and its overrides.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    base: Policy,
    overrides: Vec<Override>,
}

impl Settings {
    pub fn new(base: Policy) -> fast_gate_diag::Result<Self> {
        base.validate()?;
        Ok(Self {
            base,
            overrides: Vec::new(),
        })
    }

    /// Adds an override for the project paths `glob` matches; `*` stays inside one folder.
    pub fn with_override(mut self, glob: &str, patch: Patch) -> fast_gate_diag::Result<Self> {
        let matcher = globset::GlobBuilder::new(glob)
            .literal_separator(true)
            .build()
            .map(|g: Glob| g.compile_matcher())
            .map_err(|e| setting(format!("the override glob `{glob}` does not compile: {e}")))?;
        let mut probe = self.base;
        patch.apply(&mut probe);
        probe.validate()?;
        self.overrides.push(Override { matcher, patch });
        Ok(self)
    }

    /// The policy for one project path.
    pub fn for_path(&self, path: &str) -> Policy {
        let mut p = self.base;
        for o in self.overrides.iter().filter(|o| o.matcher.is_match(path)) {
            o.patch.apply(&mut p);
        }
        p
    }
}

fn setting(cause: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::TEST_RULE_SETTING, cause))
}

fn check_limits(p: &Policy) -> fast_gate_diag::Result<()> {
    // Complexity or a sleep only suggests a problem; a length is a count.
    if let Some(rule) = Rule::ALL
        .into_iter()
        .find(|r| !r.may_fail() && p.enforce(*r) == Enforce::Fail)
    {
        return Err(setting(format!(
            "{} is a heuristic, so it warns at most; set it to `warn` or `off`. Only \
             test-length and test-file-length may fail",
            rule.id()
        )));
    }
    let limits = [
        ("test-length", p.test_length),
        ("test-file-length", p.test_file_length),
        ("cyclomatic", p.cyclomatic),
        ("cognitive", p.cognitive),
    ];
    match limits.iter().find(|(_, v)| *v == 0) {
        Some((name, _)) => Err(setting(format!(
            "the {name} limit is 0; set a rule `off` to turn it off"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_matching_override_wins_key_by_key() {
        let s = Settings::new(Policy::default())
            .and_then(|s| {
                s.with_override(
                    "apps/**",
                    Patch {
                        test_length: Some(60),
                        test_length_level: Some(Enforce::Fail),
                        ..Patch::default()
                    },
                )
            })
            .and_then(|s| {
                s.with_override(
                    "apps/legacy/**",
                    Patch {
                        test_length: Some(120),
                        ..Patch::default()
                    },
                )
            })
            .expect("settings");
        assert_eq!(s.for_path("lib/a.rs"), Policy::default());
        let legacy = s.for_path("apps/legacy/x_test.py");
        assert_eq!(
            (legacy.test_length, legacy.test_length_level),
            (120, Enforce::Fail)
        );
        assert_eq!(s.for_path("apps/new/x_test.py").test_length, 60);
    }

    #[test]
    fn a_zero_limit_and_a_bad_glob_are_refused() {
        let zero = Policy {
            cognitive: 0,
            ..Policy::default()
        };
        assert_eq!(Settings::new(zero).expect_err("zero").code.id, "FG9011");
        let bad = Settings::default().with_override("a/[", Patch::default());
        assert_eq!(bad.expect_err("glob").code.id, "FG9011");
    }

    #[test]
    fn a_heuristic_may_warn_but_never_fail() {
        let fail = Policy {
            test_logic_level: Enforce::Fail,
            ..Policy::default()
        };
        assert_eq!(Settings::new(fail).expect_err("fail").code.id, "FG9011");
        let sleep = Policy {
            test_sleep_level: Enforce::Fail,
            ..Policy::default()
        };
        assert_eq!(Settings::new(sleep).expect_err("sleep").code.id, "FG9011");
        let port = Policy {
            test_fixed_port_level: Enforce::Fail,
            ..Policy::default()
        };
        assert_eq!(Settings::new(port).expect_err("port").code.id, "FG9011");
        let patch = Patch {
            test_real_clock_level: Some(Enforce::Fail),
            ..Patch::default()
        };
        let over = Settings::default().with_override("apps/**", patch);
        assert_eq!(over.expect_err("override").code.id, "FG9011");
        let allowed: Vec<_> = Rule::ALL.into_iter().filter(|r| r.may_fail()).collect();
        assert_eq!(allowed, [Rule::TestLength, Rule::TestFileLength]);
    }
}

//! The numbers that stand in a stored graph for the words of this crate.
//!
//! A graph lives longer than the program that wrote it. So a number never changes its meaning, a new
//! word gets a new number, and the number of a word that is given up is not used again.

use crate::input::InputKind;

/// What a name is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub(super) enum Kind {
    /// A file, by its path from the checkout's root, or by its full path outside.
    File = 1,
    /// All files that one rule of a target takes.
    Group = 2,
    /// What a collector of the run found that no file holds, such as a tool's version.
    Fact = 3,
    /// A test target, a part of one, or a command.
    Test = 4,
    /// A lint, a type check or another check of a tool.
    Check = 5,
    Case = 6,
    /// A program that a build made and that holds tests, by its runner's name for it.
    Program = 7,
    /// The look at a checkout's files that a list of them was made from. It has one name.
    Look = 8,
}

/// What a name is to the work whose list it stands in. Two files that change their roles make
/// another work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub(crate) enum Role {
    // What the work holds, so another content is another work.
    // Older graphs use 1 for configuration files. Only tests may write it.
    #[cfg(test)]
    LegacyConfig = 1,
    Tool = 2,
    InstallMarker = 3,
    ToolSettings = 4,
    Declared = 5,
    Counted = 6,
    Fact = 7,
    /// A file of the project that a command names.
    Named = 8,
    // What only the run told, so each reader compares it with its own files.
    BuiltFrom = 16,
    BuiltFromFolder = 17,
    BuiltThroughLink = 18,
    Opened = 19,
    OpenedFolder = 20,
    OpenedLink = 21,
    /// A retained JUnit report written by a command, kept in fastgate's home.
    Report = 22,
    BuiltIfReadable = 23,
    ScriptWatch = 24,
    // What the run found.
    Passed = 32,
    Skipped = 33,
    Failed = 34,
    Covered = 35,
    /// A test program that it ran.
    Ran = 36,
    LeftOut = 37,
    Unreported = 38,
}

impl Kind {
    /// That of a check that a tool makes, or of a test.
    pub(super) const fn of(check: bool) -> Self {
        if check { Self::Check } else { Self::Test }
    }
}

/// The part of a pass's key for the files that a command names.
pub(crate) const NAMED: &str = "named files";

impl Role {
    /// The part of a pass's key that the inputs of this role make.
    pub(crate) const fn part(self) -> &'static str {
        match self {
            Self::Tool => "tools",
            Self::InstallMarker => "install marker",
            Self::ToolSettings => "lockfiles and tool settings",
            Self::Named => NAMED,
            _ => "declared inputs",
        }
    }

    /// The role of a file that a build read, or that a test opened when nothing was `built` from it.
    /// It says how the run looked at it too.
    pub(super) const fn beside(kind: InputKind, built: bool) -> Self {
        match (kind, built) {
            (InputKind::CompiledReadable, _) => Self::BuiltIfReadable,
            (InputKind::CompiledDir, true) => Self::BuiltFromFolder,
            (InputKind::CompiledLink, true) => Self::BuiltThroughLink,
            (_, true) => Self::BuiltFrom,
            (InputKind::CompiledDir, false) => Self::OpenedFolder,
            (InputKind::CompiledLink, false) => Self::OpenedLink,
            (_, false) => Self::Opened,
        }
    }

    /// How a file of this role is looked at, as [`Self::beside`] took it.
    pub(super) const fn looked_at(self) -> InputKind {
        match self {
            Self::BuiltFromFolder | Self::OpenedFolder => InputKind::CompiledDir,
            Self::BuiltThroughLink | Self::OpenedLink => InputKind::CompiledLink,
            Self::BuiltIfReadable => InputKind::CompiledReadable,
            Self::Report => InputKind::NativeContent,
            _ => InputKind::CompiledBytes,
        }
    }

    /// The role of what a run found that bears `number`.
    pub(super) fn found_of(number: u8) -> Option<Self> {
        let all = [
            Self::Passed,
            Self::Skipped,
            Self::Failed,
            Self::Covered,
            Self::Ran,
            Self::LeftOut,
            Self::Unreported,
        ];
        all.into_iter().find(|role| *role as u8 == number)
    }

    /// The role beside the work that bears `number`.
    pub(super) fn beside_of(number: u8) -> Option<Self> {
        let all = [
            Self::BuiltFrom,
            Self::BuiltFromFolder,
            Self::BuiltThroughLink,
            Self::Opened,
            Self::OpenedFolder,
            Self::OpenedLink,
            Self::Report,
            Self::BuiltIfReadable,
            Self::ScriptWatch,
        ];
        all.into_iter().find(|role| *role as u8 == number)
    }
}

/// What a detail of a result says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Says {
    /// The parts of the work's key, each with its hash.
    Key = 1,
    /// What was asked for.
    Asked = 2,
    /// How it was built.
    Built = 3,
    /// The content of each file of the roles from [`Role::BuiltFrom`] on.
    Rests = 4,
    /// The run it comes from, and the numbers that the history knows it by.
    Origin = 5,
    // Value 6 is retired.
    /// What the run found that no file holds, each fact by its name.
    Facts = 7,
    /// What a run needs of a green to answer from it, beside the list of what it found.
    Verdict = 8,
    /// Which files say that a build folder still holds the build that its tests came from.
    Held = 9,
    ScriptOutput = 10,
    Tools = 11,
}

#[test]
fn a_number_keeps_its_meaning() {
    use Kind as K;
    let kinds = [
        (K::File, 1),
        (K::Group, 2),
        (K::Fact, 3),
        (K::Test, 4),
        (K::Check, 5),
        (K::Case, 6),
        (K::Program, 7),
        (K::Look, 8),
    ];
    use Role as R;
    let roles = [
        (R::LegacyConfig, 1),
        (R::Tool, 2),
        (R::InstallMarker, 3),
        (R::ToolSettings, 4),
        (R::Declared, 5),
        (R::Counted, 6),
        (R::Fact, 7),
        (R::Named, 8),
        (R::BuiltFrom, 16),
        (R::BuiltFromFolder, 17),
        (R::BuiltThroughLink, 18),
        (R::Opened, 19),
        (R::OpenedFolder, 20),
        (R::OpenedLink, 21),
        (R::Report, 22),
        (R::BuiltIfReadable, 23),
        (R::ScriptWatch, 24),
        (R::Passed, 32),
        (R::Skipped, 33),
        (R::Failed, 34),
        (R::Covered, 35),
        (R::Ran, 36),
        (R::LeftOut, 37),
        (R::Unreported, 38),
    ];
    let says = [
        (Says::Key, 1),
        (Says::Asked, 2),
        (Says::Built, 3),
        (Says::Rests, 4),
        (Says::Origin, 5),
        (Says::Facts, 7),
        (Says::Verdict, 8),
        (Says::Held, 9),
        (Says::ScriptOutput, 10),
        (Says::Tools, 11),
    ];
    let same = kinds.iter().all(|(kind, number)| *kind as u8 == *number)
        && roles.iter().all(|(role, number)| *role as u8 == *number)
        && says.iter().all(|(says, number)| *says as u8 == *number);
    assert!(
        same,
        "stored graphs hold these numbers, so add one and change none"
    );
}

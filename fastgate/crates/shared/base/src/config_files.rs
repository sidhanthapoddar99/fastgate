//! The names of the config's files as a message gives them to a person, in one place, so that every
//! message names the same file.

/// The main file of each folder of settings: the project's `.fastgate/`, a person's
/// `.fastgate/local/` and the home.
pub const MAIN: &str = "fastgate.yaml";
/// The main file of the form before 0.9.0, which nothing reads any more.
pub const OLD_MAIN: &str = "fastgate.toml";
/// The name that fastgate 0.9.0 gave the computer's old settings when it moved them. No fastgate
/// reads it.
pub const OLD_ASIDE: &str = "fastgate.toml.old";

/// The project's own settings, and the normal values of every check.
pub const PROJECT: &str = ".fastgate/fastgate.yaml";
/// The settings of this computer, for all projects.
pub const HOME: &str = "~/.fastgate/fastgate.yaml";

//! The names of the config's files as a message gives them to a person, in one place, so that every
//! message names the same file.

/// The main file of each folder of settings: the project's `.fastgate/`, a person's
/// `.fastgate/local/` and the home.
pub const MAIN: &str = "fastgate.yaml";
/// The main file of the form before 0.9.0, which only `fastgate config migrate` reads.
pub const OLD_MAIN: &str = "fastgate.toml";
/// The name that the computer's old settings get when they are moved. No fastgate reads it.
pub const OLD_ASIDE: &str = "fastgate.toml.old";

/// The project's own settings, and the normal values of every check.
pub const PROJECT: &str = ".fastgate/fastgate.yaml";
/// The settings of this computer, for all projects.
pub const HOME: &str = "~/.fastgate/fastgate.yaml";

/// The file of the boundary that holds `check`, by the check's name, such as `api.unit`. A boundary's
/// own name works too.
pub fn boundary_of(check: &str) -> String {
    let name = check
        .split_once('.')
        .map_or(check, |(boundary, _)| boundary);
    format!(".fastgate/boundaries/{name}.yaml")
}

#[cfg(test)]
mod tests {
    use super::boundary_of;

    #[test]
    fn a_check_lies_in_the_file_of_its_boundary() {
        assert_eq!(boundary_of("api.unit"), ".fastgate/boundaries/api.yaml");
        assert_eq!(boundary_of("api"), ".fastgate/boundaries/api.yaml");
    }
}

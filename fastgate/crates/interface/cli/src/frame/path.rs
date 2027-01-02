//! Where in a command line the parser stopped, for the help and the errors of a command line clap
//! refused.

use clap::Command;

/// The command path where the parser stopped: each word that names a subcommand of the one before,
/// skipping flags and the values of flags that take one, until a word that names none, or until
/// `-h`, `--help`, `-V` or `--version`, which clap acts on where it meets them. So
/// `fastgate --help explain` is help for `fastgate` itself, as clap prints it.
pub(super) fn path_in_args(root: &Command, args: &[String]) -> Vec<String> {
    let mut cmd = root;
    let mut path = Vec::new();
    let mut words = args.iter().skip(1);
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        if acts_at_once(cmd, word) {
            break;
        }
        if word.starts_with('-') {
            if takes_separate_value(cmd, word) {
                words.next();
            }
            continue;
        }
        match cmd.find_subcommand(word) {
            Some(sub) => {
                path.push(word.clone());
                cmd = sub;
            }
            None => break,
        }
    }
    path
}

/// Whether a flag occurs at the root, before a subcommand or a parser stop.
pub(super) fn root_flag_in_args(root: &Command, args: &[String], flag: &str) -> bool {
    root_flag_at(root, args, |word| word == flag).is_some()
}

/// The index in `args` of the first root flag `is` accepts, before a subcommand or a parser stop:
/// `--`, a word that is not a flag, or help or version, which clap acts on where it meets them.
pub(super) fn root_flag_at(
    root: &Command,
    args: &[String],
    is: impl Fn(&str) -> bool,
) -> Option<usize> {
    let mut words = args.iter().enumerate().skip(1);
    while let Some((index, word)) = words.next() {
        if word == "--" || !word.starts_with('-') || acts_at_once(root, word) {
            return None;
        }
        if is(word) {
            return Some(index);
        }
        if takes_separate_value(root, word) {
            words.next();
        }
    }
    None
}

/// The index in `args` of the word that names the command: the first that is no root flag and no
/// value of one.
pub(super) fn command_at(root: &Command, args: &[String]) -> Option<usize> {
    let mut words = args.iter().enumerate().skip(1);
    while let Some((index, word)) = words.next() {
        if word == "--" || acts_at_once(root, word) {
            return None;
        }
        if !word.starts_with('-') {
            return Some(index);
        }
        if takes_separate_value(root, word) {
            words.next();
        }
    }
    None
}

/// Whether clap acts on help or version at `word` and stops: `-h`, `--help`, `-V`, `--version`, or
/// a cluster of short flags such as `-hV` or `-qh` that reaches `h` or `V` before a letter that
/// takes the rest of the cluster as its value.
fn acts_at_once(cmd: &Command, word: &str) -> bool {
    if word == "--help" || word == "--version" {
        return true;
    }
    let Some(cluster) = word.strip_prefix('-').filter(|c| !c.starts_with('-')) else {
        return false;
    };
    for c in cluster.chars() {
        if c == 'h' || c == 'V' {
            return true;
        }
        let takes_value = cmd
            .get_arguments()
            .find(|a| a.get_short() == Some(c))
            .is_some_and(|a| a.get_action().takes_values());
        if takes_value {
            return false;
        }
    }
    false
}

/// Whether `word`, a flag of `cmd`, takes its value as the next word: `--name value` or `-n value`,
/// not `--name=value` or `-nvalue`.
pub(super) fn takes_separate_value(cmd: &Command, word: &str) -> bool {
    let arg = if let Some(long) = word.strip_prefix("--") {
        if long.contains('=') {
            return false;
        }
        cmd.get_arguments().find(|a| a.get_long() == Some(long))
    } else {
        let mut chars = word.chars().skip(1);
        match (chars.next(), chars.next()) {
            (Some(c), None) => cmd.get_arguments().find(|a| a.get_short() == Some(c)),
            _ => None,
        }
    };
    arg.is_some_and(|a| a.get_action().takes_values())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Arg;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_flag_value_is_not_a_command_word() {
        let root = Command::new("fastgate")
            .arg(Arg::new("config").long("config").short('c'))
            .subcommand(Command::new("home").subcommand(Command::new("status")))
            .subcommand(Command::new("status"));
        let at = |s: &str| path_in_args(&root, &words(s));
        assert_eq!(at("fg --config status home status"), ["home", "status"]);
        assert_eq!(at("fg -c status home"), ["home"]);
        assert_eq!(at("fg --config=x home status"), ["home", "status"]);
        assert_eq!(at("fg -- home"), Vec::<String>::new());
        assert_eq!(at("fg --help home status"), Vec::<String>::new());
        assert_eq!(at("fg home -h status"), ["home"]);
        assert_eq!(at("fg -hV home status"), Vec::<String>::new());
        assert_eq!(at("fg home -Vh status"), ["home"]);
        assert_eq!(
            at("fg -ch home"),
            ["home"],
            "h is the value of -c, not help"
        );
    }
}

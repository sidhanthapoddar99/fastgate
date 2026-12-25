//! The connections that one launch of a target gets from its services, apart from those that lead to
//! another database.

use std::collections::BTreeMap;
use std::ffi::OsString;

/// The binding of a launch to what its services hand it.
pub struct Copy {
    /// The variables that lead to it.
    pub set: BTreeMap<String, String>,
    /// The variables of the target that lead to another database, which the launch must not see.
    pub removed: Vec<String>,
}

impl Copy {
    /// A binding to no database, for a launch that gets nothing from the target's services, such as
    /// the listing of its tests: it takes away every variable that the launch starting from `env`
    /// sees and that leads to a database.
    pub fn none(env: &fastgate_base::env::LaunchEnv) -> Self {
        Self::none_over(env, std::env::vars_os())
    }

    /// The same over `inherited`, fastgate's own variables. A value that is not text is judged by
    /// its text part, and a name that is not text leads nowhere a database name could.
    fn none_over(
        env: &fastgate_base::env::LaunchEnv,
        inherited: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        let ambient = env.inherits(inherited).filter_map(|(name, value)| {
            let name = name.into_string().ok()?;
            let value = value.to_string_lossy().into_owned();
            (!env.set.contains_key(&name)).then_some((name, value))
        });
        let removed = env
            .set
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .chain(ambient)
            .filter(|(name, value)| fastgate_base::env::leads_to_database(name, value))
            .map(|(name, _)| name)
            .collect();
        Self {
            set: BTreeMap::new(),
            removed,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A launch bound to no database loses every variable that leads to one, the target's and
    /// fastgate's own alike, and keeps the rest. A strict launch inherits nothing to take away, and a
    /// value that is not text is read, not a reason to stop.
    #[test]
    fn a_binding_to_no_database_takes_away_every_connection() {
        use fastgate_base::env::LaunchEnv;
        use std::os::unix::ffi::OsStringExt;
        let set = BTreeMap::from([
            ("DATABASE_URL".to_owned(), "postgres://dev/dev".to_owned()),
            ("OTHER".to_owned(), "postgres://u:p@h/d".to_owned()),
            ("OWN".to_owned(), "own".to_owned()),
        ]);
        let not_text = OsString::from_vec(vec![b'x', 0xff]);
        let inherited = || {
            [
                (OsString::from("PGSERVICE"), OsString::from("dev")),
                (OsString::from("ODD"), not_text.clone()),
            ]
        };
        let names = |env: &LaunchEnv| Copy::none_over(env, inherited()).removed;
        let inheriting = LaunchEnv {
            set: set.clone(),
            ..LaunchEnv::default()
        };
        assert_eq!(names(&inheriting), ["DATABASE_URL", "OTHER", "PGSERVICE"]);
        let strict = LaunchEnv {
            set,
            isolated: true,
            removed: Vec::new(),
        };
        assert_eq!(names(&strict), ["DATABASE_URL", "OTHER"]);
    }
}

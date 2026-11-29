//! One module per command. Each exports `pub const SPEC: frame::spec::Spec`, and registers with one
//! line in the list below, which sets the order of `fast-gate --help` within each group.

use crate::frame::spec::Spec;

macro_rules! commands {
    ($($name:ident),* $(,)?) => {
        $(pub mod $name;)*
        /// Every registered command, in registration order.
        pub const ALL: &[&Spec] = &[$(&$name::SPEC),*];
    };
}

commands! {
    help,
    explain,
    schema,
    home,
}

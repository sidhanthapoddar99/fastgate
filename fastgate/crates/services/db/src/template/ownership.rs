//! Proof of ownership follows a template through publication and retirement renames.

use crate::server::sql_error;
use crate::wire::{Conn, ident as q, literal};

pub(super) struct Artifact {
    oid: u32,
    pub(super) template: bool,
    sealed: bool,
    owner: bool,
    description: Option<String>,
}

impl Artifact {
    pub(super) fn owned(&self, password: &str) -> bool {
        self.owner
            && self.description.as_deref().is_some_and(|value| {
                value == self.marker(password, false) || value == self.marker(password, true)
            })
    }

    pub(super) fn sealed(&self, password: &str) -> bool {
        self.owner
            && self.sealed
            && self.description.as_deref() == Some(&self.marker(password, true))
    }

    fn marker(&self, password: &str, sealed: bool) -> String {
        let prefix = if sealed {
            super::SEALED
        } else {
            "fast-gate template build"
        };
        let account = rustix::process::geteuid().as_raw();
        let message = format!("fast-gate artifact v1:{account}:{}:{prefix}", self.oid);
        let signature = crate::wire::scram::hmac(password.as_bytes(), message.as_bytes());
        format!("{prefix} {}", fastgate_base::hex::encode(signature))
    }
}

pub(super) fn lookup(mgmt: &mut Conn, name: &str) -> fastgate_diag::Result<Option<Artifact>> {
    let rows = mgmt
        .query(&format!(
            "SELECT oid::text, datistemplate,
                NOT datallowconn AND NOT datistemplate,
                pg_get_userbyid(datdba) = current_user, shobj_description(oid, 'pg_database')
           FROM pg_database WHERE datname = {}",
            literal(name),
        ))
        .map_err(|error| sql_error("read artifact ownership", &error))?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let oid = row
        .first()
        .and_then(Option::as_deref)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| super::failed("the artifact's catalog identity is unreadable".into()))?;
    Ok(Some(Artifact {
        oid,
        template: flag(row, 1),
        sealed: flag(row, 2),
        owner: flag(row, 3),
        description: row.get(4).cloned().flatten(),
    }))
}

fn flag(row: &[Option<String>], index: usize) -> bool {
    row.get(index).and_then(Option::as_deref) == Some("t")
}

pub(super) fn mark(
    mgmt: &mut Conn,
    name: &str,
    password: &str,
    sealed: bool,
) -> fastgate_diag::Result<()> {
    let artifact = lookup(mgmt, name)?
        .filter(|artifact| artifact.owner && (!sealed || artifact.owned(password)))
        .ok_or_else(|| {
            super::failed(format!(
                "refused to mark {name}: its owner could not be proved"
            ))
        })?;
    mgmt.execute(&format!(
        "COMMENT ON DATABASE {} IS {}",
        q(name),
        literal(&artifact.marker(password, sealed))
    ))
    .map_err(|error| sql_error("mark the template artifact", &error))
}

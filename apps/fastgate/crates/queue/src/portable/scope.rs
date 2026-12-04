//! Systemd scopes are a Linux backend. Portable commands use exec's native supervisor.

pub fn state() -> Result<bool, String> {
    Ok(false)
}

pub fn available() -> bool {
    false
}

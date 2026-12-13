//! Passwords live in the OS keychain, keyed by connection id.

use anyhow::Result;

const SERVICE: &str = "rdm";

fn entry(connection_id: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(SERVICE, connection_id)?)
}

/// The saved password, or `None` when nothing is saved for this connection.
pub fn password(connection_id: &str) -> Result<Option<String>> {
    match entry(connection_id)?.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn set_password(connection_id: &str, password: &str) -> Result<()> {
    Ok(entry(connection_id)?.set_password(password)?)
}

/// Removes the saved password; succeeds when there was none.
pub fn delete_password(connection_id: &str) -> Result<()> {
    match entry(connection_id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

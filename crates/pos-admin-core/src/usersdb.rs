//! Manager password check against the Python POS's `users.db`.
//!
//! The Python app (`core/db_users.py`) trims and UPPER-cases the password, then stores
//! `salt:sha256(salt + password)` as hex. Passwords are therefore case-insensitive. This module
//! reproduces that check read-only; a test uses a hash made by the Python code itself.

use crate::error::{Error, Result};
use crate::paths::DataDir;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manager {
    pub id: i64,
    pub username: String,
    pub full_name: String,
}

/// Does `password` match the stored `salt:hash` the way the Python app checks it?
pub fn password_matches(password: &str, stored: &str) -> bool {
    let Some((salt, hash)) = stored.split_once(':') else {
        return false;
    };
    let normalised = password.trim().to_uppercase();
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(normalised.as_bytes());
    let candidate = hex::encode(h.finalize());
    candidate.as_bytes().ct_eq(hash.as_bytes()).into()
}

fn open_read_only(data: &DataDir) -> Result<Connection> {
    let path = data.users_db();
    if !path.exists() {
        return Err(Error::Invalid(format!("users.db not found in {}", data.path().display())));
    }
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

/// Returns the active manager whose password this is. Supervisors do not count: pairing and
/// cancelling keys are manager-only. Errors with `NoManager` when the shop has no active manager.
pub fn verify_manager(data: &DataDir, password: &str) -> Result<Manager> {
    let con = open_read_only(data)?;
    let mut stmt = con.prepare(
        "SELECT id, username, full_name, password_hash FROM users WHERE role = 'manager' AND is_active = 1",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            Manager { id: r.get(0)?, username: r.get(1)?, full_name: r.get(2)? },
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut any = false;
    for row in rows {
        let (m, stored) = row?;
        any = true;
        if password_matches(password, &stored) {
            return Ok(m);
        }
    }
    if any {
        Err(Error::BadManagerPassword)
    } else {
        Err(Error::NoManager)
    }
}

//! The actions that need a manager's approval: pairing a stick with a shop, and cancelling one.
//! Each checks the manager password against `users.db` (managers only, as designed) and writes the
//! outcome, good or bad, to the admin log.

use crate::admindb::{AdminDb, PairedKey};
use crate::error::{Error, Result};
use crate::keyfile::KeyFile;
use crate::paths::DataDir;
use crate::usersdb::{verify_manager, Manager};

fn approve(admin: &AdminDb, data: &DataDir, action: &str, detail: &str, password: &str) -> Result<Manager> {
    match verify_manager(data, password) {
        Ok(m) => Ok(m),
        Err(e @ (Error::BadManagerPassword | Error::NoManager)) => {
            admin.log(None, action, &format!("refused: {e}; {detail}"), false, None)?;
            Err(e)
        }
        Err(e) => Err(e),
    }
}

/// Pair this stick's public key with the shop. Returns the new key id.
pub fn pair_key(data: &DataDir, key: &KeyFile, manager_password: &str) -> Result<i64> {
    let admin = AdminDb::open(data)?;
    let detail = format!("key '{}' {}", key.label, &key.public_hex()[..12]);
    let manager = approve(&admin, data, "pair", &detail, manager_password)?;
    match admin.pair(&key.public_hex(), &key.label, &manager.username) {
        Ok(id) => {
            admin.log(Some((id, &key.label)), "pair", &detail, true, Some(&manager.username))?;
            Ok(id)
        }
        Err(e) => {
            admin.log(None, "pair", &format!("refused: {e}; {detail}"), false, Some(&manager.username))?;
            Err(e)
        }
    }
}

/// Cancel a paired key (a lost stick). Works from any PC with a manager password; it does not need
/// a signed-in stick, because the lost one may be the only one the shop had.
pub fn revoke_key(data: &DataDir, key_id: i64, reason: &str, manager_password: &str) -> Result<PairedKey> {
    let admin = AdminDb::open(data)?;
    let detail = format!("key {key_id}");
    let manager = approve(&admin, data, "revoke", &detail, manager_password)?;
    match admin.revoke(key_id, reason, &manager.username) {
        Ok(k) => {
            admin.log(Some((k.id, &k.label)), "revoke", &format!("{detail}; reason: {reason}"), true, Some(&manager.username))?;
            Ok(k)
        }
        Err(e) => {
            admin.log(None, "revoke", &format!("refused: {e}; {detail}"), false, Some(&manager.username))?;
            Err(e)
        }
    }
}

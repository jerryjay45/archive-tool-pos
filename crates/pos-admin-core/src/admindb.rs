//! `admin.db`: the keys paired with this shop and the log of everything the tool did.
//! It lives beside the POS databases but is a file of the tool's own, so neither POS app changes.

use crate::error::{Error, Result};
use crate::paths::DataDir;
use rusqlite::{params, Connection, OptionalExtension};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS paired_keys (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    label          TEXT NOT NULL,
    public_key     TEXT NOT NULL UNIQUE,
    paired_at      TEXT NOT NULL DEFAULT (datetime('now', 'localtime')),
    approved_by    TEXT NOT NULL,
    revoked_at     TEXT DEFAULT NULL,
    revoked_by     TEXT DEFAULT NULL,
    revoked_reason TEXT DEFAULT NULL
);
CREATE TABLE IF NOT EXISTS admin_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at          TEXT NOT NULL DEFAULT (datetime('now', 'localtime')),
    key_id      INTEGER DEFAULT NULL,
    key_label   TEXT DEFAULT NULL,
    action      TEXT NOT NULL,
    detail      TEXT NOT NULL DEFAULT '',
    ok          INTEGER NOT NULL DEFAULT 1,
    approved_by TEXT DEFAULT NULL
);
-- The log is append-only through the tool: edits and deletes are refused.
CREATE TRIGGER IF NOT EXISTS admin_log_no_update BEFORE UPDATE ON admin_log
BEGIN SELECT RAISE(ABORT, 'admin_log is append-only'); END;
CREATE TRIGGER IF NOT EXISTS admin_log_no_delete BEFORE DELETE ON admin_log
BEGIN SELECT RAISE(ABORT, 'admin_log is append-only'); END;
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedKey {
    pub id: i64,
    pub label: String,
    pub public_key: String,
    pub paired_at: String,
    pub approved_by: String,
    pub revoked_at: Option<String>,
    pub revoked_by: Option<String>,
    pub revoked_reason: Option<String>,
}

impl PairedKey {
    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub id: i64,
    pub at: String,
    pub key_id: Option<i64>,
    pub key_label: Option<String>,
    pub action: String,
    pub detail: String,
    pub ok: bool,
    pub approved_by: Option<String>,
}

pub struct AdminDb {
    con: Connection,
}

fn row_to_key(r: &rusqlite::Row<'_>) -> rusqlite::Result<PairedKey> {
    Ok(PairedKey {
        id: r.get(0)?,
        label: r.get(1)?,
        public_key: r.get(2)?,
        paired_at: r.get(3)?,
        approved_by: r.get(4)?,
        revoked_at: r.get(5)?,
        revoked_by: r.get(6)?,
        revoked_reason: r.get(7)?,
    })
}

const KEY_COLS: &str = "id, label, public_key, paired_at, approved_by, revoked_at, revoked_by, revoked_reason";

impl AdminDb {
    /// Opens `admin.db`, creating it when missing. The data folder itself must already exist.
    pub fn open(data: &DataDir) -> Result<AdminDb> {
        if !data.path().is_dir() {
            return Err(Error::Invalid(format!("the data folder {} does not exist", data.path().display())));
        }
        let con = Connection::open(data.admin_db())?;
        con.busy_timeout(std::time::Duration::from_secs(5))?;
        con.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
        con.execute_batch(SCHEMA)?;
        Ok(AdminDb { con })
    }

    pub fn conn(&self) -> &Connection {
        &self.con
    }

    pub fn pair(&self, public_hex: &str, label: &str, approved_by: &str) -> Result<i64> {
        if let Some(k) = self.find_by_public(public_hex)? {
            return Err(if k.is_active() { Error::AlreadyPaired } else { Error::Revoked });
        }
        self.con.execute(
            "INSERT INTO paired_keys (label, public_key, approved_by) VALUES (?1, ?2, ?3)",
            params![label, public_hex, approved_by],
        )?;
        Ok(self.con.last_insert_rowid())
    }

    pub fn revoke(&self, id: i64, reason: &str, by: &str) -> Result<PairedKey> {
        let key = self.get(id)?.ok_or(Error::KeyNotFound(id))?;
        if !key.is_active() {
            return Err(Error::AlreadyRevoked(id));
        }
        self.con.execute(
            "UPDATE paired_keys SET revoked_at = datetime('now', 'localtime'), revoked_by = ?2, revoked_reason = ?3 \
             WHERE id = ?1 AND revoked_at IS NULL",
            params![id, by, reason],
        )?;
        Ok(self.get(id)?.ok_or(Error::KeyNotFound(id))?)
    }

    pub fn get(&self, id: i64) -> Result<Option<PairedKey>> {
        Ok(self
            .con
            .query_row(&format!("SELECT {KEY_COLS} FROM paired_keys WHERE id = ?1"), [id], row_to_key)
            .optional()?)
    }

    pub fn find_by_public(&self, public_hex: &str) -> Result<Option<PairedKey>> {
        Ok(self
            .con
            .query_row(&format!("SELECT {KEY_COLS} FROM paired_keys WHERE public_key = ?1"), [public_hex], row_to_key)
            .optional()?)
    }

    pub fn list_keys(&self) -> Result<Vec<PairedKey>> {
        let mut stmt = self.con.prepare(&format!("SELECT {KEY_COLS} FROM paired_keys ORDER BY id"))?;
        let rows = stmt.query_map([], row_to_key)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn log(
        &self,
        key: Option<(i64, &str)>,
        action: &str,
        detail: &str,
        ok: bool,
        approved_by: Option<&str>,
    ) -> Result<()> {
        self.con.execute(
            "INSERT INTO admin_log (key_id, key_label, action, detail, ok, approved_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![key.map(|k| k.0), key.map(|k| k.1), action, detail, ok as i64, approved_by],
        )?;
        Ok(())
    }

    /// Newest first.
    pub fn recent_log(&self, limit: u32) -> Result<Vec<LogEntry>> {
        let mut stmt = self.con.prepare(
            "SELECT id, at, key_id, key_label, action, detail, ok, approved_by FROM admin_log ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([limit], |r| {
                Ok(LogEntry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    key_id: r.get(2)?,
                    key_label: r.get(3)?,
                    action: r.get(4)?,
                    detail: r.get(5)?,
                    ok: r.get::<_, i64>(6)? != 0,
                    approved_by: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

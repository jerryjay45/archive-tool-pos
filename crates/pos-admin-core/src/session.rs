//! A signed-in session. Every action the tool offers goes through here, so each one is checked against a
//! paired key and written to the admin log, whichever front end (command line or window) called it.

use crate::admindb::{AdminDb, LogEntry, PairedKey};
use crate::auth::{self, SignedIn};
use crate::backup::{self, BackupResult};
use crate::error::Result;
use crate::paths::DataDir;
use crate::sales::{self, Found, Preview, Status};
use ed25519_dalek::SigningKey;
use std::path::Path;

pub struct Session {
    data: DataDir,
    admin: AdminDb,
    who: SignedIn,
}

impl Session {
    /// Sign in with an unlocked key. Fails (and logs the refusal) if the key is unknown or cancelled.
    pub fn start(data: DataDir, sk: &SigningKey) -> Result<Session> {
        let admin = AdminDb::open(&data)?;
        let who = auth::sign_in(&admin, sk)?;
        Ok(Session { data, admin, who })
    }

    pub fn who(&self) -> &SignedIn {
        &self.who
    }
    pub fn data(&self) -> &DataDir {
        &self.data
    }

    fn logged<T>(&self, action: &str, detail: &str, run: impl FnOnce() -> Result<T>, summary: impl FnOnce(&T) -> String) -> Result<T> {
        let key = Some((self.who.key_id, self.who.label.as_str()));
        match run() {
            Ok(v) => {
                let s = summary(&v);
                let d = if s.is_empty() { detail.to_string() } else if detail.is_empty() { s } else { format!("{detail}; {s}") };
                self.admin.log(key, action, &d, true, None)?;
                Ok(v)
            }
            Err(e) => {
                self.admin.log(key, action, &format!("{detail}; failed: {e}"), false, None)?;
                Err(e)
            }
        }
    }

    pub fn list_keys(&self) -> Result<Vec<PairedKey>> {
        self.admin.list_keys()
    }

    pub fn log_entries(&self, limit: u32) -> Result<Vec<LogEntry>> {
        self.admin.recent_log(limit)
    }

    pub fn status(&self) -> Result<Status> {
        self.logged("status", "", || sales::status(&self.data), |s| format!("{} receipts, {} archives", s.receipts, s.archives.len()))
    }

    pub fn preview(&self, keep_months: u32) -> Result<Preview> {
        self.logged(
            "preview",
            &format!("keep {keep_months} months"),
            || sales::preview(&self.data, keep_months, None),
            |p| format!("{} receipts could move", p.total_receipts),
        )
    }

    pub fn find(&self, number: &str) -> Result<Found> {
        self.logged("find", number.trim(), || sales::find(&self.data, number), |f| format!("found: {}", match &f.location {
            sales::Location::Live => "live file".to_string(),
            sales::Location::Archive(n) => n.clone(),
        }))
    }

    pub fn backup(&self, dest: Option<&Path>, keep: usize) -> Result<BackupResult> {
        self.logged(
            "backup",
            "",
            || backup::backup(&self.data, dest, keep),
            |b| format!("{} files to {}", b.files.len(), b.dir.display()),
        )
    }
}

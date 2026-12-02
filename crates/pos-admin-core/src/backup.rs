//! Backup of the shop's database files. Uses SQLite's online backup, which gives a consistent copy even
//! if a till has the file open, and never writes to the live files. Each copy is checked before the
//! backup counts as made, and old backups are only pruned after a new one has passed.

use crate::error::{Error, Result};
use crate::paths::DataDir;
use crate::sales::open_ro;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_KEEP: usize = 10;
const FILES: [&str; 4] = ["checkout.db", "users.db", "config.db", "products.db"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFile {
    pub name: String,
    pub bytes: u64,
    /// Receipts in the copy, for checkout.db.
    pub receipts: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupResult {
    pub dir: PathBuf,
    pub files: Vec<BackupFile>,
    pub pruned: Vec<String>,
}

/// Where backups go when `--to` is not given.
pub fn default_destination(data: &DataDir) -> PathBuf {
    data.path().join("admin-backups")
}

/// `backup_YYYYMMDD_HHMMSS` and nothing else, so pruning can never touch a folder the tool did not make.
pub fn is_backup_dir_name(name: &str) -> bool {
    let b = name.as_bytes();
    name.len() == 22
        && name.starts_with("backup_")
        && b[15] == b'_'
        && b[7..15].iter().all(u8::is_ascii_digit)
        && b[16..].iter().all(u8::is_ascii_digit)
}

pub(crate) fn stamp() -> Result<String> {
    let c = Connection::open_in_memory()?;
    Ok(c.query_row("SELECT strftime('%Y%m%d_%H%M%S', 'now', 'localtime')", [], |r| r.get(0))?)
}

fn copy_one(src: &Path, dest: &Path) -> Result<BackupFile> {
    {
        let from = open_ro(src)?;
        from.busy_timeout(Duration::from_secs(5))?;
        let mut to = Connection::open(dest)?;
        let b = rusqlite::backup::Backup::new(&from, &mut to)?;
        b.run_to_completion(256, Duration::from_millis(5), None)?;
    }
    // The copy is the tool's own file, so check it through a normal connection: a read-only one cannot
    // validate an FTS5 search index (the POS's products.db has one) and reports a false failure.
    let copy = rusqlite::Connection::open(dest)?;
    let verdict: String = copy.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if verdict != "ok" {
        return Err(Error::Invalid(format!("the copy of {name} failed its integrity check ({verdict}); the backup was discarded")));
    }
    let receipts = if name == "checkout.db" {
        Some(copy.query_row("SELECT COUNT(*) FROM receipts", [], |r| r.get(0))?)
    } else {
        None
    };
    Ok(BackupFile { name, bytes: std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0), receipts })
}

/// Back up every database file the shop has into `<dest>/backup_<time>/`, then keep only the newest `keep`
/// backup folders. If any file fails, the half-made folder is removed and nothing old is pruned.
pub fn backup(data: &DataDir, dest_root: Option<&Path>, keep: usize) -> Result<BackupResult> {
    if keep == 0 {
        return Err(Error::Invalid("keep at least 1 backup".into()));
    }
    let sources: Vec<PathBuf> = FILES.iter().map(|f| data.path().join(f)).filter(|p| p.exists()).collect();
    if sources.is_empty() {
        return Err(Error::Invalid(format!("no database files found in {}", data.path().display())));
    }
    let root = dest_root.map(Path::to_path_buf).unwrap_or_else(|| default_destination(data));
    std::fs::create_dir_all(&root)?;
    let dir = root.join(format!("backup_{}", stamp()?));
    if dir.exists() {
        return Err(Error::Invalid("a backup was made a second ago; wait a moment and try again".into()));
    }
    std::fs::create_dir(&dir)?;

    let mut files = vec![];
    for src in &sources {
        let dest = dir.join(src.file_name().unwrap_or_default());
        match copy_one(src, &dest) {
            Ok(f) => files.push(f),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        }
    }

    // Only now, with a good new backup in place, drop the oldest ones.
    let mut existing: Vec<String> = std::fs::read_dir(&root)?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_backup_dir_name(n))
        .collect();
    existing.sort();
    let mut pruned = vec![];
    while existing.len() > keep {
        let old = existing.remove(0);
        std::fs::remove_dir_all(root.join(&old))?;
        pruned.push(old);
    }
    Ok(BackupResult { dir, files, pruned })
}

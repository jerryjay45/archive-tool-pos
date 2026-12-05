//! Part 3: moving old sales out of the live `checkout.db` into yearly archive files, and bringing one
//! receipt back. This is the only part of the tool that changes sales data, so it follows the Python tool
//! (`tools/archive_sales.py`) rule for rule, and the two must stay interchangeable: an archive made by one
//! is read, found and restored by the other.
//!
//! What keeps it safe:
//! * a receipt is COPIED to `archive/sales_<year>.db` first and checked (row counts and money totals must
//!   match) before it is removed from the live file;
//! * a backup of the live file is made first (`archive/pre_archive_*.db`, the last 3 are kept);
//! * it refuses while a till session is open or any other program has the sales file open;
//! * receipts newer than the cutoff (never less than 6 months), the newest receipt of each terminal, and any
//!   receipt with a recent refund are never touched (see `sales::pick_receipts`);
//! * before the detail leaves, its totals are added to small summary tables that stay in the live file, so
//!   reports keep working; a restore takes them back out.

use crate::backup::stamp;
use crate::error::{Error, Result};
use crate::paths::DataDir;
use crate::sales::{self, archive_dir, archive_files, cutoff_for, open_ro, pick_receipts};
use rusqlite::{params, Connection, ErrorCode};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many `pre_archive_*.db` safety copies stay in the archive folder.
pub const KEEP_PRE_ARCHIVE: usize = 3;

const TABLES: [&str; 4] = ["receipts", "receipt_items", "refunds", "refund_items"];

/// Shared with the Python tool: the same tables, so either tool can keep adding to them.
pub const SUMMARY_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sales_daily (
    day TEXT NOT NULL, status TEXT NOT NULL, payment_method TEXT NOT NULL,
    receipts INTEGER NOT NULL DEFAULT 0, subtotal REAL NOT NULL DEFAULT 0, gct_amount REAL NOT NULL DEFAULT 0,
    discount_amount REAL NOT NULL DEFAULT 0, total REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (day, status, payment_method)
);
CREATE TABLE IF NOT EXISTS sales_monthly_items (
    month TEXT NOT NULL, product_id INTEGER NOT NULL DEFAULT 0, product_name TEXT NOT NULL,
    quantity INTEGER NOT NULL DEFAULT 0, amount REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (month, product_id, product_name)
);
CREATE TABLE IF NOT EXISTS sales_daily_refunds (
    day TEXT NOT NULL, refund_type TEXT NOT NULL,
    refunds INTEGER NOT NULL DEFAULT 0, amount REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (day, refund_type)
);
CREATE TABLE IF NOT EXISTS archive_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_at TEXT NOT NULL DEFAULT (datetime('now', 'localtime')),
    kind TEXT NOT NULL,
    archive_file TEXT NOT NULL,
    cutoff TEXT,
    receipts INTEGER NOT NULL, items INTEGER NOT NULL, total REAL NOT NULL
);
";

// ── results ─────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct YearMoved {
    pub year: String,
    pub file: PathBuf,
    pub receipts: i64,
    pub items: i64,
    pub money: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArchiveResult {
    pub cutoff: String,
    /// The safety copy of the live file made before anything moved (`None` when there was nothing to move).
    pub backup: Option<PathBuf>,
    pub years: Vec<YearMoved>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RestoreResult {
    pub number: String,
    pub from_file: PathBuf,
    pub receipts: i64,
    pub items: i64,
    pub money: f64,
    pub backup: PathBuf,
}

/// Row counts and money for the four tables, for the receipts in `temp._arch`. Two measures that are equal
/// mean a copy is complete.
#[derive(Debug, Clone, PartialEq)]
struct Measure {
    receipts: (i64, f64),
    items: (i64, f64),
    refunds: (i64, f64),
    refund_items: (i64, f64),
}

impl Measure {
    fn describe(&self) -> String {
        format!(
            "receipts {:?}, lines {:?}, refunds {:?}, refund lines {:?}",
            self.receipts, self.items, self.refunds, self.refund_items
        )
    }
    fn same_as(&self, other: &Measure) -> bool {
        let close = |a: (i64, f64), b: (i64, f64)| a.0 == b.0 && (a.1 - b.1).abs() < 0.005;
        close(self.receipts, other.receipts)
            && close(self.items, other.items)
            && close(self.refunds, other.refunds)
            && close(self.refund_items, other.refund_items)
    }
}

// ── connections and safety checks ───────────────────────────────────────────────────────────

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == ErrorCode::DatabaseBusy || f.code == ErrorCode::DatabaseLocked)
}

/// The live sales file, locked for this program alone. Fails if a till (or anything else) has it open.
fn open_exclusive(data: &DataDir) -> Result<Connection> {
    let path = data.checkout_db();
    if !path.exists() {
        return Err(Error::Invalid(format!("there is no checkout.db in {}", data.path().display())));
    }
    let con = Connection::open(&path)?;
    con.busy_timeout(Duration::from_secs(3))?;
    let locked = con.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;");
    if let Err(e) = locked {
        return Err(if is_busy(&e) { Error::SalesFileInUse } else { e.into() });
    }
    // rows are removed child-first below, so the checks add nothing here (the Python tool runs with them off too)
    con.execute_batch("PRAGMA foreign_keys=OFF")?;
    Ok(con)
}

fn refuse_if_session_open(data: &DataDir) -> Result<()> {
    match sales::open_session_count(data) {
        0 => Ok(()),
        n => Err(Error::OpenSessions(n)),
    }
}

fn quick_check(con: &Connection) -> Result<()> {
    let verdict: String = con.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if verdict != "ok" {
        return Err(Error::Invalid(format!(
            "the sales file failed its integrity check ({verdict}); restore a backup before archiving"
        )));
    }
    Ok(())
}

fn is_pre_archive_name(name: &str) -> bool {
    // pre_archive_YYYYMMDD_HHMMSS.db, nothing else, so pruning can never touch a file the tool did not make
    let b = name.as_bytes();
    name.len() == "pre_archive_20260101_000000.db".len()
        && name.starts_with("pre_archive_")
        && name.ends_with(".db")
        && b[12..20].iter().all(u8::is_ascii_digit)
        && b[20] == b'_'
        && b[21..27].iter().all(u8::is_ascii_digit)
}

/// A safety copy of the live file, taken through the exclusive connection itself.
fn backup_live(con: &Connection, data: &DataDir) -> Result<PathBuf> {
    let dir = archive_dir(data);
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("pre_archive_{}.db", stamp()?));
    {
        let mut to = Connection::open(&dest)?;
        let b = rusqlite::backup::Backup::new(con, &mut to)?;
        b.run_to_completion(256, Duration::from_millis(5), None)?;
    }
    let mut old: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).map(is_pre_archive_name).unwrap_or(false))
        .collect();
    old.sort();
    let excess = old.len().saturating_sub(KEEP_PRE_ARCHIVE);
    for f in old.into_iter().take(excess) {
        let _ = std::fs::remove_file(f);
    }
    Ok(dest)
}

// ── choosing the receipts ───────────────────────────────────────────────────────────────────

fn years_in(con: &Connection) -> Result<Vec<String>> {
    let mut stmt = con.prepare(
        "SELECT DISTINCT substr(created_at, 1, 4) FROM receipts WHERE id IN (SELECT id FROM temp._arch_all) ORDER BY 1",
    )?;
    let years = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(years)
}

fn set_year(con: &Connection, year: &str) -> Result<()> {
    con.execute_batch("DROP TABLE IF EXISTS temp._arch; CREATE TEMP TABLE _arch (id INTEGER PRIMARY KEY);")?;
    con.execute(
        "INSERT INTO _arch (id) SELECT id FROM receipts WHERE id IN (SELECT id FROM temp._arch_all) AND substr(created_at, 1, 4) = ?1",
        [year],
    )?;
    Ok(())
}

fn measure(con: &Connection, schema: &str) -> Result<Measure> {
    let s = schema;
    let pair = |sql: String| -> Result<(i64, f64)> { Ok(con.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?) };
    Ok(Measure {
        receipts: pair(format!(
            "SELECT COUNT(*), ROUND(COALESCE(SUM(total), 0), 2) FROM {s}.receipts WHERE id IN (SELECT id FROM temp._arch)"
        ))?,
        items: pair(format!(
            "SELECT COUNT(*), ROUND(COALESCE(SUM(line_total), 0), 2) FROM {s}.receipt_items WHERE receipt_id IN (SELECT id FROM temp._arch)"
        ))?,
        refunds: pair(format!(
            "SELECT COUNT(*), ROUND(COALESCE(SUM(amount), 0), 2) FROM {s}.refunds WHERE receipt_id IN (SELECT id FROM temp._arch)"
        ))?,
        refund_items: pair(format!(
            "SELECT COUNT(*), ROUND(COALESCE(SUM(line_amount), 0), 2) FROM {s}.refund_items WHERE refund_id IN \
             (SELECT id FROM {s}.refunds WHERE receipt_id IN (SELECT id FROM temp._arch))"
        ))?,
    })
}

// ── summaries ───────────────────────────────────────────────────────────────────────────────

/// Add (`sign` = 1) or take away (`sign` = -1) the receipts in `temp._arch` from the summary tables.
fn apply_summaries(con: &Connection, sign: i64) -> Result<()> {
    let s = sign;
    con.execute_batch(&format!(
        "INSERT INTO sales_daily (day, status, payment_method, receipts, subtotal, gct_amount, discount_amount, total)
         SELECT substr(created_at, 1, 10), status, payment_method, COUNT(*) * {s}, ROUND(SUM(subtotal) * {s}, 2),
                ROUND(SUM(gct_amount) * {s}, 2), ROUND(SUM(discount_amount) * {s}, 2), ROUND(SUM(total) * {s}, 2)
         FROM receipts WHERE id IN (SELECT id FROM temp._arch) GROUP BY 1, 2, 3
         ON CONFLICT (day, status, payment_method) DO UPDATE SET
             receipts = receipts + excluded.receipts, subtotal = ROUND(subtotal + excluded.subtotal, 2),
             gct_amount = ROUND(gct_amount + excluded.gct_amount, 2),
             discount_amount = ROUND(discount_amount + excluded.discount_amount, 2),
             total = ROUND(total + excluded.total, 2);

         INSERT INTO sales_monthly_items (month, product_id, product_name, quantity, amount)
         SELECT substr(r.created_at, 1, 7), COALESCE(ri.product_id, 0), ri.product_name,
                ROUND(SUM(ri.quantity) * {s}, 3), ROUND(SUM(ri.line_total) * {s}, 2)
         FROM receipt_items ri JOIN receipts r ON r.id = ri.receipt_id
         WHERE r.id IN (SELECT id FROM temp._arch) AND r.status != 'voided' GROUP BY 1, 2, 3
         ON CONFLICT (month, product_id, product_name) DO UPDATE SET
             quantity = ROUND(quantity + excluded.quantity, 3), amount = ROUND(amount + excluded.amount, 2);

         INSERT INTO sales_daily_refunds (day, refund_type, refunds, amount)
         SELECT substr(created_at, 1, 10), refund_type, COUNT(*) * {s}, ROUND(SUM(amount) * {s}, 2)
         FROM refunds WHERE receipt_id IN (SELECT id FROM temp._arch) GROUP BY 1, 2
         ON CONFLICT (day, refund_type) DO UPDATE SET
             refunds = refunds + excluded.refunds, amount = ROUND(amount + excluded.amount, 2);

         DELETE FROM sales_daily WHERE receipts = 0;
         DELETE FROM sales_monthly_items WHERE ROUND(quantity, 3) = 0 AND ROUND(amount, 2) = 0;
         DELETE FROM sales_daily_refunds WHERE refunds = 0;"
    ))?;
    Ok(())
}

// ── copying between the live file and an archive file ───────────────────────────────────────

fn columns(con: &Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut stmt = con.prepare(&format!("PRAGMA {schema}.table_info({table})"))?;
    let cols = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(cols)
}

fn rows_where(table: &str, src: &str) -> String {
    match table {
        "receipts" => "id IN (SELECT id FROM temp._arch)".to_string(),
        "receipt_items" | "refunds" => "receipt_id IN (SELECT id FROM temp._arch)".to_string(),
        _ => format!("refund_id IN (SELECT id FROM {src}.refunds WHERE receipt_id IN (SELECT id FROM temp._arch))"),
    }
}

/// INSERT OR IGNORE the receipts in `temp._arch` (with their lines and refunds) from schema `src` into `dst`.
/// Only columns both sides have are copied, so an older or newer file still works.
fn copy_rows(con: &Connection, src: &str, dst: &str) -> Result<()> {
    for table in TABLES {
        let to = columns(con, dst, table)?;
        let cols: Vec<String> = columns(con, src, table)?.into_iter().filter(|c| to.contains(c)).collect();
        let list = cols.join(", ");
        con.execute_batch(&format!(
            "INSERT OR IGNORE INTO {dst}.{table} ({list}) SELECT {list} FROM {src}.{table} WHERE {}",
            rows_where(table, src)
        ))?;
    }
    Ok(())
}

fn delete_rows(con: &Connection, schema: &str) -> Result<()> {
    let s = schema;
    con.execute_batch(&format!(
        "DELETE FROM {s}.refund_items WHERE refund_id IN (SELECT id FROM {s}.refunds WHERE receipt_id IN (SELECT id FROM temp._arch));
         DELETE FROM {s}.refunds WHERE receipt_id IN (SELECT id FROM temp._arch);
         DELETE FROM {s}.receipt_items WHERE receipt_id IN (SELECT id FROM temp._arch);
         DELETE FROM {s}.receipts WHERE id IN (SELECT id FROM temp._arch);"
    ))?;
    Ok(())
}

/// Make `path` if it is new, with the same table and index definitions as the live file (so the archive
/// always matches whatever the POS version in use created).
fn ensure_archive_file(live: &Connection, path: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let ddl: Vec<String> = {
        let mut stmt = live.prepare(
            "SELECT sql FROM main.sqlite_master
             WHERE tbl_name IN ('receipts','receipt_items','refunds','refund_items') AND sql IS NOT NULL
             ORDER BY (type = 'table') DESC, rowid",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };
    let new = Connection::open(path)?;
    new.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?; // one self-contained file
    for sql in ddl {
        new.execute_batch(&sql)?;
    }
    Ok(())
}

fn log_run(con: &Connection, kind: &str, file: &Path, cutoff: Option<&str>, m: &Measure) -> Result<()> {
    con.execute(
        "INSERT INTO archive_log (kind, archive_file, cutoff, receipts, items, total) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![kind, file.to_string_lossy(), cutoff, m.receipts.0, m.items.0, m.receipts.1],
    )?;
    Ok(())
}

/// Always leaves the connection with no open transaction and no archive attached, whatever went wrong.
fn clean_up(con: &Connection) {
    if !con.is_autocommit() {
        let _ = con.execute_batch("ROLLBACK");
    }
    let _ = con.execute_batch("DETACH DATABASE arc");
}

// ── archive ─────────────────────────────────────────────────────────────────────────────────

fn archive_year(con: &Connection, data: &DataDir, year: &str, cutoff: &str) -> Result<YearMoved> {
    set_year(con, year)?;
    let before = measure(con, "main")?;
    let target = archive_dir(data).join(format!("sales_{year}.db"));
    ensure_archive_file(con, &target)?;
    con.execute("ATTACH DATABASE ?1 AS arc", [target.to_string_lossy().as_ref()])?;

    // 1. copy and check. Nothing has left the live file yet.
    con.execute_batch("BEGIN IMMEDIATE")?;
    copy_rows(con, "main", "arc")?;
    con.execute_batch("COMMIT")?;
    let after = measure(con, "arc")?;
    if !after.same_as(&before) {
        return Err(Error::CopyMismatch(format!("{year}: live {} / archive {}", before.describe(), after.describe())));
    }

    // 2. summaries, removal and the log entry go together or not at all
    con.execute_batch("BEGIN IMMEDIATE")?;
    apply_summaries(con, 1)?;
    delete_rows(con, "main")?;
    log_run(con, "archive", &target, Some(cutoff), &before)?;
    con.execute_batch("COMMIT")?;
    con.execute_batch("DETACH DATABASE arc")?;

    Ok(YearMoved { year: year.to_string(), file: target, receipts: before.receipts.0, items: before.items.0, money: before.receipts.1 })
}

/// Move every receipt older than `keep_months` that is safe to move into the yearly archive files. The caller
/// must already have shown the preview and had it confirmed. `today` is `YYYY-MM-DD`; `None` means the real day.
pub fn archive(data: &DataDir, keep_months: u32, today_override: Option<&str>) -> Result<ArchiveResult> {
    let day = match today_override {
        Some(d) => d.to_string(),
        None => sales::today()?,
    };
    let cutoff = cutoff_for(keep_months, &day)?;
    refuse_if_session_open(data)?;
    let con = open_exclusive(data)?;
    quick_check(&con)?;
    pick_receipts(&con, &cutoff)?;
    let years = years_in(&con)?;
    if years.is_empty() {
        return Ok(ArchiveResult { cutoff, backup: None, years: vec![] });
    }
    con.execute_batch(SUMMARY_SCHEMA)?;
    let backup = backup_live(&con, data)?;
    let mut moved = vec![];
    for year in &years {
        match archive_year(&con, data, year, &cutoff) {
            Ok(m) => moved.push(m),
            Err(e) => {
                clean_up(&con);
                return Err(e);
            }
        }
    }
    Ok(ArchiveResult { cutoff, backup: Some(backup), years: moved })
}

// ── restore ─────────────────────────────────────────────────────────────────────────────────

/// After taking a receipt out of the summaries: did any count go below zero? That can only happen if the receipt was
/// never in them.
fn summaries_went_negative(con: &Connection) -> Result<bool> {
    let n: i64 = con.query_row(
        "SELECT (SELECT COUNT(*) FROM sales_daily WHERE receipts < 0)
              + (SELECT COUNT(*) FROM sales_monthly_items WHERE quantity < -0.0005)
              + (SELECT COUNT(*) FROM sales_daily_refunds WHERE refunds < 0)",
        [],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

fn restore_from(con: &Connection, source: &Path, number: &str, data: &DataDir) -> Result<RestoreResult> {
    let backup = backup_live(con, data)?;
    con.execute("ATTACH DATABASE ?1 AS arc", [source.to_string_lossy().as_ref()])?;
    con.execute_batch("DROP TABLE IF EXISTS temp._arch; CREATE TEMP TABLE _arch (id INTEGER PRIMARY KEY);")?;
    con.execute("INSERT INTO _arch (id) SELECT id FROM arc.receipts WHERE receipt_number = ?1", [number])?;
    let before = measure(con, "arc")?;

    con.execute_batch("BEGIN IMMEDIATE")?;
    copy_rows(con, "arc", "main")?;
    let now = measure(con, "main")?;
    if !now.same_as(&before) {
        return Err(Error::CopyMismatch(format!("live {} / archive {}", now.describe(), before.describe())));
    }
    apply_summaries(con, -1)?; // the detail is back in the live file, so it leaves the summaries
    if summaries_went_negative(con)? {
        // The archive was not made by this tool or the Python tool, so its sales were never added to the summaries.
        // Taking them out would leave negative totals in the reports; refuse (the caller rolls everything back).
        return Err(Error::SummariesDoNotCover(number.to_string()));
    }
    log_run(con, "restore", source, None, &before)?;
    con.execute_batch("COMMIT")?;

    con.execute_batch("BEGIN IMMEDIATE")?;
    delete_rows(con, "arc")?;
    con.execute_batch("COMMIT")?;
    con.execute_batch("DETACH DATABASE arc")?;
    Ok(RestoreResult {
        number: number.to_string(),
        from_file: source.to_path_buf(),
        receipts: before.receipts.0,
        items: before.items.0,
        money: before.receipts.1,
        backup,
    })
}

/// Bring one archived receipt (with its lines and refunds) back into the live file, for example for a late
/// refund. It leaves the archive file and the summary tables, so nothing is counted twice.
pub fn restore(data: &DataDir, number: &str) -> Result<RestoreResult> {
    let number = number.trim().to_uppercase();
    if number.is_empty() {
        return Err(Error::Invalid("give a receipt number, like T01-0042".into()));
    }
    refuse_if_session_open(data)?;
    let con = open_exclusive(data)?;
    con.execute_batch(SUMMARY_SCHEMA)?;
    let live_has: bool = con
        .query_row("SELECT 1 FROM receipts WHERE receipt_number = ?1", [&number], |_| Ok(()))
        .is_ok();
    if live_has {
        return Err(Error::Invalid(format!("{number} is already in the live file")));
    }
    for path in archive_files(data) {
        let found = open_ro(&path)?
            .query_row("SELECT 1 FROM receipts WHERE receipt_number = ?1", [&number], |_| Ok(()))
            .is_ok();
        if !found {
            continue;
        }
        return match restore_from(&con, &path, &number, data) {
            Ok(r) => Ok(r),
            Err(e) => {
                clean_up(&con);
                Err(e)
            }
        };
    }
    Err(Error::Invalid(format!("no receipt {number} in the archives")))
}

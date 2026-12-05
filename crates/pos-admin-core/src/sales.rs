//! Read-only views of the sales data: what is in the live file and the archives, what an archive run
//! would move, and finding one receipt. Nothing here writes to a POS database; every connection is
//! opened read-only (a test proves the files do not change).
//!
//! The rules for what may move follow `tools/archive_sales.py`, so Part 3 can reuse `pick_receipts`.

use crate::error::{Error, Result};
use crate::paths::DataDir;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Refunds are valid for about two months; the live file must keep far more than that.
pub const MIN_KEEP_MONTHS: u32 = 6;
pub const DEFAULT_KEEP_MONTHS: u32 = 24;

// ── dates (no clock crate: today comes from SQLite, and tests pass a fixed day) ─────────────

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

fn parse_date(s: &str) -> Result<(i32, u32, u32)> {
    let bad = || Error::Invalid(format!("'{s}' is not a date like 2026-12-01"));
    let mut it = s.get(..10).ok_or_else(bad)?.split('-');
    let y: i32 = it.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
    let m: u32 = it.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
    let d: u32 = it.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return Err(bad());
    }
    Ok((y, m, d))
}

/// `date` minus `months`, with the day clamped to the end of a shorter month (31 Mar - 1 = 28/29 Feb).
pub fn minus_months(date: &str, months: u32) -> Result<String> {
    let (y, m, d) = parse_date(date)?;
    let total = y * 12 + (m as i32 - 1) - months as i32;
    let (ny, nm) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    Ok(format!("{ny:04}-{nm:02}-{:02}", d.min(days_in_month(ny, nm))))
}

/// Receipts before this day may move. Refuses anything under `MIN_KEEP_MONTHS`.
pub fn cutoff_for(keep_months: u32, today: &str) -> Result<String> {
    if keep_months < MIN_KEEP_MONTHS {
        return Err(Error::Invalid(format!(
            "keeping {keep_months} months is too small: refunds can still be allowed on sales that recent, \
             so the live file must keep at least {MIN_KEEP_MONTHS} months"
        )));
    }
    minus_months(today, keep_months)
}

pub fn today() -> Result<String> {
    let c = Connection::open_in_memory()?;
    Ok(c.query_row("SELECT date('now', 'localtime')", [], |r| r.get(0))?)
}

// ── opening files read-only ─────────────────────────────────────────────────────────────────

pub(crate) fn open_ro(path: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?)
}

fn open_checkout(data: &DataDir) -> Result<Connection> {
    let p = data.checkout_db();
    if !p.exists() {
        return Err(Error::Invalid(format!("there is no checkout.db in {}", data.path().display())));
    }
    let con = open_ro(&p)?;
    con.busy_timeout(std::time::Duration::from_secs(3))?;
    Ok(con)
}

pub fn archive_dir(data: &DataDir) -> PathBuf {
    data.path().join("archive")
}

/// `archive/sales_<year>.db` files, oldest first.
pub fn archive_files(data: &DataDir) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(archive_dir(data))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("sales_") && n.ends_with(".db") && n.len() == "sales_2024.db".len())
                .unwrap_or(false)
        })
        .collect();
    v.sort();
    v
}

fn file_bytes(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

// ── status ──────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct RunInfo {
    pub run_at: String,
    pub kind: String,
    pub archive_file: String,
    pub receipts: i64,
    pub total: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArchiveInfo {
    pub file: String,
    pub bytes: u64,
    pub receipts: i64,
    pub first: Option<String>,
    pub last: Option<String>,
    /// Set when the archive could not be read; the other fields are then empty.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub checkout_path: PathBuf,
    pub checkout_bytes: u64,
    pub receipts: i64,
    pub items: i64,
    pub first: Option<String>,
    pub last: Option<String>,
    pub recent_runs: Vec<RunInfo>,
    pub archives: Vec<ArchiveInfo>,
    /// Till sessions still open in users.db (an archive run needs this to be 0).
    pub open_sessions: i64,
}

fn table_exists(con: &Connection, name: &str) -> Result<bool> {
    Ok(con.query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1", [name], |_| Ok(())).is_ok())
}

pub fn open_session_count(data: &DataDir) -> i64 {
    let p = data.users_db();
    if !p.exists() {
        return 0;
    }
    open_ro(&p)
        .and_then(|c| Ok(c.query_row("SELECT COUNT(*) FROM sessions WHERE status = 'open'", [], |r| r.get(0))?))
        .unwrap_or(0)
}

pub fn status(data: &DataDir) -> Result<Status> {
    let con = open_checkout(data)?;
    let (receipts, first, last): (i64, Option<String>, Option<String>) =
        con.query_row("SELECT COUNT(*), MIN(created_at), MAX(created_at) FROM receipts", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let items: i64 = con.query_row("SELECT COUNT(*) FROM receipt_items", [], |r| r.get(0))?;

    let mut recent_runs = vec![];
    if table_exists(&con, "archive_log")? {
        let mut stmt =
            con.prepare("SELECT run_at, kind, archive_file, receipts, total FROM archive_log ORDER BY id DESC LIMIT 5")?;
        for row in stmt.query_map([], |r| {
            Ok(RunInfo { run_at: r.get(0)?, kind: r.get(1)?, archive_file: r.get(2)?, receipts: r.get(3)?, total: r.get(4)? })
        })? {
            recent_runs.push(row?);
        }
    }

    let mut archives = vec![];
    for path in archive_files(data) {
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let bytes = file_bytes(&path);
        let read = open_ro(&path).and_then(|c| {
            Ok(c.query_row("SELECT COUNT(*), MIN(created_at), MAX(created_at) FROM receipts", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
            })?)
        });
        archives.push(match read {
            Ok((receipts, first, last)) => ArchiveInfo { file, bytes, receipts, first, last, problem: None },
            Err(e) => ArchiveInfo { file, bytes, receipts: 0, first: None, last: None, problem: Some(e.to_string()) },
        });
    }

    Ok(Status {
        checkout_path: data.checkout_db(),
        checkout_bytes: file_bytes(&data.checkout_db()),
        receipts,
        items,
        first,
        last,
        recent_runs,
        archives,
        open_sessions: open_session_count(data),
    })
}

// ── choosing what may move ──────────────────────────────────────────────────────────────────

/// Fills `temp._arch_all` with the ids of receipts older than `cutoff` that are safe to move. Same rules as
/// the Python tool: each terminal keeps its newest receipt (so numbering continues), and a receipt with a
/// refund on or after the cutoff stays in the live file. Works on a read-only connection.
pub fn pick_receipts(con: &Connection, cutoff: &str) -> Result<()> {
    con.execute_batch("DROP TABLE IF EXISTS temp._arch_all; CREATE TEMP TABLE _arch_all (id INTEGER PRIMARY KEY);")?;
    con.execute(
        "INSERT INTO _arch_all (id)
         SELECT id FROM receipts
         WHERE created_at < :cutoff
           AND id NOT IN (SELECT MAX(id) FROM receipts GROUP BY substr(receipt_number, 1, instr(receipt_number, '-')))
           AND id NOT IN (SELECT receipt_id FROM refunds WHERE created_at >= :cutoff)",
        rusqlite::named_params! { ":cutoff": cutoff },
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct YearPlan {
    pub year: String,
    pub receipts: i64,
    pub items: i64,
    pub refunds: i64,
    pub money: f64,
    pub first: String,
    pub last: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preview {
    pub keep_months: u32,
    pub cutoff: String,
    pub live_receipts: i64,
    pub live_bytes: u64,
    pub years: Vec<YearPlan>,
    pub total_receipts: i64,
    pub total_items: i64,
}

impl Preview {
    /// A rough guess at how much of the live file the move would free, by share of receipts.
    pub fn approx_bytes(&self) -> u64 {
        if self.live_receipts <= 0 {
            return 0;
        }
        (self.live_bytes as f64 * (self.total_receipts as f64 / self.live_receipts as f64)) as u64
    }
}

/// What an archive run would move. `today` is `YYYY-MM-DD`; pass `None` for the real day.
pub fn preview(data: &DataDir, keep_months: u32, today_override: Option<&str>) -> Result<Preview> {
    let day = match today_override {
        Some(d) => d.to_string(),
        None => today()?,
    };
    let cutoff = cutoff_for(keep_months, &day)?;
    let con = open_checkout(data)?;
    let live_receipts: i64 = con.query_row("SELECT COUNT(*) FROM receipts", [], |r| r.get(0))?;
    pick_receipts(&con, &cutoff)?;

    let mut by_year: BTreeMap<String, YearPlan> = BTreeMap::new();
    {
        let mut stmt = con.prepare(
            "SELECT substr(r.created_at, 1, 4), COUNT(*), ROUND(COALESCE(SUM(r.total), 0), 2), MIN(r.created_at), MAX(r.created_at)
             FROM receipts r JOIN temp._arch_all a ON a.id = r.id GROUP BY 1",
        )?;
        for row in stmt.query_map([], |r| {
            Ok(YearPlan { year: r.get(0)?, receipts: r.get(1)?, money: r.get(2)?, first: r.get(3)?, last: r.get(4)?, items: 0, refunds: 0 })
        })? {
            let y = row?;
            by_year.insert(y.year.clone(), y);
        }
    }
    {
        let mut stmt = con.prepare(
            "SELECT substr(r.created_at, 1, 4), COUNT(*) FROM receipt_items ri
             JOIN receipts r ON r.id = ri.receipt_id JOIN temp._arch_all a ON a.id = r.id GROUP BY 1",
        )?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (y, n) = row?;
            if let Some(p) = by_year.get_mut(&y) {
                p.items = n;
            }
        }
    }
    {
        let mut stmt = con.prepare(
            "SELECT substr(r.created_at, 1, 4), COUNT(*) FROM refunds f
             JOIN receipts r ON r.id = f.receipt_id JOIN temp._arch_all a ON a.id = r.id GROUP BY 1",
        )?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (y, n) = row?;
            if let Some(p) = by_year.get_mut(&y) {
                p.refunds = n;
            }
        }
    }
    let years: Vec<YearPlan> = by_year.into_values().collect();
    Ok(Preview {
        keep_months,
        cutoff,
        live_receipts,
        live_bytes: file_bytes(&data.checkout_db()),
        total_receipts: years.iter().map(|y| y.receipts).sum(),
        total_items: years.iter().map(|y| y.items).sum(),
        years,
    })
}

// ── finding one receipt ─────────────────────────────────────────────────────────────────────

/// A quantity the way people write it: 3, 0.5, 3.5, never 3.000 (the POS keeps three decimals).
pub fn format_quantity(q: f64) -> String {
    let r = (q * 1000.0).round() / 1000.0;
    if r == r.trunc() {
        format!("{}", r as i64)
    } else {
        format!("{r:.3}").trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Live,
    Archive(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptLine {
    /// Whole or decimal (the POS sells 0.5 and 3.5), as stored.
    pub quantity: f64,
    pub name: String,
    pub line_total: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RefundInfo {
    pub refund_type: String,
    pub created_at: String,
    pub amount: f64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub location: Location,
    pub number: String,
    pub created_at: String,
    pub status: String,
    pub payment_method: String,
    pub subtotal: f64,
    pub gct_amount: f64,
    pub discount_amount: f64,
    pub total: f64,
    pub items: Vec<ReceiptLine>,
    pub refunds: Vec<RefundInfo>,
}

fn find_in(con: &Connection, location: Location, number: &str) -> Result<Option<Found>> {
    let row = con.query_row(
        "SELECT id, created_at, status, payment_method, subtotal, gct_amount, discount_amount, total
         FROM receipts WHERE receipt_number = ?1",
        [number],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                Found {
                    location: location.clone(),
                    number: number.to_string(),
                    created_at: r.get(1)?,
                    status: r.get(2)?,
                    payment_method: r.get(3)?,
                    subtotal: r.get(4)?,
                    gct_amount: r.get(5)?,
                    discount_amount: r.get(6)?,
                    total: r.get(7)?,
                    items: vec![],
                    refunds: vec![],
                },
            ))
        },
    );
    let (id, mut found) = match row {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut stmt = con.prepare("SELECT quantity, product_name, line_total FROM receipt_items WHERE receipt_id = ?1 ORDER BY id")?;
    for it in stmt.query_map([id], |r| Ok(ReceiptLine { quantity: r.get(0)?, name: r.get(1)?, line_total: r.get(2)? }))? {
        found.items.push(it?);
    }
    let mut stmt = con.prepare("SELECT refund_type, created_at, amount, reason FROM refunds WHERE receipt_id = ?1 ORDER BY id")?;
    for rf in stmt.query_map([id], |r| {
        Ok(RefundInfo { refund_type: r.get(0)?, created_at: r.get(1)?, amount: r.get(2)?, reason: r.get(3)? })
    })? {
        found.refunds.push(rf?);
    }
    Ok(Some(found))
}

/// Look a receipt up in the live file first, then in each archive. Never changes anything.
pub fn find(data: &DataDir, number: &str) -> Result<Found> {
    let number = number.trim().to_uppercase();
    if number.is_empty() {
        return Err(Error::Invalid("give a receipt number, like T01-0042".into()));
    }
    if data.checkout_db().exists() {
        if let Some(f) = find_in(&open_checkout(data)?, Location::Live, &number)? {
            return Ok(f);
        }
    }
    for path in archive_files(data) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(f) = find_in(&open_ro(&path)?, Location::Archive(name), &number)? {
            return Ok(f);
        }
    }
    Err(Error::ReceiptNotFound(number))
}

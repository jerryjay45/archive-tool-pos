//! Till sessions: list the open ones, and close one the way the Python POS does when a supervisor closes it
//! from Reports. The tool never enters a drawer count and never prints the session report; it tells the
//! person what is left to do in the POS, following the shop's own cash drawer settings.
//!
//! What the POS does on a close (`core/db_users.py::close_session`):
//!   UPDATE sessions SET status='closed', closed_at=now, total_sales=?, closed_by=? WHERE id=? AND status='open'
//! with `total_sales` from `session_totals()` (the completed receipts of that session). The tool does the same
//! with `closed_by` left empty, because the person who closed it is the tool's key, which is written to the admin log.

use crate::error::{Error, Result};
use crate::paths::DataDir;
use crate::procs;
use crate::sales::open_ro;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::time::Duration;

/// The shop's Setup -> Cash Drawer settings (`config.db`, table `settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CashSettings {
    /// `cash_drawer_enabled` (default off): sessions start with a float.
    pub tracking: bool,
    /// Tracking on AND `cash_drawer_count_enabled` (default on): the drawer is counted when a session closes.
    pub count_on: bool,
}

impl CashSettings {
    pub fn from_flags(tracking: bool, count_flag: bool) -> CashSettings {
        CashSettings { tracking, count_on: tracking && count_flag }
    }
}

/// Missing file, missing table or missing rows all mean the POS defaults (tracking off).
pub fn cash_settings(data: &DataDir) -> CashSettings {
    let get = |con: &Connection, key: &str| -> Option<bool> {
        con.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get::<_, String>(0)).ok().map(|v| v == "1")
    };
    let path = data.config_db();
    if !path.exists() {
        return CashSettings::from_flags(false, true);
    }
    match open_ro(&path) {
        Ok(con) => CashSettings::from_flags(get(&con, "cash_drawer_enabled").unwrap_or(false), get(&con, "cash_drawer_count_enabled").unwrap_or(true)),
        Err(_) => CashSettings::from_flags(false, true),
    }
}

/// What is left to do once a session is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterClose {
    /// A supervisor or manager enters the drawer count in the POS, then prints the report.
    CountPending,
    /// The session has a float but this shop has counting switched off: nothing pending.
    CountSwitchedOff,
    /// Tracking is off and the session has no float: no cash figures at all.
    NoCashFigures,
    /// Tracking is on, but this session was opened while it was off: no float, so no count is expected.
    SessionNotTracked,
}

pub fn after_close(settings: CashSettings, float_amount: Option<f64>) -> AfterClose {
    match (float_amount, settings.tracking, settings.count_on) {
        (None, true, _) => AfterClose::SessionNotTracked,
        (None, false, _) => AfterClose::NoCashFigures,
        (Some(_), _, true) => AfterClose::CountPending,
        (Some(_), _, false) => AfterClose::CountSwitchedOff,
    }
}

impl AfterClose {
    /// Short text for the session list.
    pub fn short(&self) -> &'static str {
        match self {
            AfterClose::CountPending => "count pending after close",
            AfterClose::CountSwitchedOff => "no count (switched off)",
            AfterClose::NoCashFigures => "no cash figures",
            AfterClose::SessionNotTracked => "not tracked, no count",
        }
    }

    /// What to tell the person after the close.
    pub fn advice(&self) -> &'static str {
        match self {
            AfterClose::CountPending => "The drawer count is still to do: a supervisor or manager enters it from the Cash button in Reports in the POS, then prints the session report.",
            AfterClose::CountSwitchedOff => "Counting is switched off in this shop's Cash Drawer setup, so nothing is pending. Print the session report from the POS if it is needed.",
            AfterClose::NoCashFigures => "Cash drawer tracking is off, so this session has no cash figures. Print the session report from the POS if it is needed.",
            AfterClose::SessionNotTracked => "This session was opened while cash tracking was off, so it has no float and no count is expected. Print the session report from the POS if it is needed.",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TillSession {
    pub id: i64,
    /// What the POS shows and prints, like C02-0007 (cashier 2's 7th session).
    pub label: String,
    pub cashier: String,
    pub username: String,
    pub opened_at: String,
    pub age_minutes: i64,
    pub float_amount: Option<f64>,
    pub receipts: i64,
    /// Completed receipts only, like the POS's own session total.
    pub sales_total: f64,
    /// Terminals (receipt number prefixes such as T01) this session sold on.
    pub terminals: Vec<String>,
    pub after_close: AfterClose,
}

fn columns(con: &Connection, table: &str) -> Vec<String> {
    let Ok(mut stmt) = con.prepare(&format!("PRAGMA table_info({table})")) else { return vec![] };
    stmt.query_map([], |r| r.get::<_, String>(1)).map(|rows| rows.flatten().collect()).unwrap_or_default()
}

fn users_ro(data: &DataDir) -> Result<Connection> {
    let p = data.users_db();
    if !p.exists() {
        return Err(Error::Invalid(format!("users.db not found in {}", data.path().display())));
    }
    Ok(open_ro(&p)?)
}

fn sales_of(checkout: Option<&Connection>, session_id: i64) -> Result<(i64, f64, Vec<String>)> {
    let Some(con) = checkout else { return Ok((0, 0.0, vec![])) };
    let (n, total): (i64, f64) = con.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN status = 'completed' THEN total ELSE 0 END), 0) FROM receipts WHERE session_id = ?1",
        [session_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut stmt = con.prepare(
        "SELECT DISTINCT substr(receipt_number, 1, instr(receipt_number, '-') - 1) FROM receipts
         WHERE session_id = ?1 AND instr(receipt_number, '-') > 0 ORDER BY 1",
    )?;
    let terminals = stmt.query_map([session_id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((n, total, terminals))
}

fn read_session(con: &Connection, checkout: Option<&Connection>, settings: CashSettings, only: Option<i64>) -> Result<Vec<TillSession>> {
    let cols = columns(con, "sessions");
    let float_col = if cols.iter().any(|c| c == "float_amount") { "s.float_amount" } else { "NULL" };
    let seq_col = if cols.iter().any(|c| c == "cashier_seq") { "s.cashier_seq" } else { "NULL" };
    let sql = format!(
        "SELECT s.id, s.user_id, {seq_col}, s.opened_at, {float_col}, u.full_name, u.username,
                CAST((julianday('now', 'localtime') - julianday(s.opened_at)) * 1440 AS INTEGER)
         FROM sessions s JOIN users u ON u.id = s.user_id
         WHERE s.status = 'open' {} ORDER BY s.opened_at, s.id",
        if only.is_some() { "AND s.id = ?1" } else { "AND ?1 IS NULL" }
    );
    let mut stmt = con.prepare(&sql)?;
    let rows = stmt
        .query_map([only], |r| {
            let id: i64 = r.get(0)?;
            let uid: i64 = r.get(1)?;
            let seq: Option<i64> = r.get(2)?;
            Ok((id, uid, seq, r.get::<_, String>(3)?, r.get::<_, Option<f64>>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, Option<i64>>(7)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for (id, uid, seq, opened_at, float_amount, cashier, username, age) in rows {
        let (receipts, sales_total, terminals) = sales_of(checkout, id)?;
        out.push(TillSession {
            id,
            // the POS's session_label(): C<cashier id>-<that cashier's session number>, or the old program-wide number
            label: format!("C{uid:02}-{:04}", seq.unwrap_or(id)),
            cashier,
            username,
            opened_at,
            age_minutes: age.unwrap_or(0).max(0),
            float_amount,
            receipts,
            sales_total,
            terminals,
            after_close: after_close(settings, float_amount),
        });
    }
    Ok(out)
}

fn checkout_ro(data: &DataDir) -> Option<Connection> {
    let p = data.checkout_db();
    if !p.exists() {
        return None;
    }
    let con = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let _ = con.busy_timeout(Duration::from_secs(3));
    Some(con)
}

/// The till sessions that are open now, oldest first. Read-only.
pub fn open_sessions(data: &DataDir) -> Result<Vec<TillSession>> {
    let users = users_ro(data)?;
    let checkout = checkout_ro(data);
    read_session(&users, checkout.as_ref(), cash_settings(data), None)
}

pub fn age_text(minutes: i64) -> String {
    match minutes {
        m if m < 60 => format!("{m} min"),
        m if m < 24 * 60 => format!("{}h {:02}m", m / 60, m % 60),
        m => format!("{}d {}h", m / (24 * 60), (m % (24 * 60)) / 60),
    }
}

// ── closing ─────────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct CloseOptions {
    /// For a till that has crashed: skip the "POS is running" and "file is open" checks.
    pub force: bool,
    /// More program names to treat as the POS (besides MerchantPOS.exe and MerchantPOS).
    pub extra_process_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Closed {
    pub session: TillSession,
    pub total_sales: f64,
    pub after_close: AfterClose,
    pub forced: bool,
}

fn busy(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if matches!(f.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

/// Can this file be locked for this program alone? A POS that is running keeps its connections open, which
/// makes this fail; so it also catches a till on another PC that has the shared file open.
fn ensure_not_in_use(path: &std::path::Path, name: &str) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let con = Connection::open(path)?;
    con.busy_timeout(Duration::from_millis(1500))?;
    match con.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;") {
        Ok(()) => Ok(()),
        Err(e) if busy(&e) => Err(Error::DataFileInUse(name.to_string())),
        Err(e) => Err(e.into()),
    }
}

/// Close one open till session. Without `force` it refuses while the POS is running on this PC or while
/// `users.db` / `checkout.db` is held open by a till.
pub fn close_session(data: &DataDir, session_id: i64, opts: &CloseOptions) -> Result<Closed> {
    let settings = cash_settings(data);
    let session = {
        let users = users_ro(data)?;
        let found = read_session(&users, checkout_ro(data).as_ref(), settings, Some(session_id))?;
        match found.into_iter().next() {
            Some(s) => s,
            None => {
                let exists: bool = users.query_row("SELECT 1 FROM sessions WHERE id = ?1", [session_id], |_| Ok(())).is_ok();
                return Err(if exists { Error::SessionAlreadyClosed(session_id) } else { Error::SessionNotFound(session_id) });
            }
        }
    };

    if !opts.force {
        let running = procs::find_pos(&opts.extra_process_names)?;
        if !running.is_empty() {
            return Err(Error::PosRunning(procs::describe(&running)));
        }
        ensure_not_in_use(&data.users_db(), "users.db")?;
        ensure_not_in_use(&data.checkout_db(), "checkout.db")?;
    }

    // The POS's own total for the session: completed receipts only.
    let total = session.sales_total;
    let con = Connection::open(data.users_db())?;
    con.busy_timeout(Duration::from_secs(5))?;
    let changed = con.execute(
        "UPDATE sessions SET status = 'closed', closed_at = datetime('now', 'localtime'), total_sales = ?1, closed_by = NULL
         WHERE id = ?2 AND status = 'open'",
        rusqlite::params![total, session_id],
    )?;
    if changed == 0 {
        return Err(Error::SessionAlreadyClosed(session_id));
    }
    Ok(Closed { after_close: session.after_close, total_sales: total, forced: opts.force, session })
}

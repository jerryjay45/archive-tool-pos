//! Turns what the core returns into the plain text the screens show. No rules live here, only wording and
//! number formatting, so it is easy to test without a window.

use crate::{ArchiveRow, BackupRow, KeyRow, LineRow, LogRow, RunRow, SessionRow, YearRow};
use pos_admin_core::admindb::{LogEntry, PairedKey};
use pos_admin_core::archive::{ArchiveResult, RestoreResult};
use pos_admin_core::backup::BackupResult;
use pos_admin_core::sales::{Found, Location, Preview, Status};
use pos_admin_core::tills::{age_text, Closed, TillSession};
use std::path::Path;

/// 1234567.5 -> "$1,234,567.50"
pub fn money(v: f64) -> String {
    let cents = (v.abs() * 100.0).round() as i64;
    let (whole, frac) = (cents / 100, cents % 100);
    let digits = whole.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}${out}.{frac:02}", if v < 0.0 && cents != 0 { "-" } else { "" })
}

pub fn size_text(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1_048_576.0 * 1024.0 {
        format!("{:.1} GB", b / (1_048_576.0 * 1024.0))
    } else if b >= 1_048_576.0 {
        format!("{:.1} MB", b / 1_048_576.0)
    } else {
        format!("{:.0} KB", (b / 1024.0).max(if bytes > 0 { 1.0 } else { 0.0 }))
    }
}

fn day(s: &str) -> &str {
    s.get(..10).unwrap_or(s)
}

pub fn range_text(first: Option<&str>, last: Option<&str>) -> String {
    match (first, last) {
        (Some(a), Some(b)) => format!("{} to {}", day(a), day(b)),
        _ => "-".to_string(),
    }
}

pub fn count(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ── overview ────────────────────────────────────────────────────────────────────────────────

pub fn archive_rows(st: &Status) -> Vec<ArchiveRow> {
    st.archives
        .iter()
        .map(|a| ArchiveRow {
            file: a.file.clone().into(),
            size: size_text(a.bytes).into(),
            receipts: count(a.receipts).into(),
            range: range_text(a.first.as_deref(), a.last.as_deref()).into(),
            problem: a.problem.clone().unwrap_or_default().into(),
        })
        .collect()
}

pub fn run_rows(st: &Status) -> Vec<RunRow> {
    st.recent_runs
        .iter()
        .map(|r| RunRow {
            when: r.run_at.clone().into(),
            kind: r.kind.clone().into(),
            file: file_name(Path::new(&r.archive_file)).into(),
            receipts: format!("{} receipt{}", count(r.receipts), if r.receipts == 1 { "" } else { "s" }).into(),
            total: money(r.total).into(),
        })
        .collect()
}

pub fn open_sessions_text(n: i64) -> String {
    match n {
        0 => "None".to_string(),
        1 => "1 is open".to_string(),
        n => format!("{n} are open"),
    }
}

// ── till sessions ───────────────────────────────────────────────────────────────────────────

pub fn session_rows(list: &[TillSession]) -> Vec<SessionRow> {
    list.iter()
        .map(|s| SessionRow {
            id: s.id as i32,
            label: s.label.clone().into(),
            cashier: s.cashier.clone().into(),
            age: age_text(s.age_minutes).into(),
            tills: s.terminals.join(", ").into(),
            receipts: count(s.receipts).into(),
            sales: money(s.sales_total).into(),
            after: s.after_close.short().into(),
        })
        .collect()
}

pub fn session_detail(s: &TillSession) -> String {
    format!(
        "Session {} - {} ({}), open for {}. {} receipt{}, sales {}.\nAfter it is closed: {}",
        s.label,
        s.cashier,
        s.username,
        age_text(s.age_minutes),
        count(s.receipts),
        if s.receipts == 1 { "" } else { "s" },
        money(s.sales_total),
        s.after_close.short()
    )
}

pub fn closed_text(c: &Closed) -> String {
    format!(
        "Closed {} ({}), sales {}{}.\n{}",
        c.session.label,
        c.session.cashier,
        money(c.total_sales),
        if c.forced { ", forced" } else { "" },
        c.after_close.advice()
    )
}

pub fn pos_line(running: &[pos_admin_core::procs::RunningProc]) -> String {
    if running.is_empty() {
        "The POS is not running on this PC.".to_string()
    } else {
        format!(
            "The POS is running on this PC ({}). Close it before closing a session, or force the close if that till has crashed.",
            pos_admin_core::procs::describe(running)
        )
    }
}

// ── archive ─────────────────────────────────────────────────────────────────────────────────

pub fn year_rows(p: &Preview) -> Vec<YearRow> {
    p.years
        .iter()
        .map(|y| YearRow {
            year: y.year.clone().into(),
            receipts: count(y.receipts).into(),
            lines: count(y.items).into(),
            money: money(y.money).into(),
            range: range_text(Some(&y.first), Some(&y.last)).into(),
        })
        .collect()
}

pub fn plan_summary(p: &Preview) -> String {
    if p.years.is_empty() {
        return format!("Nothing to archive: no receipts are older than {} (the last {} months stay in the live file).", p.cutoff, p.keep_months);
    }
    format!(
        "Keeping the last {} months, {} receipts ({} lines) from before {} would move, about {} of the {} file.",
        p.keep_months,
        count(p.total_receipts),
        count(p.total_items),
        p.cutoff,
        size_text(p.approx_bytes()),
        size_text(p.live_bytes)
    )
}

pub fn archive_lines(r: &ArchiveResult) -> Vec<String> {
    if r.years.is_empty() {
        return vec!["Nothing was old enough to move. Nothing was changed.".to_string()];
    }
    let mut v: Vec<String> = r
        .years
        .iter()
        .map(|y| format!("{}: {} receipts ({} lines, {}) moved to {}", y.year, count(y.receipts), count(y.items), money(y.money), file_name(&y.file)))
        .collect();
    if let Some(b) = &r.backup {
        v.push(format!("Safety copy of the live file before the move: {}", b.display()));
    }
    v.push("Report totals were kept. Every copy was checked before anything was removed.".to_string());
    v
}

// ── find / restore ──────────────────────────────────────────────────────────────────────────

pub struct FoundView {
    pub title: String,
    pub meta: String,
    pub lines: Vec<LineRow>,
    pub refunds: Vec<String>,
    pub archived: bool,
}

pub fn found_view(f: &Found) -> FoundView {
    let place = match &f.location {
        Location::Live => "in the live file".to_string(),
        Location::Archive(name) => format!("in the archive {name}"),
    };
    FoundView {
        title: format!("{} - {place}", f.number),
        meta: format!(
            "{}, status {}, paid by {}. Total {} (subtotal {}, GCT {}, discount {}).",
            f.created_at,
            f.status,
            f.payment_method,
            money(f.total),
            money(f.subtotal),
            money(f.gct_amount),
            money(f.discount_amount)
        ),
        lines: f
            .items
            .iter()
            .map(|l| LineRow { qty: format!("{} x", pos_admin_core::sales::format_quantity(l.quantity)).into(), name: l.name.clone().into(), total: money(l.line_total).into() })
            .collect(),
        refunds: f
            .refunds
            .iter()
            .map(|r| format!("Refund ({}) on {}: {}{}", r.refund_type, r.created_at, money(r.amount), if r.reason.is_empty() { String::new() } else { format!(" - {}", r.reason) }))
            .collect(),
        archived: matches!(f.location, Location::Archive(_)),
    }
}

pub fn restored_text(r: &RestoreResult) -> String {
    format!(
        "{} is back in the live file (from {}): {} lines, {}. A safety copy was made at {}.",
        r.number,
        file_name(&r.from_file),
        count(r.items),
        money(r.money),
        r.backup.display()
    )
}

// ── backup ──────────────────────────────────────────────────────────────────────────────────

pub fn backup_rows(b: &BackupResult) -> Vec<BackupRow> {
    b.files
        .iter()
        .map(|f| BackupRow {
            name: f.name.clone().into(),
            size: size_text(f.bytes).into(),
            note: match f.receipts {
                Some(n) => format!("checked ok, {} receipts", count(n)),
                None => "checked ok".to_string(),
            }
            .into(),
        })
        .collect()
}

pub fn backup_summary(b: &BackupResult) -> String {
    let mut s = format!("Backup made in {}", b.dir.display());
    if !b.pruned.is_empty() {
        s.push_str(&format!(". Removed {} old backup{}.", b.pruned.len(), if b.pruned.len() == 1 { "" } else { "s" }));
    }
    s
}

// ── keys and log ────────────────────────────────────────────────────────────────────────────

pub fn key_rows(keys: &[PairedKey]) -> Vec<KeyRow> {
    keys.iter()
        .map(|k| KeyRow {
            id: k.id as i32,
            label: k.label.clone().into(),
            paired: day(&k.paired_at).to_string().into(),
            approved: k.approved_by.clone().into(),
            state: match (&k.revoked_at, &k.revoked_reason) {
                (Some(at), Some(why)) => format!("cancelled {} ({why})", day(at)),
                (Some(at), None) => format!("cancelled {}", day(at)),
                _ => String::new(),
            }
            .into(),
            active: k.is_active(),
        })
        .collect()
}

pub fn log_rows(entries: &[LogEntry]) -> Vec<LogRow> {
    entries
        .iter()
        .map(|e| LogRow {
            when: e.at.clone().into(),
            action: format!("{}{}", e.action, if e.ok { "" } else { " (refused)" }).into(),
            ok: e.ok,
            detail: format!(
                "{}{}{}",
                e.key_label.as_ref().map(|l| format!("[{l}] ")).unwrap_or_default(),
                e.detail,
                e.approved_by.as_ref().map(|m| format!(" (approved by {m})")).unwrap_or_default()
            )
            .into(),
        })
        .collect()
}

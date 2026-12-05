//! Part 3 tests: archive and restore. They cover the same cases as the Python tool's tests
//! (`tests/test_archive_sales.py`) and a few more that only matter for this port.
//! The fixture uses the POS's checkout.db schema, in the journal mode the real POS uses (WAL) and in the default one.

use pos_admin_core::archive::{self, SUMMARY_SCHEMA};
use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops::pair_key;
use pos_admin_core::paths::DataDir;
use pos_admin_core::sales::{self, Location};
use pos_admin_core::session::Session;
use pos_admin_core::Error;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);
const TODAY: &str = "2026-12-01"; // keep 24 months => cutoff 2024-12-01

const SCHEMA: &str = "
CREATE TABLE receipts (
    id INTEGER PRIMARY KEY AUTOINCREMENT, receipt_number TEXT NOT NULL UNIQUE, user_id INTEGER NOT NULL, session_id INTEGER NOT NULL,
    subtotal REAL NOT NULL DEFAULT 0.0, gct_amount REAL NOT NULL DEFAULT 0.0, discount_amount REAL NOT NULL DEFAULT 0.0,
    total REAL NOT NULL DEFAULT 0.0, payment_method TEXT NOT NULL DEFAULT 'cash' CHECK(payment_method IN ('cash','card','split')),
    cash_tendered REAL, card_amount REAL, change_given REAL,
    status TEXT NOT NULL DEFAULT 'completed' CHECK(status IN ('completed','voided','refunded')),
    created_at TEXT NOT NULL DEFAULT (datetime('now', 'localtime')));
CREATE TABLE receipt_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT, receipt_id INTEGER NOT NULL REFERENCES receipts(id) ON DELETE CASCADE, product_id INTEGER,
    barcode TEXT NOT NULL, product_name TEXT NOT NULL, quantity INTEGER NOT NULL DEFAULT 1, unit_price REAL NOT NULL,
    discount_amount REAL NOT NULL DEFAULT 0.0, gct_amount REAL NOT NULL DEFAULT 0.0, line_total REAL NOT NULL);
CREATE TABLE refunds (
    id INTEGER PRIMARY KEY AUTOINCREMENT, receipt_id INTEGER NOT NULL REFERENCES receipts(id) ON DELETE CASCADE, user_id INTEGER NOT NULL,
    refund_type TEXT NOT NULL CHECK(refund_type IN ('void','partial','full','exchange')), reason TEXT NOT NULL DEFAULT '',
    amount REAL NOT NULL DEFAULT 0.0, created_at TEXT NOT NULL DEFAULT (datetime('now', 'localtime')));
CREATE TABLE refund_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT, refund_id INTEGER NOT NULL REFERENCES refunds(id) ON DELETE CASCADE,
    receipt_item_id INTEGER NOT NULL REFERENCES receipt_items(id) ON DELETE CASCADE, quantity INTEGER NOT NULL CHECK(quantity > 0),
    line_amount REAL NOT NULL DEFAULT 0.0, exchange_for_name TEXT, exchange_for_product_id INTEGER);
CREATE INDEX idx_receipts_number ON receipts(receipt_number);
CREATE INDEX idx_receipts_date ON receipts(created_at);
CREATE INDEX idx_items_receipt ON receipt_items(receipt_id);
CREATE INDEX idx_refunds_receipt ON refunds(receipt_id);
";

struct Shop {
    dir: PathBuf,
    data: DataDir,
}
impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn hash(password: &str) -> String {
    use sha2::{Digest, Sha256};
    let salt = "0123456789abcdef0123456789abcdef";
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(password.as_bytes());
    format!("{salt}:{}", hex::encode(h.finalize()))
}

fn receipt(con: &Connection, number: &str, at: &str, total: f64, status: &str, method: &str, name: &str, qty: i64) -> i64 {
    con.execute(
        "INSERT INTO receipts (receipt_number, user_id, session_id, subtotal, total, status, payment_method, created_at) VALUES (?1,1,1,?4,?4,?3,?5,?2)",
        rusqlite::params![number, at, status, total, method],
    )
    .unwrap();
    let id = con.last_insert_rowid();
    con.execute(
        "INSERT INTO receipt_items (receipt_id, product_id, barcode, product_name, quantity, unit_price, line_total) VALUES (?1,7,'123',?2,?3,?4,?5)",
        rusqlite::params![id, name, qty, total / qty as f64, total],
    )
    .unwrap();
    id
}

fn refund(con: &Connection, receipt_id: i64, at: &str, amount: f64) {
    con.execute(
        "INSERT INTO refunds (receipt_id, user_id, refund_type, reason, amount, created_at) VALUES (?1,1,'partial','returned',?2,?3)",
        rusqlite::params![receipt_id, amount, at],
    )
    .unwrap();
    let rid = con.last_insert_rowid();
    let item: i64 = con.query_row("SELECT id FROM receipt_items WHERE receipt_id = ?1", [receipt_id], |r| r.get(0)).unwrap();
    con.execute("INSERT INTO refund_items (refund_id, receipt_item_id, quantity, line_amount) VALUES (?1,?2,1,?3)", rusqlite::params![rid, item, amount]).unwrap();
}

/// Same shape as the Python tests: three old receipts and one old refunded one in 2023-2024, an old receipt with a
/// refund dated today (stays), a recent one, one inside the 6-month margin, and the newest of the terminal (stays).
fn shop(journal: &str) -> Shop {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("pos-admin-p3-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = DataDir::new(&dir);
    let con = Connection::open(data.checkout_db()).unwrap();
    con.query_row(&format!("PRAGMA journal_mode={journal}"), [], |_| Ok(())).unwrap();
    con.execute_batch(SCHEMA).unwrap();
    receipt(&con, "T01-0001", "2023-06-01 10:00:00", 100.00, "completed", "cash", "OLD A", 2);
    receipt(&con, "T01-0002", "2024-06-15 10:00:00", 60.50, "completed", "cash", "OLD B", 2);
    receipt(&con, "T01-0003", "2024-06-15 11:00:00", 40.00, "completed", "card", "OLD B", 2);
    let r4 = receipt(&con, "T01-0004", "2024-06-16 10:00:00", 80.00, "completed", "cash", "OLD R", 2);
    refund(&con, r4, "2024-06-16 12:00:00", 40.00);
    receipt(&con, "T01-0005", "2024-06-17 10:00:00", 7.00, "voided", "cash", "OLD V", 1);
    receipt(&con, "T01-0006", "2026-11-01 10:00:00", 25.00, "completed", "cash", "NEW", 1);
    receipt(&con, "T01-0007", "2026-07-01 10:00:00", 15.00, "completed", "cash", "MID", 1);
    let r8 = receipt(&con, "T01-0008", "2024-06-18 10:00:00", 50.00, "completed", "cash", "OLD KEEP", 2);
    refund(&con, r8, "2026-12-01 09:00:00", 25.00); // a refund dated today keeps its old receipt in the live file
    receipt(&con, "T01-0009", "2026-11-02 10:00:00", 5.00, "completed", "cash", "NEWEST", 1);
    drop(con);

    let u = Connection::open(data.users_db()).unwrap();
    u.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, full_name TEXT NOT NULL, username TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL, role TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'closed');",
    )
    .unwrap();
    u.execute("INSERT INTO users (full_name, username, password_hash, role) VALUES ('Mary','BOSS',?1,'manager')", [hash("SECRET12")]).unwrap();
    drop(u);
    Shop { dir, data }
}

fn q<T: rusqlite::types::FromSql>(path: &std::path::Path, sql: &str) -> T {
    Connection::open(path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

fn live<T: rusqlite::types::FromSql>(s: &Shop, sql: &str) -> T {
    q(&s.data.checkout_db(), sql)
}

fn numbers(s: &Shop) -> Vec<String> {
    let c = Connection::open(s.data.checkout_db()).unwrap();
    let mut st = c.prepare("SELECT receipt_number FROM receipts ORDER BY id").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
}

fn archive_total(s: &Shop, sql: &str) -> f64 {
    sales::archive_files(&s.data).iter().map(|p| q::<f64>(p, sql)).sum()
}

const MOVES: [&str; 5] = ["T01-0001", "T01-0002", "T01-0003", "T01-0004", "T01-0005"];
const STAYS: [&str; 4] = ["T01-0006", "T01-0007", "T01-0008", "T01-0009"];

// ── refusals ────────────────────────────────────────────────────────────────────────────────

#[test]
fn it_refuses_a_cutoff_inside_the_refund_margin() {
    let s = shop("WAL");
    let e = archive::archive(&s.data, 3, Some(TODAY)).unwrap_err();
    assert!(e.to_string().contains("at least 6 months"), "{e}");
    assert_eq!(numbers(&s).len(), 9);
    assert!(!s.dir.join("archive").exists());
}

#[test]
fn it_refuses_while_a_till_session_is_open() {
    let s = shop("WAL");
    Connection::open(s.data.users_db()).unwrap().execute("INSERT INTO sessions (user_id, status) VALUES (1, 'open')", []).unwrap();
    assert!(matches!(archive::archive(&s.data, 24, Some(TODAY)), Err(Error::OpenSessions(1))));
    assert!(matches!(archive::restore(&s.data, "T01-0001"), Err(Error::OpenSessions(1))));
    assert_eq!(numbers(&s).len(), 9);
}

#[test]
fn it_refuses_while_the_pos_has_the_sales_file_open() {
    for journal in ["WAL", "DELETE"] {
        let s = shop(journal);
        let till = Connection::open(s.data.checkout_db()).unwrap();
        till.execute_batch("BEGIN IMMEDIATE").unwrap(); // a till in the middle of a sale
        let e = archive::archive(&s.data, 24, Some(TODAY)).unwrap_err();
        assert!(matches!(e, Error::SalesFileInUse), "{journal}: {e}");
        till.execute_batch("ROLLBACK").unwrap();
        drop(till);
        assert_eq!(numbers(&s).len(), 9, "{journal}");
    }
}

// ── the run ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn run_moves_old_receipts_keeps_the_rest_and_the_totals_add_up() {
    for journal in ["WAL", "DELETE"] {
        let s = shop(journal);
        let all_total: f64 = live(&s, "SELECT ROUND(SUM(total), 2) FROM receipts");
        let all_items: f64 = live(&s, "SELECT ROUND(SUM(line_total), 2) FROM receipt_items");
        let r = archive::archive(&s.data, 24, Some(TODAY)).unwrap();

        assert_eq!(r.cutoff, "2024-12-01");
        assert_eq!(r.years.iter().map(|y| y.year.as_str()).collect::<Vec<_>>(), ["2023", "2024"], "{journal}");
        assert_eq!(r.years.iter().map(|y| y.receipts).sum::<i64>(), 5);
        let left = numbers(&s);
        for m in MOVES {
            assert!(!left.contains(&m.to_string()), "{m} left the live file ({journal})");
        }
        for k in STAYS {
            assert!(left.contains(&k.to_string()), "{k} stays ({journal})");
        }
        // nothing lost: live + archives = what there was
        let now: f64 = live(&s, "SELECT ROUND(COALESCE(SUM(total), 0), 2) FROM receipts");
        let moved = archive_total(&s, "SELECT COALESCE(SUM(total), 0) FROM receipts");
        assert!((now + moved - all_total).abs() < 0.005, "{journal}: {now} + {moved} vs {all_total}");
        let items_now: f64 = live(&s, "SELECT ROUND(COALESCE(SUM(line_total), 0), 2) FROM receipt_items");
        let items_moved = archive_total(&s, "SELECT COALESCE(SUM(line_total), 0) FROM receipt_items");
        assert!((items_now + items_moved - all_items).abs() < 0.005);
        let names: Vec<String> = sales::archive_files(&s.data).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["sales_2023.db", "sales_2024.db"]);
        // the refund of an archived receipt moved with it; the one on a kept receipt stayed
        assert_eq!(archive_total(&s, "SELECT COUNT(*) FROM refunds"), 1.0);
        assert_eq!(archive_total(&s, "SELECT COUNT(*) FROM refund_items"), 1.0);
        assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM refunds"), 1);
        assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM refund_items"), 1);
    }
}

#[test]
fn summaries_carry_the_moved_sales() {
    let s = shop("WAL");
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let c = s.data.checkout_db();
    assert_eq!(q::<f64>(&c, "SELECT ROUND(SUM(total), 2) FROM sales_daily"), 287.5); // 100 + 60.5 + 40 + 80 + 7
    assert_eq!(q::<f64>(&c, "SELECT ROUND(SUM(total), 2) FROM sales_daily WHERE status != 'voided'"), 280.5);
    assert_eq!(q::<i64>(&c, "SELECT SUM(receipts) FROM sales_daily"), 5);
    assert_eq!(q::<i64>(&c, "SELECT quantity FROM sales_monthly_items WHERE product_name = 'OLD B'"), 4);
    assert_eq!(q::<i64>(&c, "SELECT COUNT(*) FROM sales_monthly_items WHERE product_name = 'OLD V'"), 0, "voided sales are not counted as sold");
    assert_eq!(q::<f64>(&c, "SELECT ROUND(SUM(amount), 2) FROM sales_daily_refunds"), 40.0);
    assert_eq!(q::<i64>(&c, "SELECT COUNT(*) FROM archive_log WHERE kind = 'archive'"), 2);
}

#[test]
fn a_backup_is_made_and_the_run_can_repeat_safely() {
    let s = shop("WAL");
    let r = archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let backup = r.backup.unwrap();
    assert!(backup.exists());
    assert_eq!(q::<i64>(&backup, "SELECT COUNT(*) FROM receipts"), 9, "the safety copy is from before the move");
    let again = archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    assert!(again.years.is_empty() && again.backup.is_none());
    assert_eq!(numbers(&s).len(), 4);
    assert_eq!(live::<i64>(&s, "SELECT SUM(receipts) FROM sales_daily"), 5, "summaries are not counted twice");
}

#[test]
fn only_the_last_three_safety_copies_are_kept() {
    let s = shop("WAL");
    let dir = s.dir.join("archive");
    std::fs::create_dir_all(&dir).unwrap();
    for stamp in ["20250101_000001", "20250101_000002", "20250101_000003", "20250101_000004"] {
        std::fs::write(dir.join(format!("pre_archive_{stamp}.db")), b"x").unwrap();
    }
    std::fs::write(dir.join("pre_archive_notes.txt"), b"mine").unwrap();
    std::fs::write(dir.join("pre_archive_keepme.db"), b"mine").unwrap();
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("pre_archive_")).collect();
    left.sort();
    assert_eq!(left.len(), 5, "{left:?}"); // 3 safety copies + the two files the tool did not make
    assert!(left.contains(&"pre_archive_notes.txt".to_string()) && left.contains(&"pre_archive_keepme.db".to_string()));
    assert!(!left.contains(&"pre_archive_20250101_000001.db".to_string()));
}

#[test]
fn find_looks_in_the_live_file_and_the_archives() {
    let s = shop("WAL");
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let f = sales::find(&s.data, "t01-0002").unwrap();
    assert!(matches!(&f.location, Location::Archive(n) if n == "sales_2024.db"));
    assert_eq!(f.items[0].name, "OLD B");
    assert!(matches!(sales::find(&s.data, "T01-0006").unwrap().location, Location::Live));
    assert!(matches!(sales::find(&s.data, "T99-9999"), Err(Error::ReceiptNotFound(_))));
}

// ── restore ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn restore_brings_a_receipt_back_and_takes_it_out_of_the_summaries() {
    let s = shop("WAL");
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let r = archive::restore(&s.data, "t01-0004").unwrap();
    assert_eq!((r.receipts, r.items), (1, 1));
    assert_eq!(live::<f64>(&s, "SELECT total FROM receipts WHERE receipt_number = 'T01-0004'"), 80.0);
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM refunds WHERE receipt_id = (SELECT id FROM receipts WHERE receipt_number = 'T01-0004')"), 1);
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM refund_items"), 2, "its refund line is back too (plus the kept receipt's)");
    assert_eq!(live::<f64>(&s, "SELECT ROUND(SUM(total), 2) FROM sales_daily"), 207.5);
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM sales_daily_refunds"), 0);
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM sales_monthly_items WHERE product_name = 'OLD R'"), 0);
    assert_eq!(archive_total(&s, "SELECT COUNT(*) FROM receipts WHERE receipt_number = 'T01-0004'"), 0.0, "it left the archive");
    assert!(matches!(sales::find(&s.data, "T01-0004").unwrap().location, Location::Live));
    assert!(matches!(archive::restore(&s.data, "T01-0004"), Err(Error::Invalid(m)) if m.contains("already in the live file")));
    // and it can be archived again, ending where it was
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    assert_eq!(live::<f64>(&s, "SELECT ROUND(SUM(total), 2) FROM sales_daily"), 287.5);
    assert_eq!(live::<i64>(&s, "SELECT SUM(refunds) FROM sales_daily_refunds"), 1);
}

#[test]
fn restore_refuses_when_the_summaries_never_included_the_receipt() {
    let s = shop("WAL");
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    // an archive put together by hand: its sales were never added to the report summaries
    for t in ["sales_daily", "sales_monthly_items", "sales_daily_refunds"] {
        Connection::open(s.data.checkout_db()).unwrap().execute(&format!("DELETE FROM {t}"), []).unwrap();
    }
    let live_before = numbers(&s);
    let runs: i64 = live(&s, "SELECT COUNT(*) FROM archive_log");

    assert!(matches!(archive::restore(&s.data, "T01-0004"), Err(Error::SummariesDoNotCover(n)) if n == "T01-0004"));

    assert_eq!(numbers(&s), live_before, "nothing came back");
    assert_eq!(archive_total(&s, "SELECT COUNT(*) FROM receipts WHERE receipt_number = 'T01-0004'"), 1.0, "it is still in the archive");
    for t in ["sales_daily", "sales_monthly_items", "sales_daily_refunds"] {
        assert_eq!(live::<i64>(&s, &format!("SELECT COUNT(*) FROM {t}")), 0, "{t} was rolled back, with no negative rows left");
    }
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM archive_log"), runs, "no restore was logged");
}

fn decimal_receipt(con: &Connection, number: &str, at: &str, lines: &[(&str, f64, f64)]) {
    let total: f64 = lines.iter().map(|l| l.2).sum();
    con.execute(
        "INSERT INTO receipts (receipt_number, user_id, session_id, subtotal, total, created_at) VALUES (?1, 1, 1, ?3, ?3, ?2)",
        rusqlite::params![number, at, total],
    )
    .unwrap();
    let id = con.last_insert_rowid();
    for (name, qty, line) in lines {
        con.execute(
            "INSERT INTO receipt_items (receipt_id, barcode, product_name, quantity, unit_price, line_total) VALUES (?1, '1', ?2, ?3, ?4, ?4)",
            rusqlite::params![id, name, qty, line],
        )
        .unwrap();
    }
}

#[test]
fn quantities_are_shown_the_way_people_write_them() {
    for (q, text) in [(3.0, "3"), (0.5, "0.5"), (3.5, "3.5"), (2.125, "2.125"), (0.1 + 0.2, "0.3"), (1234.0, "1234"), (0.0004, "0")] {
        assert_eq!(sales::format_quantity(q), text, "{q}");
    }
}

#[test]
fn decimal_quantities_are_found_archived_and_restored_without_leftovers() {
    // The POS sells by weight now (0.5, 3.5): the quantity column keeps real numbers in it.
    let s = shop("WAL");
    {
        let con = Connection::open(s.data.checkout_db()).unwrap();
        decimal_receipt(&con, "T05-0001", "2023-03-03 10:00:00", &[("Rice", 0.1, 1.0), ("Cheese", 0.5, 5.0)]);
        decimal_receipt(&con, "T05-0002", "2023-03-04 10:00:00", &[("Rice", 0.2, 2.0), ("Cheese", 3.5, 35.0)]);
        decimal_receipt(&con, "T05-0003", "2026-11-05 10:00:00", &[("Rice", 1.5, 15.0)]); // the terminal's newest stays
    }
    let f = sales::find(&s.data, "t05-0001").unwrap();
    assert_eq!(f.items[1].quantity, 0.5);
    assert_eq!(sales::format_quantity(f.items[1].quantity), "0.5");

    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    // 0.1 + 0.2 is 0.30000000000000004 in floating point; the summary keeps three decimals, as the POS's stock does
    assert_eq!(live::<f64>(&s, "SELECT quantity FROM sales_monthly_items WHERE product_name = 'Rice'"), 0.3);
    assert_eq!(live::<f64>(&s, "SELECT quantity FROM sales_monthly_items WHERE product_name = 'Cheese'"), 4.0);
    assert_eq!(sales::find(&s.data, "T05-0002").unwrap().items[1].quantity, 3.5, "read back from the archive file");

    archive::restore(&s.data, "T05-0001").unwrap();
    assert_eq!(live::<f64>(&s, "SELECT quantity FROM sales_monthly_items WHERE product_name = 'Rice'"), 0.2);
    assert_eq!(live::<f64>(&s, "SELECT quantity FROM receipt_items WHERE product_name = 'Cheese' AND receipt_id = (SELECT id FROM receipts WHERE receipt_number = 'T05-0001')"), 0.5);

    // the second restore must not be refused or leave a speck behind (0.30000000000000004 - 0.1 - 0.2 is not 0)
    archive::restore(&s.data, "T05-0002").unwrap();
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM sales_monthly_items WHERE product_name IN ('Rice', 'Cheese')"), 0, "no leftover rows");
}

#[test]
fn restoring_an_unknown_receipt_changes_nothing() {
    let s = shop("WAL");
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let before = numbers(&s);
    assert!(matches!(archive::restore(&s.data, "T99-0001"), Err(Error::Invalid(m)) if m.contains("no receipt T99-0001")));
    assert_eq!(numbers(&s), before);
}

// ── numbering and the guard against a bad copy ──────────────────────────────────────────────

#[test]
fn numbering_continues_each_terminals_newest_receipt_stays() {
    let s = shop("WAL");
    let con = Connection::open(s.data.checkout_db()).unwrap();
    receipt(&con, "T02-0001", "2022-01-01 10:00:00", 9.0, "completed", "cash", "T2 OLD", 1);
    receipt(&con, "T02-0002", "2022-01-02 10:00:00", 9.0, "completed", "cash", "T2 NEWEST BUT OLD", 1);
    drop(con);
    archive::archive(&s.data, 24, Some(TODAY)).unwrap();
    let left = numbers(&s);
    assert!(left.contains(&"T02-0002".to_string()), "a terminal whose newest receipt is old keeps it: {left:?}");
    assert!(!left.contains(&"T02-0001".to_string()));
    assert!(left.contains(&"T01-0009".to_string()));
}

#[test]
fn a_copy_that_does_not_match_stops_the_run_before_anything_is_removed() {
    let s = shop("WAL");
    // an archive file that already holds a different receipt under the same id: INSERT OR IGNORE would skip ours
    let dir = s.dir.join("archive");
    std::fs::create_dir_all(&dir).unwrap();
    let arc = Connection::open(dir.join("sales_2024.db")).unwrap();
    arc.execute_batch(SCHEMA).unwrap();
    arc.execute("INSERT INTO receipts (id, receipt_number, user_id, session_id, total, created_at) VALUES (2, 'ZZ-0001', 1, 1, 1.0, '2024-01-01 00:00:00')", []).unwrap();
    drop(arc);
    let e = archive::archive(&s.data, 24, Some(TODAY)).unwrap_err();
    assert!(matches!(e, Error::CopyMismatch(_)), "{e}");
    // the 2023 year went through before the 2024 one failed; the 2024 receipts are all still live
    for n in ["T01-0002", "T01-0003", "T01-0004", "T01-0005"] {
        assert!(numbers(&s).contains(&n.to_string()), "{n} must still be in the live file");
    }
    assert_eq!(live::<i64>(&s, "SELECT COUNT(*) FROM archive_log"), 1, "only the year that verified is logged");
    assert_eq!(live::<i64>(&s, "SELECT SUM(receipts) FROM sales_daily"), 1, "summaries only hold the year that moved");
    // and the file is usable afterwards (no stuck transaction or attachment)
    Connection::open(s.data.checkout_db()).unwrap().execute("INSERT INTO sales_daily (day,status,payment_method) VALUES ('x','x','x')", []).unwrap();
}

// ── who did it ──────────────────────────────────────────────────────────────────────────────

#[test]
fn the_admin_log_records_who_archived_and_restored() {
    let s = shop("WAL");
    let key = KeyFile::generate("Tech Jay", None).unwrap();
    pair_key(&s.data, &key, "secret12").unwrap();
    let me = Session::start(s.data.clone(), &key.unlock(None).unwrap()).unwrap();
    let r = me.archive(24).unwrap();
    assert!(r.years.len() <= 2);
    me.restore("T01-0004").unwrap_or_else(|e| panic!("{e}")); // the fixture's dates are real, so this keeps 2026-based cutoffs honest
    let log = me.log_entries(20).unwrap();
    assert!(log.iter().any(|e| e.action == "archive" && e.ok && e.key_label.as_deref() == Some("Tech Jay")));
    assert!(log.iter().any(|e| e.action == "restore" && e.ok && e.key_label.as_deref() == Some("Tech Jay")));
    // a refused run is logged too
    Connection::open(s.data.users_db()).unwrap().execute("INSERT INTO sessions (user_id, status) VALUES (1, 'open')", []).unwrap();
    assert!(me.archive(24).is_err());
    assert!(me.log_entries(5).unwrap().iter().any(|e| e.action == "archive" && !e.ok));
}

#[test]
fn the_summary_schema_is_idempotent() {
    let s = shop("WAL");
    let c = Connection::open(s.data.checkout_db()).unwrap();
    c.execute_batch(SUMMARY_SCHEMA).unwrap();
    c.execute_batch(SUMMARY_SCHEMA).unwrap();
}

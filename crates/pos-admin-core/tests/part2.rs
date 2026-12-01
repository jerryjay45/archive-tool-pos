//! Part 2 tests: status, preview, find and backup. All of it is read-only on the shop's files.
//! The fixture uses the Python POS's checkout.db schema and its archive keep rules.

use pos_admin_core::backup::{self, is_backup_dir_name};
use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops::pair_key;
use pos_admin_core::paths::DataDir;
use pos_admin_core::sales::{self, cutoff_for, minus_months, Location, Preview};
use pos_admin_core::session::Session;
use pos_admin_core::Error;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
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
CREATE TABLE archive_log (id INTEGER PRIMARY KEY AUTOINCREMENT, run_at TEXT NOT NULL DEFAULT (datetime('now','localtime')),
    kind TEXT NOT NULL, archive_file TEXT NOT NULL, cutoff TEXT, receipts INTEGER NOT NULL, items INTEGER NOT NULL, total REAL NOT NULL);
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

fn tmp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("pos-admin-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn receipt(con: &Connection, number: &str, at: &str, total: f64, status: &str, lines: &[(&str, i64, f64)]) -> i64 {
    con.execute(
        "INSERT INTO receipts (receipt_number, user_id, session_id, subtotal, total, status, created_at) VALUES (?1,1,1,?4,?4,?3,?2)",
        rusqlite::params![number, at, status, total],
    )
    .unwrap();
    let id = con.last_insert_rowid();
    for (name, qty, line) in lines {
        con.execute(
            "INSERT INTO receipt_items (receipt_id, barcode, product_name, quantity, unit_price, line_total) VALUES (?1,'123',?2,?3,?4,?4)",
            rusqlite::params![id, name, qty, line],
        )
        .unwrap();
    }
    id
}

fn refund(con: &Connection, receipt_id: i64, at: &str, amount: f64) {
    con.execute(
        "INSERT INTO refunds (receipt_id, user_id, refund_type, reason, amount, created_at) VALUES (?1,1,'partial','damaged',?2,?3)",
        rusqlite::params![receipt_id, amount, at],
    )
    .unwrap();
}

/// Terminal T01 has ids 1-4, T02 has ids 5-6. With cutoff 2024-12-01 only ids 1, 3 and 5 may move:
/// 2 has a recent refund, 4 is newer than the cutoff, 6 is T02's newest (numbering must continue).
fn shop_with(journal: &str) -> Shop {
    let dir = tmp_dir("p2");
    let data = DataDir::new(&dir);
    let con = Connection::open(data.checkout_db()).unwrap();
    con.execute_batch(&format!("PRAGMA journal_mode={journal};")).unwrap_or(());
    con.execute_batch(SCHEMA).unwrap();
    receipt(&con, "T01-0001", "2022-03-05 10:00:00", 100.0, "completed", &[("Rice 5lb", 2, 60.0), ("Milk", 1, 40.0)]);
    let r2 = receipt(&con, "T01-0002", "2023-07-10 11:00:00", 200.0, "completed", &[("Oil", 1, 200.0)]);
    let r3 = receipt(&con, "T01-0003", "2024-06-15 12:00:00", 300.0, "voided", &[("TV", 1, 150.0), ("Cable", 2, 100.0), ("Plug", 1, 50.0)]);
    receipt(&con, "T01-0004", "2024-12-15 09:00:00", 50.0, "completed", &[("Bread", 1, 50.0)]);
    receipt(&con, "T02-0001", "2022-05-01 14:00:00", 40.0, "completed", &[("Soda", 1, 40.0)]);
    receipt(&con, "T02-0002", "2023-01-01 15:00:00", 60.0, "completed", &[("Juice", 1, 60.0)]);
    refund(&con, r2, "2025-01-10 10:00:00", 20.0); // recent refund: receipt 2 stays
    refund(&con, r3, "2024-07-01 10:00:00", 30.0); // old refund: moves with receipt 3
    con.execute("INSERT INTO archive_log (kind, archive_file, cutoff, receipts, items, total) VALUES ('archive','/x/sales_2020.db','2022-01-01',5,9,123.45)", []).unwrap();
    drop(con);

    let u = Connection::open(data.users_db()).unwrap();
    u.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, full_name TEXT NOT NULL, username TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL, role TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'open');
         INSERT INTO sessions (user_id, status) VALUES (1,'open'), (2,'open'), (3,'closed');",
    )
    .unwrap();
    u.execute("INSERT INTO users (full_name, username, password_hash, role) VALUES ('Mary','BOSS',?1,'manager')", [hash("SECRET12")]).unwrap();
    drop(u);

    Connection::open(data.config_db()).unwrap().execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL); INSERT INTO settings VALUES ('a','1');").unwrap();
    Shop { dir, data }
}

fn shop() -> Shop {
    shop_with("DELETE")
}

fn hash(password: &str) -> String {
    use sha2::{Digest, Sha256};
    let salt = "0123456789abcdef0123456789abcdef";
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(password.as_bytes());
    format!("{salt}:{}", hex::encode(h.finalize()))
}

fn add_archive(s: &Shop) {
    let dir = s.dir.join("archive");
    std::fs::create_dir_all(&dir).unwrap();
    let con = Connection::open(dir.join("sales_2021.db")).unwrap();
    con.execute_batch(SCHEMA).unwrap();
    let id = receipt(&con, "T01-9001", "2021-02-02 08:00:00", 9.99, "completed", &[("Old thing", 1, 9.99)]);
    refund(&con, id, "2021-03-01 08:00:00", 1.50);
}

fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = vec![];
    fn walk(d: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                out.push((p.strip_prefix(root).unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()));
            }
        }
    }
    walk(dir, dir, &mut v);
    v.sort();
    v
}

// ── dates and the keep rule ────────────────────────────────────────────────────────────────

#[test]
fn month_arithmetic_clamps_to_the_end_of_a_short_month() {
    assert_eq!(minus_months("2026-12-01", 24).unwrap(), "2024-12-01");
    assert_eq!(minus_months("2026-03-31", 1).unwrap(), "2026-02-28");
    assert_eq!(minus_months("2024-03-31", 1).unwrap(), "2024-02-29");
    assert_eq!(minus_months("2026-01-15", 13).unwrap(), "2024-12-15");
    assert_eq!(minus_months("2026-01-15", 0).unwrap(), "2026-01-15");
    assert!(minus_months("2026-13-01", 1).is_err());
    assert!(minus_months("nonsense", 1).is_err());
}

#[test]
fn the_live_file_must_keep_at_least_six_months() {
    assert!(matches!(cutoff_for(5, TODAY), Err(Error::Invalid(_))));
    assert!(matches!(cutoff_for(0, TODAY), Err(Error::Invalid(_))));
    assert_eq!(cutoff_for(6, TODAY).unwrap(), "2026-06-01");
    assert_eq!(cutoff_for(24, TODAY).unwrap(), "2024-12-01");
}

// ── preview ────────────────────────────────────────────────────────────────────────────────

#[test]
fn preview_picks_the_receipts_the_python_tool_would_move() {
    let s = shop();
    let p = sales::preview(&s.data, 24, Some(TODAY)).unwrap();
    assert_eq!(p.cutoff, "2024-12-01");
    assert_eq!(p.live_receipts, 6);
    let years: Vec<_> = p.years.iter().map(|y| (y.year.as_str(), y.receipts, y.items, y.refunds, y.money)).collect();
    assert_eq!(years, [("2022", 2, 3, 0, 140.0), ("2024", 1, 3, 1, 300.0)]);
    assert_eq!((p.years[0].first.as_str(), p.years[0].last.as_str()), ("2022-03-05 10:00:00", "2022-05-01 14:00:00"));
    assert_eq!((p.total_receipts, p.total_items), (3, 6));
}

#[test]
fn a_shorter_keep_window_moves_more_but_never_the_newest_of_each_terminal() {
    let s = shop();
    // cutoff 2026-06-01: the 2025 refund no longer protects receipt 2; ids 4 and 6 are each terminal's newest.
    let p = sales::preview(&s.data, 6, Some(TODAY)).unwrap();
    assert_eq!(p.total_receipts, 4);
    assert_eq!(p.years.iter().map(|y| y.year.as_str()).collect::<Vec<_>>(), ["2022", "2023", "2024"]);
}

#[test]
fn preview_refuses_a_window_under_six_months() {
    let s = shop();
    assert!(sales::preview(&s.data, 3, Some(TODAY)).is_err());
}

#[test]
fn nothing_old_enough_means_nothing_to_move() {
    let s = shop();
    let p = sales::preview(&s.data, 24, Some("2022-01-01")).unwrap();
    assert!(p.years.is_empty());
    assert_eq!(p.total_receipts, 0);
}

#[test]
fn preview_status_and_find_change_nothing_on_disk() {
    let s = shop();
    add_archive(&s);
    let before = snapshot(&s.dir);
    sales::preview(&s.data, 24, Some(TODAY)).unwrap();
    sales::status(&s.data).unwrap();
    sales::find(&s.data, "T01-0003").unwrap();
    sales::find(&s.data, "T01-9001").unwrap();
    assert_eq!(before, snapshot(&s.dir), "every file, and the list of files, is exactly as it was");
}

#[test]
fn reading_works_while_a_till_has_the_file_open() {
    let s = shop_with("WAL");
    // A till with an uncommitted sale in progress.
    let till = Connection::open(s.data.checkout_db()).unwrap();
    till.execute_batch("BEGIN IMMEDIATE;").unwrap();
    till.execute("INSERT INTO receipts (receipt_number, user_id, session_id, total) VALUES ('T01-0005',1,1,5)", []).unwrap();

    assert_eq!(sales::status(&s.data).unwrap().receipts, 6, "the unfinished sale is not counted");
    assert_eq!(sales::preview(&s.data, 24, Some(TODAY)).unwrap().total_receipts, 3);
    assert!(sales::find(&s.data, "T01-0001").is_ok());
    till.execute_batch("ROLLBACK;").unwrap();
}

#[test]
fn approximate_size_follows_the_share_of_receipts() {
    let p = Preview { keep_months: 24, cutoff: "x".into(), live_receipts: 10, live_bytes: 1000, years: vec![], total_receipts: 3, total_items: 0 };
    assert_eq!(p.approx_bytes(), 300);
    let empty = Preview { live_receipts: 0, ..p };
    assert_eq!(empty.approx_bytes(), 0);
}

// ── status ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn status_reports_the_live_file_the_archives_and_open_sessions() {
    let s = shop();
    add_archive(&s);
    let st = sales::status(&s.data).unwrap();
    assert_eq!((st.receipts, st.items), (6, 9));
    assert_eq!((st.first.as_deref(), st.last.as_deref()), (Some("2022-03-05 10:00:00"), Some("2024-12-15 09:00:00")));
    assert_eq!(st.open_sessions, 2);
    assert!(st.checkout_bytes > 0);
    assert_eq!(st.recent_runs.len(), 1);
    assert_eq!((st.recent_runs[0].kind.as_str(), st.recent_runs[0].receipts), ("archive", 5));
    assert_eq!(st.archives.len(), 1);
    assert_eq!((st.archives[0].file.as_str(), st.archives[0].receipts), ("sales_2021.db", 1));
    assert!(st.archives[0].problem.is_none());
}

#[test]
fn a_damaged_archive_is_reported_without_hiding_the_others() {
    let s = shop();
    add_archive(&s);
    std::fs::write(s.dir.join("archive").join("sales_2020.db"), b"this is not a database at all").unwrap();
    let st = sales::status(&s.data).unwrap();
    assert_eq!(st.archives.len(), 2);
    assert!(st.archives[0].problem.is_some(), "sales_2020.db is damaged");
    assert_eq!(st.archives[1].receipts, 1);
}

#[test]
fn status_without_a_sales_file_says_so() {
    let dir = tmp_dir("empty");
    let _s = Shop { dir: dir.clone(), data: DataDir::new(&dir) };
    assert!(matches!(sales::status(&_s.data), Err(Error::Invalid(_))));
}

#[test]
fn other_files_in_the_archive_folder_are_not_mistaken_for_archives() {
    let s = shop();
    let dir = s.dir.join("archive");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("pre_archive_20260101_000000.db"), b"x").unwrap();
    std::fs::write(dir.join("sales_notes.txt"), b"x").unwrap();
    assert!(sales::status(&s.data).unwrap().archives.is_empty());
}

// ── find ───────────────────────────────────────────────────────────────────────────────────

#[test]
fn find_reads_a_live_receipt_whatever_the_case() {
    let s = shop();
    let f = sales::find(&s.data, "  t01-0003 ").unwrap();
    assert_eq!(f.location, Location::Live);
    assert_eq!((f.number.as_str(), f.status.as_str(), f.total), ("T01-0003", "voided", 300.0));
    assert_eq!(f.items.len(), 3);
    assert_eq!(f.items[1].name, "Cable");
    assert_eq!(f.refunds.len(), 1);
    assert_eq!((f.refunds[0].refund_type.as_str(), f.refunds[0].amount, f.refunds[0].reason.as_str()), ("partial", 30.0, "damaged"));
}

#[test]
fn find_looks_in_the_archives_when_the_live_file_has_no_such_receipt() {
    let s = shop();
    add_archive(&s);
    let f = sales::find(&s.data, "T01-9001").unwrap();
    assert_eq!(f.location, Location::Archive("sales_2021.db".into()));
    assert_eq!((f.items.len(), f.refunds.len()), (1, 1));
}

#[test]
fn find_says_so_when_there_is_no_such_receipt() {
    let s = shop();
    add_archive(&s);
    assert!(matches!(sales::find(&s.data, "T09-0001"), Err(Error::ReceiptNotFound(n)) if n == "T09-0001"));
    assert!(matches!(sales::find(&s.data, "   "), Err(Error::Invalid(_))));
}

// ── backup ─────────────────────────────────────────────────────────────────────────────────

#[test]
fn backup_makes_checked_copies_of_every_database_that_exists() {
    let s = shop();
    let before = snapshot(&s.dir);
    let r = backup::backup(&s.data, None, 10).unwrap();

    let names: Vec<_> = r.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["checkout.db", "users.db", "config.db"], "products.db does not exist here, so it is skipped");
    assert_eq!(r.files[0].receipts, Some(6));
    assert!(r.files.iter().all(|f| f.bytes > 0));
    assert!(is_backup_dir_name(r.dir.file_name().unwrap().to_str().unwrap()));
    assert_eq!(r.dir.parent().unwrap(), s.dir.join("admin-backups"));

    let copy = Connection::open(r.dir.join("checkout.db")).unwrap();
    let n: i64 = copy.query_row("SELECT COUNT(*) FROM receipt_items", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 9);

    // The live files are exactly as they were; only the new backup folder was added.
    let after: Vec<_> = snapshot(&s.dir).into_iter().filter(|(p, _)| !p.starts_with("admin-backups")).collect();
    assert_eq!(before, after);
}

#[test]
fn backup_works_while_a_till_has_the_file_open() {
    let s = shop_with("WAL");
    let till = Connection::open(s.data.checkout_db()).unwrap();
    till.execute_batch("BEGIN IMMEDIATE;").unwrap();
    till.execute("INSERT INTO receipts (receipt_number, user_id, session_id, total) VALUES ('T01-0005',1,1,5)", []).unwrap();
    let r = backup::backup(&s.data, None, 10).unwrap();
    assert_eq!(r.files[0].receipts, Some(6));
    till.execute_batch("ROLLBACK;").unwrap();
}

#[test]
fn backup_can_go_to_another_folder() {
    let s = shop();
    let other = tmp_dir("usb");
    let r = backup::backup(&s.data, Some(&other), 10).unwrap();
    assert_eq!(r.dir.parent().unwrap(), other);
    assert!(!s.dir.join("admin-backups").exists());
    let _ = std::fs::remove_dir_all(&other);
}

#[test]
fn old_backups_are_pruned_but_only_the_tools_own_folders() {
    let s = shop();
    let root = s.dir.join("admin-backups");
    for d in ["backup_20200101_000000", "backup_20200102_000000", "backup_20200103_000000", "notes", "backup_old"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
        std::fs::write(root.join(d).join("keep.txt"), b"x").unwrap();
    }
    let r = backup::backup(&s.data, None, 2).unwrap();
    assert_eq!(r.pruned, ["backup_20200101_000000", "backup_20200102_000000"]);
    assert!(!root.join("backup_20200101_000000").exists());
    assert!(root.join("backup_20200103_000000").exists());
    assert!(r.dir.exists());
    assert!(root.join("notes/keep.txt").exists() && root.join("backup_old/keep.txt").exists(), "folders it did not make are left alone");
}

#[test]
fn a_failed_backup_leaves_nothing_behind_and_prunes_nothing() {
    let s = shop();
    let root = s.dir.join("admin-backups");
    std::fs::create_dir_all(root.join("backup_20200101_000000")).unwrap();
    std::fs::write(s.data.config_db(), b"garbage, not a database").unwrap();

    assert!(backup::backup(&s.data, None, 1).is_err());
    let left: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
    assert_eq!(left, ["backup_20200101_000000"], "no half-made backup, and the old one was not pruned");
}

#[test]
fn backup_needs_something_to_back_up_and_a_sensible_keep() {
    let dir = tmp_dir("none");
    let empty = DataDir::new(&dir);
    assert!(backup::backup(&empty, None, 10).is_err());
    assert!(backup::backup(&shop().data, None, 0).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backup_folder_names_are_recognised_strictly() {
    assert!(is_backup_dir_name("backup_20261201_093000"));
    assert!(!is_backup_dir_name("backup_20261201_09300"));
    assert!(!is_backup_dir_name("backup_2026120_1093000"));
    assert!(!is_backup_dir_name("backup_old"));
    assert!(!is_backup_dir_name("Backup_20261201_093000"));
}

// ── the signed-in session logs everything ──────────────────────────────────────────────────

#[test]
fn every_action_in_a_session_is_logged_and_an_unpaired_key_is_refused() {
    let s = shop();
    let key = KeyFile::generate("Tech Jay", None).unwrap();
    pair_key(&s.data, &key, "secret12").unwrap();
    let sk = key.unlock(None).unwrap();

    let stranger = KeyFile::generate("Stranger", None).unwrap().unlock(None).unwrap();
    assert!(matches!(Session::start(s.data.clone(), &stranger), Err(Error::NotPaired)));

    let me = Session::start(s.data.clone(), &sk).unwrap();
    me.status().unwrap();
    me.preview(24).unwrap();
    me.find("T01-0001").unwrap();
    assert!(me.find("T99-0001").is_err());
    me.backup(None, 10).unwrap();

    let log = me.log_entries(20).unwrap();
    let seq: Vec<(&str, bool)> = log.iter().rev().map(|e| (e.action.as_str(), e.ok)).collect();
    assert_eq!(
        seq,
        [("pair", true), ("sign-in", false), ("sign-in", true), ("status", true), ("preview", true), ("find", true), ("find", false), ("backup", true)]
    );
    let failed = log.iter().find(|e| e.action == "find" && !e.ok).unwrap();
    assert!(failed.detail.contains("T99-0001") && failed.detail.contains("failed"));
    assert_eq!(failed.key_label.as_deref(), Some("Tech Jay"));
    assert!(log.iter().any(|e| e.action == "backup" && e.detail.contains("3 files")));
}

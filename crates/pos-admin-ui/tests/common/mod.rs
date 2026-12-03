//! A fake shop shaped like the Python POS's data, shared by the window tests and the screenshot run.
#![allow(dead_code)]
use pos_admin_core::paths::DataDir;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

pub static COUNTER: AtomicU32 = AtomicU32::new(0);
pub const MANAGER_HASH: &str = "00112233445566778899aabbccddeeff:597d2945707c8cda22d7cbeb5bd74dc5ca5b73d364726a1c72980b7801c780b2"; // SECRET12

pub const SCHEMA: &str = "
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
";

pub struct Shop {
    pub dir: PathBuf,
    pub data: DataDir,
    pub key: PathBuf,
}
impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn receipt(con: &Connection, number: &str, at: &str, total: f64, session: i64, lines: &[(&str, i64, f64)]) -> i64 {
    con.execute(
        "INSERT INTO receipts (receipt_number, user_id, session_id, subtotal, total, created_at) VALUES (?1,2,?4,?3,?3,?2)",
        rusqlite::params![number, at, total, session],
    )
    .unwrap();
    let id = con.last_insert_rowid();
    for (name, qty, line) in lines {
        con.execute(
            "INSERT INTO receipt_items (receipt_id, barcode, product_name, quantity, unit_price, line_total) VALUES (?1,'1',?2,?3,?4,?4)",
            rusqlite::params![id, name, qty, line],
        )
        .unwrap();
    }
    id
}

/// A shop with an open session (id 2) and old receipts that can be archived. `open_session` false closes it.
pub fn shop(open_session: bool) -> Shop {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("pos-admin-gui-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = DataDir::new(&dir);

    let u = Connection::open(data.users_db()).unwrap();
    u.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, full_name TEXT NOT NULL, username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL, role TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, opened_by INTEGER, closed_by INTEGER,
            opened_at TEXT NOT NULL DEFAULT (datetime('now','localtime')), closed_at TEXT, total_sales REAL NOT NULL DEFAULT 0.0,
            status TEXT NOT NULL DEFAULT 'open', cashier_seq INTEGER, float_amount REAL, counted_cash REAL, counted_by INTEGER, counted_at TEXT);
         INSERT INTO users (full_name, username, password_hash, role) VALUES ('Boss','BOSS','x','manager'), ('Mary Cashier','MARY','x','cashier');
         INSERT INTO sessions (user_id, opened_at, closed_at, total_sales, status, cashier_seq, float_amount) VALUES (2,'2026-11-01 08:00:00','2026-11-01 17:00:00',80,'closed',1,100);",
    )
    .unwrap();
    u.execute("UPDATE users SET password_hash = ?1 WHERE username = 'BOSS'", [MANAGER_HASH]).unwrap();
    if open_session {
        u.execute("INSERT INTO sessions (user_id, opened_at, status, cashier_seq, float_amount) VALUES (2, datetime('now','localtime','-90 minutes'), 'open', 2, 100.0)", []).unwrap();
    }
    drop(u);

    let c = Connection::open(data.checkout_db()).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    receipt(&c, "T01-0001", "2022-03-05 10:00:00", 100.0, 1, &[("Rice 5lb", 2, 60.0), ("Milk", 1, 40.0)]);
    receipt(&c, "T01-0002", "2023-07-10 11:00:00", 200.0, 1, &[("Cooking oil", 1, 200.0)]);
    receipt(&c, "T01-0003", "2024-06-15 12:00:00", 300.0, 1, &[("TV", 1, 150.0), ("Cable", 2, 100.0), ("Plug", 1, 50.0)]);
    receipt(&c, "T01-0004", "2026-11-20 09:00:00", 50.0, 2, &[("Bread", 1, 50.0)]);
    receipt(&c, "T02-0001", "2022-05-01 14:00:00", 40.0, 1, &[("Soda", 1, 40.0)]);
    receipt(&c, "T02-0002", "2026-11-21 15:00:00", 60.0, 2, &[("Juice", 1, 60.0)]);
    drop(c);

    Connection::open(data.config_db())
        .unwrap()
        .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL); INSERT INTO settings VALUES ('cash_drawer_enabled','1');")
        .unwrap();
    let key = dir.join("stick.key");
    Shop { dir, data, key }
}


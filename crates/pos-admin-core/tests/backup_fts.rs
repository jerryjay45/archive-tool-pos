//! Regression: the real products.db has an FTS5 search table. Verifying a copy of it must not fail
//! (it did, when the copy was opened read-only: "unable to validate the inverted index ... readonly database").

use pos_admin_core::backup;
use pos_admin_core::paths::DataDir;
use rusqlite::Connection;

#[test]
fn a_products_file_with_the_search_index_backs_up_and_verifies() {
    let dir = std::env::temp_dir().join(format!("pos-admin-fts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let data = DataDir::new(&dir);
    let con = Connection::open(data.path().join("products.db")).unwrap();
    con.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).unwrap();
    // the same definition the POS uses (core/db_products.py)
    con.execute_batch(
        "CREATE TABLE products (id INTEGER PRIMARY KEY AUTOINCREMENT, barcode TEXT NOT NULL UNIQUE, name TEXT NOT NULL);
         CREATE VIRTUAL TABLE products_fts USING fts5(barcode, name, content='products', content_rowid='id', tokenize='trigram');
         CREATE TRIGGER products_fts_ai AFTER INSERT ON products BEGIN
             INSERT INTO products_fts(rowid, barcode, name) VALUES (new.id, new.barcode, new.name);
         END;",
    )
    .unwrap();
    for i in 0..200 {
        con.execute("INSERT INTO products (barcode, name) VALUES (?1, ?2)", rusqlite::params![format!("B{i:05}"), format!("COLA DIET {i}L")]).unwrap();
    }
    drop(con);

    let dest = dir.join("bk");
    let r = backup::backup(&data, Some(&dest), 3).unwrap_or_else(|e| panic!("backup failed: {e}"));
    assert_eq!(r.files.len(), 1);
    assert_eq!(r.files[0].name, "products.db");
    let _ = std::fs::remove_dir_all(&dir);
}

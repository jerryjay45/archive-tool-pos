//! Part 4 tests: open till sessions, the running-POS check, and closing a session the way the POS does.
//! The cash count rules are tested against the POS's own settings (cash_drawer_enabled, cash_drawer_count_enabled).

use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops::pair_key;
use pos_admin_core::paths::DataDir;
use pos_admin_core::procs::{parse_ps, parse_tasklist_csv, scan_proc_dir};
use pos_admin_core::session::Session;
use pos_admin_core::tills::{after_close, age_text, cash_settings, close_session, open_sessions, AfterClose, CashSettings, CloseOptions};
use pos_admin_core::Error;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

static COUNTER: AtomicU32 = AtomicU32::new(0);
/// Tests that look for POS processes (or start a fake one) take turns, because the process list is shared.
static PROCESSES: Mutex<()> = Mutex::new(());
fn serial() -> MutexGuard<'static, ()> {
    PROCESSES.lock().unwrap_or_else(|e| e.into_inner())
}

const MANAGER_HASH: &str = "00112233445566778899aabbccddeeff:597d2945707c8cda22d7cbeb5bd74dc5ca5b73d364726a1c72980b7801c780b2"; // SECRET12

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

/// Sessions: 1 closed (cashier Mary), 2 open (Mary, float 100, 90 minutes old, 3 receipts on T01 and T02),
/// 3 open (Joe, no float, 3 days old, 1 receipt), 4 closed (Joe).
fn shop(tracking: Option<&str>, count: Option<&str>) -> Shop {
    let dir = tmp_dir("p4");
    let data = DataDir::new(&dir);

    let u = Connection::open(data.users_db()).unwrap();
    u.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    u.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, full_name TEXT NOT NULL, username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL, role TEXT NOT NULL, is_active INTEGER NOT NULL DEFAULT 1);
         CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL REFERENCES users(id),
            opened_by INTEGER DEFAULT NULL, closed_by INTEGER DEFAULT NULL,
            opened_at TEXT NOT NULL DEFAULT (datetime('now','localtime')), closed_at TEXT DEFAULT NULL,
            total_sales REAL NOT NULL DEFAULT 0.0, status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','closed')),
            cashier_seq INTEGER DEFAULT NULL, float_amount REAL DEFAULT NULL,
            counted_cash REAL DEFAULT NULL, counted_by INTEGER DEFAULT NULL, counted_at TEXT DEFAULT NULL);
         INSERT INTO users (full_name, username, password_hash, role) VALUES ('Boss','BOSS','x','manager'), ('Mary Cashier','MARY','x','cashier'), ('Joe Cashier','JOE','x','cashier');
         INSERT INTO sessions (user_id, opened_at, closed_at, total_sales, status, cashier_seq, float_amount, counted_cash, counted_by, counted_at)
            VALUES (2, '2026-11-01 08:00:00', '2026-11-01 17:00:00', 80.0, 'closed', 1, 100.0, 180.0, 1, '2026-11-01 17:10:00');
         INSERT INTO sessions (user_id, opened_at, status, cashier_seq, float_amount) VALUES (2, datetime('now','localtime','-90 minutes'), 'open', 2, 100.0);
         INSERT INTO sessions (user_id, opened_at, status, cashier_seq, float_amount) VALUES (3, datetime('now','localtime','-3 days'), 'open', 1, NULL);
         INSERT INTO sessions (user_id, opened_at, closed_at, total_sales, status, cashier_seq) VALUES (3, '2026-10-01 08:00:00', '2026-10-01 16:00:00', 5.0, 'closed', 0);",
    )
    .unwrap();
    u.execute("UPDATE users SET password_hash = ?1 WHERE username = 'BOSS'", [MANAGER_HASH]).unwrap();
    drop(u);

    let c = Connection::open(data.checkout_db()).unwrap();
    c.execute_batch(
        "CREATE TABLE receipts (id INTEGER PRIMARY KEY AUTOINCREMENT, receipt_number TEXT NOT NULL UNIQUE, user_id INTEGER NOT NULL,
            session_id INTEGER NOT NULL, total REAL NOT NULL DEFAULT 0.0, status TEXT NOT NULL DEFAULT 'completed',
            created_at TEXT NOT NULL DEFAULT (datetime('now','localtime')));
         INSERT INTO receipts (receipt_number, user_id, session_id, total, status) VALUES
            ('T01-0001', 2, 1, 80.0, 'completed'),
            ('T01-0002', 2, 2, 30.0, 'completed'), ('T02-0001', 2, 2, 20.5, 'completed'), ('T01-0004', 2, 2, 99.0, 'voided'),
            ('T01-0003', 3, 3, 10.0, 'completed');",
    )
    .unwrap();
    drop(c);

    if tracking.is_some() || count.is_some() {
        let k = Connection::open(data.config_db()).unwrap();
        k.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
        if let Some(v) = tracking {
            k.execute("INSERT INTO settings VALUES ('cash_drawer_enabled', ?1)", [v]).unwrap();
        }
        if let Some(v) = count {
            k.execute("INSERT INTO settings VALUES ('cash_drawer_count_enabled', ?1)", [v]).unwrap();
        }
    }
    Shop { dir, data }
}

fn row(s: &Shop, id: i64) -> (String, Option<String>, f64, Option<i64>, Option<f64>, Option<f64>, Option<i64>) {
    Connection::open(s.data.users_db())
        .unwrap()
        .query_row(
            "SELECT status, closed_at, total_sales, closed_by, float_amount, counted_cash, counted_by FROM sessions WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .unwrap()
}

fn all_rows(s: &Shop) -> Vec<String> {
    let con = Connection::open(s.data.users_db()).unwrap();
    let mut stmt = con.prepare("SELECT id || '|' || user_id || '|' || opened_at || '|' || COALESCE(closed_at,'-') || '|' || total_sales || '|' || status || '|' || COALESCE(float_amount,'-') || '|' || COALESCE(counted_cash,'-') FROM sessions ORDER BY id").unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
}

// ── the cash count rules ───────────────────────────────────────────────────────────────────

#[test]
fn what_is_left_after_a_close_follows_the_shops_cash_settings() {
    let on = CashSettings::from_flags(true, true);
    let count_off = CashSettings::from_flags(true, false);
    let tracking_off = CashSettings::from_flags(false, true);
    assert_eq!(after_close(on, Some(100.0)), AfterClose::CountPending);
    assert_eq!(after_close(count_off, Some(100.0)), AfterClose::CountSwitchedOff);
    assert_eq!(after_close(tracking_off, None), AfterClose::NoCashFigures);
    assert_eq!(after_close(on, None), AfterClose::SessionNotTracked, "opened while tracking was off");
    assert_eq!(after_close(count_off, None), AfterClose::SessionNotTracked);
    // tracking was switched off after the session got its float: the POS asks for no count either
    assert_eq!(after_close(tracking_off, Some(100.0)), AfterClose::CountSwitchedOff);
    for a in [AfterClose::CountPending, AfterClose::CountSwitchedOff, AfterClose::NoCashFigures, AfterClose::SessionNotTracked] {
        assert!(!a.short().is_empty() && !a.advice().is_empty());
    }
}

#[test]
fn cash_settings_are_read_the_way_the_pos_reads_them() {
    let none = shop(None, None); // no config.db at all
    assert_eq!(cash_settings(&none.data), CashSettings { tracking: false, count_on: false });
    assert_eq!(cash_settings(&shop(Some("0"), None).data), CashSettings { tracking: false, count_on: false });
    assert_eq!(cash_settings(&shop(Some("1"), None).data), CashSettings { tracking: true, count_on: true }, "counting defaults to on");
    assert_eq!(cash_settings(&shop(Some("1"), Some("0")).data), CashSettings { tracking: true, count_on: false });
    assert_eq!(cash_settings(&shop(Some("0"), Some("1")).data), CashSettings { tracking: false, count_on: false }, "the count only matters while tracking is on");
    assert_eq!(cash_settings(&shop(Some("1"), Some("1")).data), CashSettings { tracking: true, count_on: true });
}

// ── listing ────────────────────────────────────────────────────────────────────────────────

#[test]
fn open_sessions_shows_who_how_long_what_sold_and_what_comes_after() {
    let s = shop(Some("1"), Some("1"));
    let list = open_sessions(&s.data).unwrap();
    assert_eq!(list.iter().map(|x| x.id).collect::<Vec<_>>(), [3, 2], "oldest first; closed sessions are not listed");

    let mary = &list[1];
    assert_eq!((mary.label.as_str(), mary.cashier.as_str(), mary.username.as_str()), ("C02-0002", "Mary Cashier", "MARY"));
    assert!((89..=91).contains(&mary.age_minutes), "age is {}", mary.age_minutes);
    assert_eq!((mary.receipts, mary.sales_total), (3, 50.5), "the voided receipt counts as a receipt but not as sales");
    assert_eq!(mary.terminals, ["T01", "T02"]);
    assert_eq!(mary.float_amount, Some(100.0));
    assert_eq!(mary.after_close, AfterClose::CountPending);

    let joe = &list[0];
    assert_eq!(joe.label, "C03-0001");
    assert!(joe.age_minutes >= 3 * 24 * 60 - 2);
    assert_eq!((joe.receipts, joe.sales_total, joe.float_amount), (1, 10.0, None));
    assert_eq!(joe.after_close, AfterClose::SessionNotTracked);
}

#[test]
fn listing_is_read_only_and_needs_no_sales_file() {
    let s = shop(None, None);
    let before = std::fs::read(s.data.users_db()).unwrap();
    std::fs::remove_file(s.data.checkout_db()).unwrap();
    let list = open_sessions(&s.data).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|x| x.receipts == 0 && x.terminals.is_empty()));
    assert_eq!(before.len(), std::fs::read(s.data.users_db()).unwrap().len());
}

#[test]
fn ages_read_naturally() {
    assert_eq!(age_text(5), "5 min");
    assert_eq!(age_text(90), "1h 30m");
    assert_eq!(age_text(26 * 60), "1d 2h");
}

// ── closing ────────────────────────────────────────────────────────────────────────────────

#[test]
fn closing_writes_what_the_pos_writes_and_nothing_else() {
    let _g = serial();
    let s = shop(Some("1"), Some("1"));
    let before = all_rows(&s);
    let checkout_before = std::fs::read(s.data.checkout_db()).unwrap();

    let done = close_session(&s.data, 2, &CloseOptions::default()).unwrap();
    assert_eq!(done.total_sales, 50.5);
    assert_eq!(done.after_close, AfterClose::CountPending);
    assert!(!done.forced);

    let (status, closed_at, total, closed_by, float, counted, counted_by) = row(&s, 2);
    assert_eq!(status, "closed");
    assert!(closed_at.is_some());
    assert_eq!(total, 50.5, "completed receipts only, like session_totals()");
    assert_eq!(closed_by, None, "the person is the stick, which is in the admin log");
    assert_eq!((float, counted, counted_by), (Some(100.0), None, None), "the float stays and no count is entered");

    // every other session row is exactly as it was
    let after = all_rows(&s);
    for i in [0, 2, 3] {
        assert_eq!(before[i], after[i]);
    }
    assert_eq!(checkout_before, std::fs::read(s.data.checkout_db()).unwrap(), "the sales file is never written");
}

#[test]
fn the_advice_after_a_close_matches_the_session_and_the_settings() {
    let _g = serial();
    let pending = shop(Some("1"), Some("1"));
    assert_eq!(close_session(&pending.data, 2, &CloseOptions::default()).unwrap().after_close, AfterClose::CountPending);
    assert_eq!(close_session(&pending.data, 3, &CloseOptions::default()).unwrap().after_close, AfterClose::SessionNotTracked);

    let off = shop(Some("1"), Some("0"));
    assert_eq!(close_session(&off.data, 2, &CloseOptions::default()).unwrap().after_close, AfterClose::CountSwitchedOff);

    let untracked = shop(Some("0"), None);
    assert_eq!(close_session(&untracked.data, 3, &CloseOptions::default()).unwrap().after_close, AfterClose::NoCashFigures);
}

#[test]
fn an_unknown_or_already_closed_session_is_refused_and_changes_nothing() {
    let _g = serial();
    let s = shop(None, None);
    let before = all_rows(&s);
    assert!(matches!(close_session(&s.data, 99, &CloseOptions::default()), Err(Error::SessionNotFound(99))));
    assert!(matches!(close_session(&s.data, 1, &CloseOptions::default()), Err(Error::SessionAlreadyClosed(1))));
    close_session(&s.data, 2, &CloseOptions::default()).unwrap();
    assert!(matches!(close_session(&s.data, 2, &CloseOptions::default()), Err(Error::SessionAlreadyClosed(2))), "closing twice");
    let after = all_rows(&s);
    assert_eq!(before[0], after[0]);
    assert_eq!(before[3], after[3]);
}

#[test]
fn a_till_holding_the_files_open_stops_a_close_and_force_gets_past_it() {
    let _g = serial();
    let s = shop(None, None);
    // a POS keeps its connections open, idle, between sales
    let pos = Connection::open(s.data.users_db()).unwrap();
    pos.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap();
    assert!(matches!(close_session(&s.data, 2, &CloseOptions::default()), Err(Error::DataFileInUse(f)) if f == "users.db"));
    assert_eq!(row(&s, 2).0, "open", "nothing changed");
    drop(pos);

    let sales = Connection::open(s.data.checkout_db()).unwrap();
    sales.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    sales.query_row("SELECT COUNT(*) FROM receipts", [], |r| r.get::<_, i64>(0)).unwrap();
    assert!(matches!(close_session(&s.data, 2, &CloseOptions::default()), Err(Error::DataFileInUse(f)) if f == "checkout.db"));

    let forced = close_session(&s.data, 2, &CloseOptions { force: true, ..Default::default() }).unwrap();
    assert!(forced.forced);
    assert_eq!(row(&s, 2).0, "closed");
}

#[cfg(target_os = "linux")]
fn fake_pos(dir: &std::path::Path, name: &str) -> std::process::Child {
    let src = ["/bin/sleep", "/usr/bin/sleep"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap();
    let exe = dir.join(name);
    std::fs::copy(src, &exe).unwrap();
    std::process::Command::new(&exe).arg("30").spawn().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn a_running_merchantpos_exe_stops_a_close() {
    let _g = serial();
    let s = shop(None, None);
    // a program with the same name as the Windows build, as seen when it runs under Wine
    let mut child = fake_pos(&s.dir, "MerchantPOS.exe");
    std::thread::sleep(std::time::Duration::from_millis(200));

    let err = close_session(&s.data, 2, &CloseOptions::default()).unwrap_err();
    assert!(matches!(&err, Error::PosRunning(who) if who.contains("MerchantPOS.exe") && who.contains(&child.id().to_string())), "{err}");
    assert_eq!(row(&s, 2).0, "open");

    let forced = close_session(&s.data, 2, &CloseOptions { force: true, ..Default::default() }).unwrap();
    assert!(forced.forced);
    child.kill().unwrap();
    child.wait().unwrap();
    close_session(&s.data, 3, &CloseOptions::default()).expect("with the POS gone it closes normally");
}

#[cfg(target_os = "linux")]
#[test]
fn extra_program_names_can_be_given() {
    let _g = serial();
    let s = shop(None, None);
    let mut child = fake_pos(&s.dir, "my-pos-build");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(close_session(&s.data, 2, &CloseOptions::default()).is_ok(), "not recognised by default");
    let opts = CloseOptions { extra_process_names: vec!["MY-POS-BUILD".into()], ..Default::default() };
    assert!(matches!(close_session(&s.data, 3, &opts), Err(Error::PosRunning(_))), "recognised when named, in any case");
    child.kill().unwrap();
    child.wait().unwrap();
}

// ── reading process lists ──────────────────────────────────────────────────────────────────

fn proc_entry(root: &std::path::Path, pid: &str, comm: &str, cmdline: &[&str]) {
    let d = root.join(pid);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("comm"), format!("{comm}\n")).unwrap();
    std::fs::write(d.join("cmdline"), cmdline.iter().map(|a| format!("{a}\0")).collect::<String>()).unwrap();
}

#[test]
fn the_process_folder_is_read_by_name_and_by_first_argument() {
    let root = tmp_dir("proc");
    proc_entry(&root, "100", "MerchantPOS.exe", &["/home/shaq/Projects/pos/POS-Second-time/dist/windows/MerchantPOS_Portable/MerchantPOS.exe"]);
    proc_entry(&root, "200", "wine64-preloader", &["Z:\\home\\shaq\\MerchantPOS_Portable\\merchantpos.EXE", "--x"]);
    proc_entry(&root, "300", "vim", &["vim", "/home/shaq/MerchantPOS.exe"]); // editing the file is not running it
    proc_entry(&root, "400", "MerchantPOS", &["MerchantPOS"]);
    proc_entry(&root, "500", "MerchantPOS.exe", &["MerchantPOS.exe"]); // this very program, skipped
    proc_entry(&root, "600", "bash", &["bash"]);
    std::fs::create_dir_all(root.join("self")).unwrap();

    let found = scan_proc_dir(&root, &[], 500);
    assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), [100, 200, 400]);
    assert_eq!(found[0].name, "MerchantPOS.exe");
    assert_eq!(scan_proc_dir(&root, &["vim".to_string()], 500).len(), 4);
    assert!(scan_proc_dir(&root.join("missing"), &[], 0).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn windows_tasklist_output_is_read_in_any_language() {
    let running = "\"MerchantPOS.exe\",\"12345\",\"Console\",\"1\",\"98,304 K\"\r\n\"MerchantPOS.exe\",\"6789\",\"Console\",\"1\",\"12,000 K\"\r\n";
    let found = parse_tasklist_csv(running, &[]);
    assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), [12345, 6789]);
    assert!(parse_tasklist_csv("INFO: No tasks are running which match the specified criteria.\r\n", &[]).is_empty());
    assert!(parse_tasklist_csv("INFORMATIE: Er zijn geen taken die voldoen aan de opgegeven criteria.\r\n", &[]).is_empty());
    assert!(parse_tasklist_csv("\"notepad.exe\",\"1\",\"Console\",\"1\",\"1 K\"\r\n", &[]).is_empty());
    assert_eq!(parse_tasklist_csv("\"Other.EXE\",\"7\",\"Console\",\"1\",\"1 K\"\r\n", &["other.exe".to_string()]).len(), 1);
}

#[test]
fn unix_ps_output_is_read() {
    let out = "    1 launchd\n  501 /Applications/MerchantPOS\n  777 MerchantPOS\n  800 zsh\n";
    let found = parse_ps(out, &[], 0);
    assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), [501, 777]);
    assert!(parse_ps(out, &[], 777).iter().all(|p| p.pid != 777));
}

// ── the signed-in session logs it ──────────────────────────────────────────────────────────

#[test]
fn listing_and_closing_are_logged_with_who_did_it_and_forced_closes_are_marked() {
    let _g = serial();
    let s = shop(Some("1"), Some("1"));
    // the manager's account for pairing
    let key = KeyFile::generate("Tech Jay", None).unwrap();
    pair_key(&s.data, &key, "secret12").unwrap();
    let me = Session::start(s.data.clone(), &key.unlock(None).unwrap()).unwrap();

    assert_eq!(me.sessions().unwrap().len(), 2);
    assert!(matches!(me.close_session(99, &CloseOptions::default()), Err(Error::SessionNotFound(99))));
    me.close_session(2, &CloseOptions::default()).unwrap();
    me.close_session(3, &CloseOptions { force: true, ..Default::default() }).unwrap();

    let log = me.log_entries(20).unwrap();
    let seq: Vec<(&str, bool)> = log.iter().rev().skip(2).map(|e| (e.action.as_str(), e.ok)).collect(); // after pair + sign-in
    assert_eq!(seq, [("sessions", true), ("close-session", false), ("close-session", true), ("close-session (forced)", true)]);
    let closed = log.iter().find(|e| e.action == "close-session" && e.ok).unwrap();
    assert!(closed.detail.contains("C02-0002") && closed.detail.contains("Mary Cashier") && closed.detail.contains("50.50") && closed.detail.contains("count pending"), "{}", closed.detail);
    assert_eq!(closed.key_label.as_deref(), Some("Tech Jay"));
    let failed = log.iter().find(|e| e.action == "close-session" && !e.ok).unwrap();
    assert!(failed.detail.contains("session 99") && failed.detail.contains("failed"));
}

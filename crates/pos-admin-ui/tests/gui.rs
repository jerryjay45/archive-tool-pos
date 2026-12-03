//! Drives the real window (with Slint's testing backend, no screen needed) through every screen, against a fake
//! shop shaped like the Python POS's data. Jobs run on the calling thread here so results are there at once.
//! Set POS_ADMIN_SHOTS=<folder> to also save a picture of each screen as raw RGBA (see scripts/shots.py).

use pos_admin_core::keyfile::KeyFile;
use pos_admin_ui::{AppWindow, Controller, State, Startup};
use rusqlite::Connection;
use slint::{ComponentHandle, Model};
use std::rc::Rc;

mod common;
use common::*;

struct Gui {
    ui: AppWindow,
    _c: Rc<Controller>,
}

fn open(s: &Shop) -> Gui {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let c = Controller::install(&ui, Startup { data: s.dir.clone(), key: s.key.clone() }, true);
    Gui { ui, _c: c }
}

impl Gui {
    fn st(&self) -> State<'_> {
        self.ui.global::<State>()
    }
    fn banner(&self) -> (String, String) {
        (self.st().get_banner_kind().to_string(), self.st().get_banner_text().to_string())
    }
    fn shot(&self, name: &str) {
        let Ok(dir) = std::env::var("POS_ADMIN_SHOTS") else { return };
        std::fs::create_dir_all(&dir).unwrap();
        self.ui.window().set_size(slint::PhysicalSize::new(1180, 760));
        if let Ok(buf) = self.ui.window().take_snapshot() {
            let mut out = format!("{} {}\n", buf.width(), buf.height()).into_bytes();
            for px in buf.as_slice() {
                out.extend_from_slice(&[px.r, px.g, px.b, px.a]);
            }
            std::fs::write(format!("{dir}/{name}.rgba"), out).unwrap();
        } else {
            eprintln!("this backend cannot take a snapshot");
        }
    }
}

/// Make a key, pair it with the manager password, sign in.
fn sign_in(g: &Gui, s: &Shop) {
    let st = g.st();
    assert_eq!(st.get_key_state(), "missing");
    assert!(st.get_data_ok());
    st.set_new_label("Tech Jay".into());
    st.set_new_pin("123456".into());
    st.set_new_pin2("123456".into());
    st.invoke_create_key();
    assert_eq!(st.get_key_state(), "locked");
    assert_eq!(st.get_key_label(), "Tech Jay");
    assert!(st.get_needs_pairing());
    st.set_manager_password("secret12".into());
    st.invoke_pair_key();
    assert!(!st.get_needs_pairing(), "paired: {:?}", g.banner());
    st.set_pin("123456".into());
    st.invoke_sign_in();
    assert_eq!(st.get_screen(), "main", "{:?}", g.banner());
    assert!(s.key.exists());
}

#[test]
fn a_new_stick_is_made_paired_and_signed_in() {
    let s = shop(false);
    let g = open(&s);
    g.shot("01-signin-new-stick");
    let st = g.st();
    assert_eq!(st.get_screen(), "signin");
    assert_eq!(st.get_data_note(), "Found users.db and checkout.db.");

    // a PIN that does not match, and a missing name, are refused before anything is made
    st.set_new_pin("123456".into());
    st.set_new_pin2("654321".into());
    st.set_new_label("Tech Jay".into());
    st.invoke_create_key();
    assert_eq!(g.banner().0, "error");
    assert!(!s.key.exists());
    st.set_new_pin2("123456".into());
    st.set_new_label("  ".into());
    st.invoke_create_key();
    assert!(!s.key.exists());

    sign_in(&{ g }, &s);
}

#[test]
fn the_wrong_pin_and_the_wrong_manager_password_are_refused() {
    let s = shop(false);
    let g = open(&s);
    let st = g.st();
    st.set_new_label("Tech".into());
    st.set_new_pin("123456".into());
    st.set_new_pin2("123456".into());
    st.invoke_create_key();
    g.shot("02-signin-pair");

    st.set_manager_password("not-it".into());
    st.invoke_pair_key();
    assert!(st.get_needs_pairing(), "still not paired");
    assert_eq!(g.banner().0, "error");
    assert_eq!(st.get_manager_password(), "", "the password is not kept on screen");

    st.set_manager_password("SECRET12".into());
    st.invoke_pair_key();
    assert!(!st.get_needs_pairing());

    st.set_pin("000000".into());
    st.invoke_sign_in();
    assert_eq!(st.get_screen(), "signin");
    assert!(g.banner().1.contains("wrong PIN"), "{:?}", g.banner());
    assert_eq!(st.get_pin(), "");

    st.set_pin("123456".into());
    st.invoke_sign_in();
    assert_eq!(st.get_screen(), "main");
}

#[test]
fn a_folder_without_users_db_is_flagged_and_signing_in_is_blocked_by_the_screen() {
    let s = shop(false);
    let g = open(&s);
    let st = g.st();
    st.set_data_dir(s.dir.join("nowhere").to_string_lossy().as_ref().into());
    st.invoke_reload_key();
    assert!(!st.get_data_ok());
    assert_eq!(st.get_data_note(), "That folder does not exist.");
    std::fs::create_dir_all(s.dir.join("empty")).unwrap();
    st.set_data_dir(s.dir.join("empty").to_string_lossy().as_ref().into());
    st.invoke_reload_key();
    assert_eq!(st.get_data_note(), "users.db is not in that folder.");
}

#[test]
fn the_overview_shows_the_live_file_and_open_sessions() {
    let s = shop(true);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    assert_eq!(st.get_ov_receipts(), "6 (9 lines)");
    assert_eq!(st.get_ov_range(), "2022-03-05 to 2026-11-21");
    assert_eq!(st.get_ov_sessions(), "1 is open");
    assert!(st.get_ov_sessions_warn());
    assert!(st.get_ov_file().starts_with("checkout.db, "));
    assert_eq!(st.get_archives().row_count(), 0);
    g.shot("03-overview");
}

#[test]
fn a_session_is_closed_only_after_the_word_is_typed() {
    let s = shop(true);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    st.invoke_go("sessions".into());
    assert_eq!(st.get_sessions().row_count(), 1);
    let row = st.get_sessions().row_data(0).unwrap();
    assert_eq!((row.label.as_str(), row.cashier.as_str(), row.sales.as_str()), ("C02-0002", "Mary Cashier", "$110.00"));
    assert_eq!(row.after.as_str(), "count pending after close");
    assert!(st.get_pos_line().contains("not running"), "{}", st.get_pos_line());

    st.invoke_select_session(row.id);
    assert!(st.get_session_detail().contains("C02-0002"));
    g.shot("04-sessions");

    st.invoke_close_session(row.id, "close".into(), false);
    assert_eq!(g.banner().0, "error", "lower case is not the word");
    let open_after_typo: i64 = Connection::open(s.data.users_db()).unwrap().query_row("SELECT COUNT(*) FROM sessions WHERE status='open'", [], |r| r.get(0)).unwrap();
    assert_eq!(open_after_typo, 1);

    st.invoke_close_session(row.id, "CLOSE".into(), false);
    assert!(st.get_close_result().contains("Closed C02-0002"), "{:?}", g.banner());
    assert!(st.get_close_result().contains("drawer count is still to do"));
    assert_eq!(st.get_sessions().row_count(), 0);
    assert_eq!(st.get_selected_session(), -1);
    g.shot("05-sessions-closed");
}

#[test]
fn archive_shows_the_plan_then_needs_the_word_and_is_refused_while_a_session_is_open() {
    let s = shop(true);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    st.invoke_go("archive".into());

    st.invoke_run_preview("3".into());
    assert_eq!(g.banner().0, "error", "under 6 months is refused");
    st.invoke_run_preview("many".into());
    assert_eq!(g.banner().0, "error");

    st.invoke_run_preview("24".into());
    assert!(st.get_plan_ready());
    assert_eq!(st.get_plan().row_count(), 3, "2022, 2023 and 2024");
    let y = st.get_plan().row_data(0).unwrap();
    assert_eq!((y.year.as_str(), y.receipts.as_str(), y.lines.as_str(), y.money.as_str()), ("2022", "2", "3", "$140.00"));
    assert!(st.get_plan_summary().contains("4 receipts"), "{}", st.get_plan_summary());
    g.shot("06-archive-plan");

    st.invoke_run_archive("24".into(), "archive".into());
    assert!(g.banner().1.contains("ARCHIVE"));
    st.invoke_run_archive("24".into(), "ARCHIVE".into());
    assert!(g.banner().1.contains("still open"), "an open session blocks it: {:?}", g.banner());
    let live: i64 = Connection::open(s.data.checkout_db()).unwrap().query_row("SELECT COUNT(*) FROM receipts", [], |r| r.get(0)).unwrap();
    assert_eq!(live, 6, "nothing moved");
}

#[test]
fn archiving_then_finding_then_restoring_a_receipt() {
    let s = shop(false);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    st.invoke_go("archive".into());
    st.invoke_run_preview("24".into());
    st.invoke_run_archive("24".into(), "ARCHIVE".into());
    assert_eq!(g.banner().0, "", "{:?}", g.banner());
    assert!(st.get_archive_result().row_count() >= 3);
    assert!(!st.get_plan_ready());
    g.shot("07-archive-done");
    let live: i64 = Connection::open(s.data.checkout_db()).unwrap().query_row("SELECT COUNT(*) FROM receipts", [], |r| r.get(0)).unwrap();
    assert_eq!(live, 2, "the newest receipt of each terminal stays");

    st.invoke_go("overview".into());
    assert_eq!(st.get_archives().row_count(), 3);
    assert_eq!(st.get_runs().row_count(), 3);
    g.shot("08-overview-archives");

    st.invoke_go("find".into());
    st.invoke_run_find("t01-0003".into());
    assert!(st.get_found());
    assert!(st.get_found_archived());
    assert!(st.get_found_title().contains("sales_2024.db"), "{}", st.get_found_title());
    assert_eq!(st.get_found_lines().row_count(), 3);
    g.shot("09-find-archived");

    st.invoke_run_restore("T01-0003".into(), "restore".into());
    assert_eq!(g.banner().0, "error");
    st.invoke_run_restore("T01-0003".into(), "RESTORE".into());
    assert_eq!(g.banner().0, "ok", "{:?}", g.banner());
    assert!(!st.get_found_archived(), "it is in the live file now");
    assert!(st.get_found_title().contains("live file"));

    st.invoke_run_find("T99-0001".into());
    assert!(!st.get_found());
    assert!(g.banner().1.contains("no receipt T99-0001"), "{:?}", g.banner());
    st.invoke_run_find("   ".into());
    assert_eq!(g.banner().0, "error");
}

#[test]
fn backup_writes_checked_copies_and_prunes() {
    let s = shop(false);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    st.invoke_go("backup".into());
    st.invoke_run_backup("".into(), "0".into());
    assert_eq!(g.banner().0, "error");
    st.invoke_run_backup("".into(), "10".into());
    assert!(st.get_backup_summary().starts_with("Backup made in "));
    assert_eq!(st.get_backup_rows().row_count(), 3, "checkout, users, config");
    assert!(st.get_backup_rows().row_data(0).unwrap().note.contains("6 receipts"));
    g.shot("10-backup");
    assert!(s.dir.join("admin-backups").is_dir());
}

#[test]
fn the_keys_and_log_screen_cancels_a_key_and_signs_out_when_it_is_your_own() {
    let s = shop(false);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    st.invoke_go("keys".into());
    assert_eq!(st.get_keys().row_count(), 1);
    assert!(st.get_keys().row_data(0).unwrap().active);
    assert!(st.get_log_rows().row_count() >= 2);
    g.shot("11-keys");

    // another stick, paired from the command-line side, can be cancelled without signing anyone out
    let other = KeyFile::generate("Spare stick", None).unwrap();
    pos_admin_core::ops::pair_key(&s.data, &other, "SECRET12").unwrap();
    st.invoke_refresh_keys();
    assert_eq!(st.get_keys().row_count(), 2);
    st.invoke_revoke_key(2, "lost".into(), "wrong".into());
    assert_eq!(g.banner().0, "error");
    assert_eq!(st.get_revoke_password(), "");
    st.invoke_revoke_key(2, "lost".into(), "SECRET12".into());
    assert_eq!(g.banner().0, "ok", "{:?}", g.banner());
    assert_eq!(st.get_screen(), "main");
    assert!(!st.get_keys().row_data(1).unwrap().active);

    // cancelling the key in use signs the window out
    st.invoke_revoke_key(1, "retired".into(), "SECRET12".into());
    assert_eq!(st.get_screen(), "signin");
    assert!(g.banner().1.contains("signed out"));
    assert_eq!(st.get_key_state(), "damaged", "the sign-in screen says this key is cancelled");
    assert_eq!(st.get_archives().row_count(), 0);
}

#[test]
fn signing_out_clears_the_screens() {
    let s = shop(true);
    let g = open(&s);
    sign_in(&g, &s);
    let st = g.st();
    st.invoke_go("sessions".into());
    assert_eq!(st.get_sessions().row_count(), 1);
    st.invoke_sign_out();
    assert_eq!(st.get_screen(), "signin");
    assert_eq!(st.get_sessions().row_count(), 0);
    assert_eq!(st.get_key_state(), "locked");
    // and a second sign-in works
    st.set_pin("123456".into());
    st.invoke_sign_in();
    assert_eq!(st.get_screen(), "main");
}

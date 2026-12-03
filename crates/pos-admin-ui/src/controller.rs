//! Connects the screens to `pos-admin-core`. Slow work (archive, backup, restore, listing) runs on a worker
//! thread with a "working" overlay; the window never freezes and never touches a database itself.

use crate::{view, AppWindow, State};
use pos_admin_core::admindb::AdminDb;
use pos_admin_core::keyfile::KeyFile;
use pos_admin_core::ops;
use pos_admin_core::paths::DataDir;
use pos_admin_core::procs;
use pos_admin_core::session::Session;
use pos_admin_core::tills::{CloseOptions, TillSession};
use pos_admin_core::{Error, Result};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub struct Startup {
    pub data: PathBuf,
    pub key: PathBuf,
}

#[derive(Default)]
struct Local {
    sessions: Vec<TillSession>,
    data: Option<DataDir>,
    own_key_id: Option<i64>,
}

pub struct Controller {
    ui: Weak<AppWindow>,
    session: Arc<Mutex<Option<Session>>>,
    local: RefCell<Local>,
    /// Run jobs on the calling thread (used by tests so results are there straight away).
    inline: bool,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<Controller>>> = const { RefCell::new(None) };
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn text_model(v: Vec<String>) -> ModelRc<SharedString> {
    model(v.into_iter().map(SharedString::from).collect())
}

fn parse_months(s: &str) -> std::result::Result<u32, String> {
    s.trim().parse::<u32>().map_err(|_| "Enter the number of months to keep, for example 24.".to_string())
}

impl Controller {
    /// Hook the controller up to the window and show the sign-in screen.
    pub fn install(ui: &AppWindow, startup: Startup, inline: bool) -> Rc<Controller> {
        let c = Rc::new(Controller {
            ui: ui.as_weak(),
            session: Arc::new(Mutex::new(None)),
            local: RefCell::new(Local::default()),
            inline,
        });
        CURRENT.with(|cur| *cur.borrow_mut() = Some(c.clone()));
        let s = ui.global::<State>();
        s.set_data_dir(startup.data.to_string_lossy().as_ref().into());
        s.set_key_path(startup.key.to_string_lossy().as_ref().into());

        macro_rules! on {
            ($setter:ident, |$c:ident $(, $a:ident : $t:ty)*| $body:expr) => {{
                let $c = c.clone();
                s.$setter(move |$($a: $t),*| $body);
            }};
        }
        on!(on_go, |c, page: SharedString| c.go(page.as_str()));
        on!(on_reload_key, |c| c.reload_key());
        on!(on_create_key, |c| c.create_key());
        on!(on_sign_in, |c| c.sign_in());
        on!(on_pair_key, |c| c.pair_key());
        on!(on_sign_out, |c| c.sign_out(None));
        on!(on_refresh_overview, |c| c.refresh_overview());
        on!(on_refresh_sessions, |c| c.refresh_sessions());
        on!(on_select_session, |c, id: i32| c.select_session(id));
        on!(on_close_session, |c, id: i32, typed: SharedString, force: bool| c.close_session(id, typed.as_str(), force));
        on!(on_run_preview, |c, keep: SharedString| c.run_preview(keep.as_str()));
        on!(on_run_archive, |c, keep: SharedString, typed: SharedString| c.run_archive(keep.as_str(), typed.as_str()));
        on!(on_run_find, |c, number: SharedString| c.run_find(number.as_str()));
        on!(on_run_restore, |c, number: SharedString, typed: SharedString| c.run_restore(number.as_str(), typed.as_str()));
        on!(on_run_backup, |c, dest: SharedString, keep: SharedString| c.run_backup(dest.as_str(), keep.as_str()));
        on!(on_refresh_keys, |c| c.refresh_keys());
        on!(on_revoke_key, |c, id: i32, reason: SharedString, password: SharedString| c.revoke_key(id, reason.as_str(), password.as_str()));
        c.reload_key();
        c
    }

    fn current() -> Option<Rc<Controller>> {
        CURRENT.with(|c| c.borrow().clone())
    }

    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("the window is gone")
    }

    // ── small helpers ───────────────────────────────────────────────────────────────────────

    fn banner(&self, kind: &str, text: &str) {
        let ui = self.ui();
        let s = ui.global::<State>();
        s.set_banner_kind(kind.into());
        s.set_banner_text(text.into());
    }

    fn clear_banner(&self) {
        self.banner("", "");
    }

    fn fail(&self, e: &Error) {
        self.banner("error", &format!("{e}."));
    }

    fn data_dir(&self) -> DataDir {
        if let Some(d) = self.local.borrow().data.clone() {
            return d;
        }
        DataDir::new(self.ui().global::<State>().get_data_dir().as_str().trim())
    }

    /// Run `work` with the signed-in session on a worker thread, then `done` on the window's thread.
    fn job<T, W, D>(&self, busy: &str, work: W, done: D)
    where
        T: Send + 'static,
        W: FnOnce(&Session) -> Result<T> + Send + 'static,
        D: FnOnce(&Rc<Controller>, &AppWindow, Result<T>) + Send + 'static,
    {
        {
            let ui = self.ui();
            let s = ui.global::<State>();
            s.set_busy_text(busy.into());
            s.set_busy(true);
        }
        let session = self.session.clone();
        let run = move || {
            let result = match session.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                Some(sess) => work(sess),
                None => Err(Error::Invalid("you are not signed in".into())),
            };
            let finish = move || {
                if let Some(c) = Controller::current() {
                    let ui = c.ui();
                    ui.global::<State>().set_busy(false);
                    done(&c, &ui, result);
                }
            };
            finish
        };
        if self.inline {
            run()();
        } else {
            std::thread::spawn(move || {
                let finish = run();
                let _ = slint::invoke_from_event_loop(finish);
            });
        }
    }

    // ── sign-in ─────────────────────────────────────────────────────────────────────────────

    pub fn reload_key(&self) {
        let ui = self.ui();
        let s = ui.global::<State>();
        let data = DataDir::new(s.get_data_dir().as_str().trim());
        let data_ok = data.path().is_dir() && data.users_db().exists();
        s.set_data_ok(data_ok);
        s.set_data_note(
            if data_ok {
                if data.checkout_db().exists() { "Found users.db and checkout.db." } else { "Found users.db (there is no checkout.db yet)." }
            } else if data.path().is_dir() {
                "users.db is not in that folder."
            } else {
                "That folder does not exist."
            }
            .into(),
        );
        s.set_needs_pairing(false);
        s.set_key_note("".into());
        s.set_key_label("".into());

        let path = PathBuf::from(s.get_key_path().as_str());
        if !path.exists() {
            s.set_key_state("missing".into());
            return;
        }
        match KeyFile::load(&path) {
            Err(e) => {
                s.set_key_state("damaged".into());
                s.set_key_note(format!("{e}. Use another stick, or move this file away to make a new key.").into());
            }
            Ok(key) => {
                s.set_key_label(key.label.clone().into());
                s.set_key_state(if key.is_locked() { "locked" } else { "plain" }.into());
                if !data_ok {
                    return;
                }
                let known = if data.admin_db().exists() {
                    AdminDb::open(&data).and_then(|a| a.find_by_public(&key.public_hex())).ok().flatten()
                } else {
                    None
                };
                match known {
                    None => {
                        s.set_needs_pairing(true);
                        s.set_key_note("This stick is not paired with this shop yet. A manager has to approve it once with their password.".into());
                    }
                    Some(k) if !k.is_active() => {
                        s.set_key_state("damaged".into());
                        s.set_key_note("This key was cancelled for this shop and cannot sign in. Pair a new stick instead.".into());
                    }
                    Some(_) => {}
                }
            }
        }
    }

    fn create_key(&self) {
        let ui = self.ui();
        let s = ui.global::<State>();
        let label = s.get_new_label().to_string();
        let (pin, pin2) = (s.get_new_pin().to_string(), s.get_new_pin2().to_string());
        if label.trim().is_empty() {
            return self.banner("error", "Give the stick a name first.");
        }
        if pin != pin2 {
            return self.banner("error", "The two PINs are different. No key was made.");
        }
        let made = KeyFile::generate(&label, Some(&pin)).and_then(|k| k.save_new(&PathBuf::from(s.get_key_path().as_str())));
        match made {
            Ok(()) => {
                s.set_new_pin("".into());
                s.set_new_pin2("".into());
                let weak = !pin.is_empty() && pin.chars().count() < 6;
                self.banner(
                    if weak { "warn" } else { "ok" },
                    if weak {
                        "Key made. A PIN under 6 characters is easy to guess if the key file is ever copied."
                    } else if pin.is_empty() {
                        "Key made, without a PIN. Anyone holding the key file can sign in to every shop it is paired with."
                    } else {
                        "Key made and locked with your PIN. If you forget the PIN, make a new key and pair it again."
                    },
                );
                self.reload_key();
            }
            Err(e) => self.fail(&e),
        }
    }

    fn pair_key(&self) {
        let ui = self.ui();
        let s = ui.global::<State>();
        let password = s.get_manager_password().to_string();
        if password.trim().is_empty() {
            return self.banner("error", "Ask a manager to type their password.");
        }
        let data = DataDir::new(s.get_data_dir().as_str().trim());
        let paired = KeyFile::load(&PathBuf::from(s.get_key_path().as_str())).and_then(|k| ops::pair_key(&data, &k, &password));
        s.set_manager_password("".into());
        match paired {
            Ok(_) => {
                self.banner("ok", "Paired. You can sign in now.");
                self.reload_key();
            }
            Err(e) => self.fail(&e),
        }
    }

    fn sign_in(&self) {
        let ui = self.ui();
        let s = ui.global::<State>();
        let data = DataDir::new(s.get_data_dir().as_str().trim());
        let pin = s.get_pin().to_string();
        let started = KeyFile::load(&PathBuf::from(s.get_key_path().as_str()))
            .and_then(|k| k.unlock(Some(&pin)))
            .and_then(|sk| Session::start(data.clone(), &sk));
        s.set_pin("".into());
        match started {
            Ok(session) => {
                let who = session.who().clone();
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(session);
                *self.local.borrow_mut() = Local { sessions: vec![], data: Some(data), own_key_id: Some(who.key_id) };
                s.set_signed_in_as(who.label.into());
                s.set_screen("main".into());
                s.set_page("overview".into());
                self.clear_banner();
                self.refresh_overview();
            }
            Err(e) => self.fail(&e),
        }
    }

    /// `why` is shown on the sign-in screen (for example after the key in use was cancelled).
    fn sign_out(&self, why: Option<&str>) {
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.local.borrow_mut() = Local::default();
        let ui = self.ui();
        let s = ui.global::<State>();
        s.set_screen("signin".into());
        s.set_page("overview".into());
        // nothing from the last sign-in stays on screen
        s.set_sessions(model(vec![]));
        s.set_archives(model(vec![]));
        s.set_runs(model(vec![]));
        s.set_plan(model(vec![]));
        s.set_plan_summary("".into());
        s.set_plan_ready(false);
        s.set_archive_result(text_model(vec![]));
        s.set_found(false);
        s.set_backup_rows(model(vec![]));
        s.set_backup_summary("".into());
        s.set_keys(model(vec![]));
        s.set_log_rows(model(vec![]));
        s.set_selected_session(-1);
        s.set_revoke_id(-1);
        s.set_close_result("".into());
        self.clear_banner();
        if let Some(w) = why {
            self.banner("warn", w);
        }
        self.reload_key();
    }

    // ── navigation ──────────────────────────────────────────────────────────────────────────

    fn go(&self, page: &str) {
        let ui = self.ui();
        let s = ui.global::<State>();
        s.set_page(page.into());
        self.clear_banner();
        match page {
            "overview" => self.refresh_overview(),
            "sessions" => self.refresh_sessions(),
            "keys" => self.refresh_keys(),
            _ => {}
        }
    }

    // ── overview ────────────────────────────────────────────────────────────────────────────

    fn refresh_overview(&self) {
        self.job(
            "Reading the sales file...",
            |s| s.status(),
            |c, ui, r| match r {
                Ok(st) => {
                    let s = ui.global::<State>();
                    let name = st.checkout_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    s.set_ov_file(format!("{name}, {}", view::size_text(st.checkout_bytes)).into());
                    s.set_ov_receipts(format!("{} ({} lines)", view::count(st.receipts), view::count(st.items)).into());
                    s.set_ov_range(view::range_text(st.first.as_deref(), st.last.as_deref()).into());
                    s.set_ov_sessions(view::open_sessions_text(st.open_sessions).into());
                    s.set_ov_sessions_warn(st.open_sessions > 0);
                    s.set_archives(model(view::archive_rows(&st)));
                    s.set_runs(model(view::run_rows(&st)));
                }
                Err(e) => c.fail(&e),
            },
        );
    }

    // ── till sessions ───────────────────────────────────────────────────────────────────────

    fn refresh_sessions(&self) {
        self.job(
            "Looking at the till sessions...",
            |s| Ok((s.sessions()?, procs::find_pos(&[]).unwrap_or_default())),
            |c, ui, r| match r {
                Ok((list, running)) => {
                    let s = ui.global::<State>();
                    s.set_pos_running(!running.is_empty());
                    s.set_pos_line(view::pos_line(&running).into());
                    s.set_sessions(model(view::session_rows(&list)));
                    let keep = list.iter().any(|x| x.id as i32 == s.get_selected_session());
                    c.local.borrow_mut().sessions = list;
                    if keep {
                        c.select_session(s.get_selected_session());
                    } else {
                        s.set_selected_session(-1);
                    }
                }
                Err(e) => c.fail(&e),
            },
        );
    }

    fn select_session(&self, id: i32) {
        let ui = self.ui();
        let s = ui.global::<State>();
        let local = self.local.borrow();
        let Some(found) = local.sessions.iter().find(|x| x.id as i32 == id) else { return };
        if s.get_selected_session() != id {
            s.set_close_confirm("".into());
            s.set_close_force(false);
            s.set_close_result("".into());
        }
        s.set_selected_session(id);
        s.set_session_detail(view::session_detail(found).into());
    }

    fn close_session(&self, id: i32, typed: &str, force: bool) {
        let word = if force { "FORCE" } else { "CLOSE" };
        if typed != word {
            return self.banner("error", &format!("Type {word} exactly as shown to confirm."));
        }
        self.clear_banner();
        let opts = CloseOptions { force, extra_process_names: vec![] };
        self.job(
            "Closing the session...",
            move |s| s.close_session(id as i64, &opts),
            |c, ui, r| {
                let s = ui.global::<State>();
                s.set_close_confirm("".into());
                match r {
                    Ok(done) => {
                        s.set_close_force(false);
                        s.set_close_result(view::closed_text(&done).into());
                        s.set_selected_session(-1);
                        c.refresh_sessions();
                    }
                    Err(e) => c.fail(&e),
                }
            },
        );
    }

    // ── archive ─────────────────────────────────────────────────────────────────────────────

    fn run_preview(&self, keep: &str) {
        let months = match parse_months(keep) {
            Ok(m) => m,
            Err(msg) => return self.banner("error", &msg),
        };
        self.clear_banner();
        self.job(
            "Working out what would move...",
            move |s| s.preview(months),
            |c, ui, r| {
                let s = ui.global::<State>();
                s.set_archive_result(text_model(vec![]));
                s.set_archive_confirm("".into());
                match r {
                    Ok(p) => {
                        s.set_plan(model(view::year_rows(&p)));
                        s.set_plan_summary(view::plan_summary(&p).into());
                        s.set_plan_ready(p.total_receipts > 0);
                    }
                    Err(e) => {
                        s.set_plan(model(vec![]));
                        s.set_plan_summary("".into());
                        s.set_plan_ready(false);
                        c.fail(&e);
                    }
                }
            },
        );
    }

    fn run_archive(&self, keep: &str, typed: &str) {
        let months = match parse_months(keep) {
            Ok(m) => m,
            Err(msg) => return self.banner("error", &msg),
        };
        if typed != "ARCHIVE" {
            return self.banner("error", "Type ARCHIVE exactly as shown to confirm.");
        }
        self.clear_banner();
        self.job(
            "Archiving. This can take a few minutes; please do not close the window...",
            move |s| s.archive(months),
            |c, ui, r| {
                let s = ui.global::<State>();
                s.set_archive_confirm("".into());
                match r {
                    Ok(done) => {
                        s.set_archive_result(text_model(view::archive_lines(&done)));
                        s.set_plan(model(vec![]));
                        s.set_plan_summary("".into());
                        s.set_plan_ready(false);
                    }
                    Err(e) => c.fail(&e),
                }
            },
        );
    }

    // ── find / restore ──────────────────────────────────────────────────────────────────────

    fn run_find(&self, number: &str) {
        let number = number.trim().to_string();
        if number.is_empty() {
            return self.banner("error", "Type a receipt number, for example T01-0042.");
        }
        self.clear_banner();
        self.job(
            "Looking for the receipt...",
            move |s| s.find(&number),
            |c, ui, r| {
                let s = ui.global::<State>();
                s.set_restore_confirm("".into());
                match r {
                    Ok(f) => {
                        let v = view::found_view(&f);
                        s.set_found(true);
                        s.set_found_title(v.title.into());
                        s.set_found_meta(v.meta.into());
                        s.set_found_lines(model(v.lines));
                        s.set_found_refunds(text_model(v.refunds));
                        s.set_found_archived(v.archived);
                    }
                    Err(e) => {
                        s.set_found(false);
                        c.fail(&e);
                    }
                }
            },
        );
    }

    fn run_restore(&self, number: &str, typed: &str) {
        if typed != "RESTORE" {
            return self.banner("error", "Type RESTORE exactly as shown to confirm.");
        }
        self.clear_banner();
        let number = number.trim().to_string();
        let again = number.clone();
        self.job(
            "Bringing the receipt back...",
            move |s| s.restore(&number),
            move |c, ui, r| {
                ui.global::<State>().set_restore_confirm("".into());
                match r {
                    Ok(done) => {
                        c.run_find(&again);
                        c.banner("ok", &view::restored_text(&done));
                    }
                    Err(e) => c.fail(&e),
                }
            },
        );
    }

    // ── backup ──────────────────────────────────────────────────────────────────────────────

    fn run_backup(&self, dest: &str, keep: &str) {
        let keep: usize = match keep.trim().parse() {
            Ok(n) if n >= 1 => n,
            _ => return self.banner("error", "Enter how many backups to keep (1 or more)."),
        };
        let dest = dest.trim();
        let dest = if dest.is_empty() { None } else { Some(PathBuf::from(dest)) };
        self.clear_banner();
        self.job(
            "Backing up the database files...",
            move |s| s.backup(dest.as_deref(), keep),
            |c, ui, r| {
                let s = ui.global::<State>();
                match r {
                    Ok(b) => {
                        s.set_backup_summary(view::backup_summary(&b).into());
                        s.set_backup_rows(model(view::backup_rows(&b)));
                    }
                    Err(e) => {
                        s.set_backup_summary("".into());
                        s.set_backup_rows(model(vec![]));
                        c.fail(&e);
                    }
                }
            },
        );
    }

    // ── keys and log ────────────────────────────────────────────────────────────────────────

    fn refresh_keys(&self) {
        self.job(
            "Reading the keys and the log...",
            |s| Ok((s.list_keys()?, s.log_entries(150)?)),
            |c, ui, r| match r {
                Ok((keys, log)) => {
                    let s = ui.global::<State>();
                    s.set_keys(model(view::key_rows(&keys)));
                    s.set_log_rows(model(view::log_rows(&log)));
                }
                Err(e) => c.fail(&e),
            },
        );
    }

    fn revoke_key(&self, id: i32, reason: &str, password: &str) {
        if password.trim().is_empty() {
            return self.banner("error", "Ask a manager to type their password.");
        }
        let reason = if reason.trim().is_empty() { "cancelled".to_string() } else { reason.trim().to_string() };
        let (data, own) = (self.data_dir(), self.local.borrow().own_key_id);
        let password = password.to_string();
        self.clear_banner();
        self.job(
            "Cancelling the key...",
            move |_s| ops::revoke_key(&data, id as i64, &reason, &password),
            move |c, ui, r| {
                let s = ui.global::<State>();
                s.set_revoke_password("".into());
                match r {
                    Ok(k) => {
                        s.set_revoke_id(-1);
                        s.set_revoke_reason("".into());
                        if own == Some(k.id) {
                            c.sign_out(Some("The key you were using was cancelled, so you have been signed out."));
                        } else {
                            c.banner("ok", &format!("Key #{} ({}) was cancelled. It can no longer sign in to this shop.", k.id, k.label));
                            c.refresh_keys();
                        }
                    }
                    Err(e) => c.fail(&e),
                }
            },
        );
    }
}

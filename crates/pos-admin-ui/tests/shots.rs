//! Draws each screen with Slint's software renderer (no display needed) so the layout can be looked at.
//! Run:  POS_ADMIN_SHOTS=/tmp/shots cargo test -p pos-admin-ui --test shots   then   python3 scripts/shots.py /tmp/shots
//! Without POS_ADMIN_SHOTS it does nothing.

mod common;
use common::*;
use pos_admin_ui::{AppWindow, Controller, Startup, State};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::rc::Rc;

struct Soft(Rc<MinimalSoftwareWindow>);
impl Platform for Soft {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn snap(win: &MinimalSoftwareWindow, dir: &str, name: &str) {
    let (w, h) = (1180u32, 760u32);
    win.set_size(PhysicalSize::new(w, h));
    slint::platform::update_timers_and_animations();
    let mut buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
    win.request_redraw();
    let mut drew = false;
    win.draw_if_needed(|r| {
        r.render(&mut buf, w as usize);
        drew = true;
    });
    assert!(drew, "nothing was drawn for {name}");
    let mut out = format!("{w} {h}\n").into_bytes();
    for p in &buf {
        out.extend_from_slice(&[p.r, p.g, p.b]);
    }
    std::fs::write(format!("{dir}/{name}.rgb"), out).unwrap();
}

#[test]
fn every_screen() {
    let Ok(dir) = std::env::var("POS_ADMIN_SHOTS") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Soft(win.clone()))).unwrap();

    let s = shop(true);
    let ui = AppWindow::new().unwrap();
    let _c = Controller::install(&ui, Startup { data: s.dir.clone(), key: s.key.clone() }, true);
    let st = ui.global::<State>();
    snap(&win, &dir, "01-signin-new-stick");

    st.set_new_label("Tech Jay".into());
    st.set_new_pin("123456".into());
    st.set_new_pin2("123456".into());
    st.invoke_create_key();
    snap(&win, &dir, "02-signin-pair");
    st.set_manager_password("SECRET12".into());
    st.invoke_pair_key();
    snap(&win, &dir, "03-signin-ready");
    st.set_pin("123456".into());
    st.invoke_sign_in();
    snap(&win, &dir, "04-overview");

    st.invoke_go("sessions".into());
    st.invoke_select_session(slint::Model::row_data(&st.get_sessions(), 0).unwrap().id);
    snap(&win, &dir, "05-sessions-selected");
    st.set_close_force(true);
    st.set_close_confirm("FOR".into());
    snap(&win, &dir, "06-sessions-force");
    st.set_close_force(false);
    st.invoke_close_session(st.get_selected_session(), "CLOSE".into(), false);
    snap(&win, &dir, "07-sessions-closed");

    st.invoke_go("archive".into());
    st.invoke_run_preview("24".into());
    snap(&win, &dir, "08-archive-plan");
    st.set_archive_confirm("ARCHIVE".into());
    st.invoke_run_archive("24".into(), "ARCHIVE".into());
    snap(&win, &dir, "09-archive-done");

    st.invoke_go("overview".into());
    snap(&win, &dir, "10-overview-archives");
    st.invoke_go("find".into());
    st.set_find_number("T01-0003".into());
    st.invoke_run_find("T01-0003".into());
    snap(&win, &dir, "11-find-archived");
    st.invoke_go("backup".into());
    st.invoke_run_backup("".into(), "10".into());
    snap(&win, &dir, "12-backup");
    st.invoke_go("keys".into());
    st.set_revoke_id(1);
    snap(&win, &dir, "13-keys");
    st.invoke_go("sessions".into());
    st.invoke_run_find("T99".into());
    snap(&win, &dir, "14-sessions-empty-error");
}

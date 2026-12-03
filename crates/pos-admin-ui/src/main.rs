// On Windows the program opens as a window only, without a black console behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use pos_admin_core::paths::DataDir;
use pos_admin_ui::{AppWindow, Controller, Startup};
use slint::ComponentHandle;
use std::path::PathBuf;

fn main() {
    // --data DIR and --key FILE work as on the command line; without them the same defaults apply.
    let mut data = DataDir::default_location().path().to_path_buf();
    let mut key = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("pos-admin.key")))
        .unwrap_or_else(|| PathBuf::from("pos-admin.key"));
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--data" => data = args.next().map(PathBuf::from).unwrap_or(data),
            "--key" => key = args.next().map(PathBuf::from).unwrap_or(key),
            "--help" | "-h" => {
                println!("pos-admin-gui [--data DIR] [--key FILE]\nThe window version of pos-admin. Defaults are the same as the command line's.");
                return;
            }
            other => eprintln!("ignoring unknown option {other}"),
        }
    }
    let ui = AppWindow::new().expect("could not open the window");
    let _controller = Controller::install(&ui, Startup { data, key }, false);
    ui.run().expect("the window stopped unexpectedly");
}

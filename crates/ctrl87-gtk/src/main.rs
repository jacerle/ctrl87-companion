//! `ctrl87-flasher`: GTK 4 / libadwaita frontend for `ctrl87-core`.

mod assets_view;
mod logic;
mod setup_dialog;
mod window;
mod worker;

use gtk4::glib;
use libadwaita::prelude::*;

/// Application ID (matches the Flatpak manifest and desktop entry).
pub const APP_ID: &str = "io.github.jacerle.Ctrl87Flasher";

fn main() -> glib::ExitCode {
    let app = libadwaita::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        window::build(app).present();
    });
    app.run()
}

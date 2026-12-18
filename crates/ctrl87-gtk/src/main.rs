//! `ctrl87-flasher`: GTK 4 / libadwaita frontend for `ctrl87-core`.

mod assets_view;
mod config_view;
mod firmware_info_dialog;
mod logic;
mod per_key_dialog;
mod setup_dialog;
mod window;
mod worker;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk4::{gio, glib, graphene, gsk};
use libadwaita as adw;
use libadwaita::prelude::*;

/// Application ID (matches the Flatpak manifest and desktop entry).
pub const APP_ID: &str = "io.github.jacerle.Ctrl87Flasher";

const APP_CSS: &str = "\
row.status-disconnected {
    background-color: alpha(@error_bg_color, 0.14);
}
label.diag-pill {
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 999px;
    background-color: alpha(currentColor, 0.10);
}
";

fn load_css(css_error: &Rc<Cell<bool>>) {
    let provider = gtk4::CssProvider::new();
    let flag = Rc::clone(css_error);
    provider.connect_parsing_error(move |_, section, err| {
        eprintln!("GTK CSS error at {section}: {err}");
        flag.set(true);
    });
    provider.load_from_string(APP_CSS);
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(&display, &provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

fn capture_window_png(win: &adw::ApplicationWindow, path: &Path) -> Result<(), String> {
    let paintable = gtk4::WidgetPaintable::new(Some(win));
    let w = win.width().max(1);
    let h = win.height().max(1);
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = snapshot.to_node().ok_or_else(|| String::from("window produced an empty render node"))?;
    let renderer = gsk::CairoRenderer::new();
    renderer.realize(None::<&gtk4::gdk::Surface>).map_err(|e| format!("realize CairoRenderer: {e}"))?;
    #[allow(clippy::cast_precision_loss)]
    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let texture = renderer.render_texture(&node, Some(&bounds));
    let res = texture.save_to_png(path).map_err(|e| format!("save {}: {e}", path.display()));
    renderer.unrealize();
    res
}

fn schedule_screenshots(
    app: &adw::Application,
    win: &adw::ApplicationWindow,
    out_dir: PathBuf,
    css_error: Rc<Cell<bool>>,
    failed: Rc<Cell<bool>>,
) {
    let style = adw::StyleManager::default();
    style.set_color_scheme(adw::ColorScheme::ForceLight);

    let app_c = app.clone();
    let win_c = win.clone();
    glib::timeout_add_local_once(Duration::from_millis(500), move || {
        if css_error.get() {
            failed.set(true);
            app_c.quit();
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            eprintln!("screenshot mkdir failed: {e}");
            failed.set(true);
            app_c.quit();
            return;
        }
        let page_prefix = std::env::var("CTRL87_SCREENSHOT_PAGE")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| String::from("keyboard"));
        let light_path = out_dir.join(format!("{page_prefix}-light.png"));
        if let Err(e) = capture_window_png(&win_c, &light_path) {
            eprintln!("light screenshot failed: {e}");
            failed.set(true);
            app_c.quit();
            return;
        }
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);

        let app_d = app_c.clone();
        let win_d = win_c.clone();
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            let dark_path = out_dir.join(format!("{page_prefix}-dark.png"));
            if let Err(e) = capture_window_png(&win_d, &dark_path) {
                eprintln!("dark screenshot failed: {e}");
                failed.set(true);
            }
            app_d.quit();
        });
    });
}

fn main() -> glib::ExitCode {
    let screenshot_dir = std::env::var_os("CTRL87_SCREENSHOT_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let flags =
        if screenshot_dir.is_some() { gio::ApplicationFlags::NON_UNIQUE } else { gio::ApplicationFlags::empty() };

    let css_error = Rc::new(Cell::new(false));
    let screenshot_failed = Rc::new(Cell::new(false));

    let app = adw::Application::builder().application_id(APP_ID).flags(flags).build();
    let css_startup = Rc::clone(&css_error);
    app.connect_startup(move |_| load_css(&css_startup));

    let css_activate = Rc::clone(&css_error);
    let failed_activate = Rc::clone(&screenshot_failed);
    app.connect_activate(move |app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        let win = window::build(app);
        win.present();
        if let Some(dir) = screenshot_dir.clone() {
            schedule_screenshots(app, &win, dir, Rc::clone(&css_activate), Rc::clone(&failed_activate));
        }
    });

    let code = app.run();
    if screenshot_failed.get() { glib::ExitCode::FAILURE } else { code }
}

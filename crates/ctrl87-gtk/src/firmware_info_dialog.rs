//! **Firmware & Diagnostics Info** dialog showing connected keyboard build details and compile-time `diag-*` flags.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use ctrl87_core::Error;
use ctrl87_core::config::FirmwareInfo;
use ctrl87_core::device::DeviceState;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::FirmwareInfoDisplay;
use crate::worker::{self, UiEvent};

/// Controller for the Firmware Info `adw::Dialog` (Issue #9).
pub struct FirmwareInfoDialog {
    dialog: adw::Dialog,
    tx: Sender<UiEvent>,
    loading: Cell<bool>,
    stack: gtk4::Stack,
    status_page: adw::StatusPage,
    refresh_btn: gtk4::Button,
    version_row: adw::ActionRow,
    stack_row: adw::ActionRow,
    usb_row: adw::ActionRow,
    crash_pill: gtk4::Label,
    logs_pill: gtk4::Label,
    console_pill: gtk4::Label,
    diag_note_row: adw::ActionRow,
    crash_row: adw::ActionRow,
    logs_row: adw::ActionRow,
    console_row: adw::ActionRow,
}

fn make_pill() -> gtk4::Label {
    gtk4::Label::builder().valign(gtk4::Align::Center).css_classes(["caption", "diag-pill"]).build()
}

fn set_pill(label: &gtk4::Label, enabled: bool) {
    label.remove_css_class("accent");
    label.remove_css_class("dim-label");
    if enabled {
        label.set_label("Enabled");
        label.add_css_class("accent");
    } else {
        label.set_label("Stripped");
        label.add_css_class("dim-label");
    }
}

impl FirmwareInfoDialog {
    /// Creates and presents the Firmware Info dialog for the current `device_state`.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn present(
        parent: &adw::ApplicationWindow,
        tx: Sender<UiEvent>,
        device_state: Option<&DeviceState>,
    ) -> Rc<Self> {
        let refresh_btn =
            gtk4::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Refresh firmware info").build();

        let header = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Firmware Info", "")).build();
        header.pack_start(&refresh_btn);

        let status_page = adw::StatusPage::builder()
            .icon_name("input-keyboard-symbolic")
            .title("Reading Firmware Info…")
            .description("Querying the connected CTRL87 console.")
            .build();

        // --- Build group ---
        let version_row = adw::ActionRow::builder()
            .title("Version")
            .subtitle("—")
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        let stack_row = adw::ActionRow::builder().title("Stack Free").subtitle("—").css_classes(["property"]).build();
        let usb_row = adw::ActionRow::builder().title("USB State").subtitle("—").css_classes(["property"]).build();

        let build_group = adw::PreferencesGroup::builder().title("Build").build();
        build_group.add(&version_row);
        build_group.add(&stack_row);
        build_group.add(&usb_row);

        // --- Compiled Diagnostics group ---
        let crash_pill = make_pill();
        let logs_pill = make_pill();
        let console_pill = make_pill();

        let crash_row = adw::ActionRow::builder().title("Crash Command &amp; Dump").subtitle("diag-crash").build();
        crash_row.add_suffix(&crash_pill);

        let logs_row = adw::ActionRow::builder().title("Boot &amp; Status Logs").subtitle("diag-logs").build();
        logs_row.add_suffix(&logs_pill);

        let console_row = adw::ActionRow::builder().title("Bring-up Console").subtitle("diag-console").build();
        console_row.add_suffix(&console_pill);

        let diag_note_row = adw::ActionRow::builder()
            .title("Diagnostics")
            .subtitle("Not reported by this firmware version")
            .visible(false)
            .build();

        let diag_group = adw::PreferencesGroup::builder()
            .title("Compiled Diagnostics")
            .description("Compile-time diagnostic features included in this firmware image.")
            .build();
        diag_group.add(&crash_row);
        diag_group.add(&logs_row);
        diag_group.add(&console_row);
        diag_group.add(&diag_note_row);

        let prefs_page = adw::PreferencesPage::new();
        prefs_page.add(&build_group);
        prefs_page.add(&diag_group);

        let stack = gtk4::Stack::new();
        stack.add_named(&status_page, Some("status"));
        stack.add_named(&prefs_page, Some("content"));

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header);
        toolbar_view.set_content(Some(&stack));

        let dialog = adw::Dialog::builder()
            .title("Firmware Info")
            .content_width(440)
            .content_height(460)
            .child(&toolbar_view)
            .build();

        let this = Rc::new(Self {
            dialog,
            tx,
            loading: Cell::new(false),
            stack,
            status_page,
            refresh_btn,
            version_row,
            stack_row,
            usb_row,
            crash_pill,
            logs_pill,
            console_pill,
            diag_note_row,
            crash_row,
            logs_row,
            console_row,
        });

        let weak = Rc::downgrade(&this);
        this.refresh_btn.connect_clicked(move |_| {
            if let Some(dlg) = weak.upgrade() {
                dlg.request_refresh();
            }
        });

        match device_state {
            Some(DeviceState::Ctrl87 { .. } | DeviceState::Ctrl87Dongle { .. }) => this.request_refresh(),
            Some(DeviceState::InLoader) => {
                this.show_status(
                    "dialog-warning-symbolic",
                    "Keyboard in Loader Mode",
                    "Leave the ROM loader from the Keyboard tab to inspect running firmware info.",
                );
            }
            Some(DeviceState::Vendor { version }) => {
                this.show_status(
                    "input-keyboard-symbolic",
                    "Vendor Firmware Running",
                    &format!(
                        "Connected keyboard is running vendor firmware {version} (no Ctrl87 diagnostics console)."
                    ),
                );
            }
            _ => {
                this.show_status(
                    "input-keyboard-symbolic",
                    "Keyboard Not Connected",
                    "Connect a CTRL87 keyboard running Ctrl87 firmware to inspect build and diagnostics info.",
                );
            }
        }

        this.dialog.present(Some(parent));
        this
    }

    /// Connects a callback invoked when the dialog closes.
    pub fn connect_closed(&self, f: impl Fn() + 'static) {
        self.dialog.connect_closed(move |_| f());
    }

    /// Updates the dialog with the result of `config::read_firmware_info()`.
    pub fn on_info_loaded(&self, result: &Result<FirmwareInfo, Error>) {
        self.loading.set(false);
        self.refresh_btn.set_sensitive(true);
        match result {
            Ok(info) => {
                let disp = FirmwareInfoDisplay::from_info(info);
                self.version_row.set_subtitle(&glib::markup_escape_text(&disp.version));
                self.stack_row.set_subtitle(&glib::markup_escape_text(&disp.stack_text));
                self.usb_row.set_subtitle(&glib::markup_escape_text(&disp.usb_state));
                if let Some((crash, logs, console)) = disp.diag_flags {
                    self.crash_row.set_visible(true);
                    self.logs_row.set_visible(true);
                    self.console_row.set_visible(true);
                    self.diag_note_row.set_visible(false);
                    set_pill(&self.crash_pill, crash);
                    set_pill(&self.logs_pill, logs);
                    set_pill(&self.console_pill, console);
                } else {
                    self.crash_row.set_visible(false);
                    self.logs_row.set_visible(false);
                    self.console_row.set_visible(false);
                    self.diag_note_row.set_visible(true);
                }
                self.stack.set_visible_child_name("content");
            }
            Err(e) => {
                self.show_status("dialog-warning-symbolic", "Unable to Read Firmware Info", &e.to_string());
            }
        }
    }

    fn request_refresh(&self) {
        if self.loading.get() {
            return;
        }
        self.loading.set(true);
        self.refresh_btn.set_sensitive(false);
        self.show_status("input-keyboard-symbolic", "Reading Firmware Info…", "Querying the connected CTRL87 console.");
        worker::spawn_read_firmware_info(self.tx.clone());
    }

    fn show_status(&self, icon: &str, title: &str, desc: &str) {
        self.status_page.set_icon_name(Some(icon));
        self.status_page.set_title(title);
        self.status_page.set_description(Some(desc));
        self.stack.set_visible_child_name("status");
    }
}

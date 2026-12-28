//! Main `AdwApplicationWindow` with Configuration, Backup & Flash, and Asset Manager views.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ctrl87_core::api::CancelToken;
use ctrl87_core::device::DeviceState;
use ctrl87_core::flashmap::FLASH_SIZE;
use ctrl87_core::releases::Release;
use ctrl87_core::{Error, abin, udev};
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::assets_view::{AssetManager, AssetManagerCallbacks};
use crate::config_view::ConfigView;
use crate::firmware_info_dialog::FirmwareInfoDialog;
use crate::logic::{BannerAction, StatusBannerDisplay};
use crate::per_key_dialog::PerKeyDialog;
use crate::worker::{self, UiEvent, WriteTarget};

/// Settle delay after a USB connect event so Linux CDC-ACM and udev ACLs finish initializing.
const HOTPLUG_CONNECT_SETTLE: Duration = Duration::from_millis(350);
const HOTPLUG_DISCONNECT_SETTLE: Duration = Duration::from_millis(100);

/// Shared UI state held on the GTK main thread.
struct UiState {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    tx: Sender<UiEvent>,
    busy: Cell<bool>,
    cancel: RefCell<Option<CancelToken>>,
    hotplug_gen: Cell<u64>,
    // Header & global status banner
    refresh_btn: gtk4::Button,
    status_banner: adw::Banner,
    banner_action: Cell<BannerAction>,
    // Progress bar at bottom
    progress_revealer: gtk4::Revealer,
    progress_label: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    cancel_btn: gtk4::Button,
    // Backup & Flash tab
    releases: RefCell<Vec<Release>>,
    release_model: gtk4::StringList,
    release_combo: adw::ComboRow,
    flash_release_btn: gtk4::Button,
    // Device state & auxiliary dialogs
    last_device_state: RefCell<Option<DeviceState>>,
    active_fw_info: RefCell<Option<Rc<FirmwareInfoDialog>>>,
    active_per_key: RefCell<Option<Rc<PerKeyDialog>>>,
    // Configuration tab
    config_view: Rc<ConfigView>,
    // Asset Manager tab
    asset_manager: RefCell<Option<Rc<AssetManager>>>,
}

impl UiState {
    fn toast(&self, msg: &str) {
        self.toast_overlay.add_toast(adw::Toast::new(msg));
    }

    fn set_busy(&self, busy: bool, initial_label: Option<&str>, cancel: Option<CancelToken>) {
        self.busy.set(busy);
        *self.cancel.borrow_mut() = cancel;
        self.refresh_btn.set_sensitive(!busy);
        self.progress_revealer.set_reveal_child(busy);
        self.cancel_btn.set_visible(self.cancel.borrow().is_some());
        if let Some(label) = initial_label {
            self.progress_label.set_label(label);
            self.progress_bar.set_fraction(0.0);
        }
        self.config_view.set_global_busy(busy);
        if let Some(mgr) = self.asset_manager.borrow().as_ref() {
            mgr.sync_busy();
        }
    }

    fn set_banner(&self, display: &StatusBannerDisplay) {
        self.status_banner.set_title(&display.title);
        self.status_banner.set_button_label((!display.button_label.is_empty()).then_some(display.button_label));
        self.banner_action.set(display.action);
        self.status_banner.set_revealed(display.revealed);
    }

    fn show_usb_permission_banner(&self) {
        self.set_banner(&StatusBannerDisplay::usb_permission());
    }

    fn trigger_detect(&self) {
        if self.busy.get() {
            return;
        }
        self.config_view.set_loading();
        worker::spawn_detect(self.tx.clone());
    }

    fn show_error(&self, err: &Error) {
        if matches!(err, Error::UsbPermission(_)) {
            self.show_usb_permission_banner();
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Operation Failed")
            .body(err.to_string())
            .default_response("ok")
            .close_response("ok")
            .build();
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }
}

/// Builds the main application window and connects all actions.
#[allow(clippy::too_many_lines)]
pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let (tx, rx) = mpsc::channel::<UiEvent>();

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Ctrl87 Companion")
        .default_width(880)
        .default_height(700)
        .build();

    let stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder().policy(adw::ViewSwitcherPolicy::Wide).build();

    let refresh_btn = gtk4::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text("Refresh keyboard connection and settings")
        .build();

    let info_menu = gio::Menu::new();
    info_menu.append(Some("Firmware & Diagnostics…"), Some("win.firmware-info"));
    info_menu.append(Some("About Ctrl87 Companion"), Some("win.about"));
    let info_btn = gtk4::MenuButton::builder()
        .icon_name("help-about-symbolic")
        .tooltip_text("Information")
        .menu_model(&info_menu)
        .build();

    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    header.pack_end(&info_btn);
    header.pack_end(&refresh_btn);

    let status_banner = adw::Banner::builder().revealed(false).build();

    let toast_overlay = adw::ToastOverlay::new();

    // --- Configuration page (default landing page) ---
    let toast_overlay_cfg = toast_overlay.clone();
    let config_view =
        ConfigView::new(&window, tx.clone(), Rc::new(move |msg| toast_overlay_cfg.add_toast(adw::Toast::new(msg))));
    stack.add_titled_with_icon(
        &config_view.root,
        Some("configuration"),
        "Configuration",
        "preferences-system-symbolic",
    );

    // --- Backup & Flash page ---
    let backup_btn = gtk4::Button::builder().label("Save Backup…").valign(gtk4::Align::Center).build();
    let backup_row = adw::ActionRow::builder()
        .title("Full 1 MiB Flash Backup")
        .subtitle("Reads the entire flash twice, compares both reads, and writes a .sha256 sidecar")
        .build();
    backup_row.add_suffix(&backup_btn);
    let backup_group = adw::PreferencesGroup::builder()
        .title("Backup")
        .description("Flash backups contain your BLE pairing keys and vendor firmware. Keep them private.")
        .build();
    backup_group.add(&backup_row);

    let release_model = gtk4::StringList::new(&["Click 'Check Releases' to load"]);
    let release_combo = adw::ComboRow::builder().title("GitHub Release").model(&release_model).build();
    let check_releases_btn = gtk4::Button::builder().label("Check Releases").valign(gtk4::Align::Center).build();
    let flash_release_btn = gtk4::Button::builder()
        .label("Flash Release…")
        .css_classes(["suggested-action"])
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    let rel_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    rel_actions.append(&check_releases_btn);
    rel_actions.append(&flash_release_btn);
    let rel_action_row = adw::ActionRow::builder()
        .title("Download and Flash from GitHub")
        .subtitle("Fetches from jacerle/Ctrl87, verifies SHA-256 and ABIN header before touching the keyboard")
        .build();
    rel_action_row.add_suffix(&rel_actions);

    let flash_local_btn = gtk4::Button::builder().label("Choose ABIN File…").valign(gtk4::Align::Center).build();
    let flash_local_row = adw::ActionRow::builder()
        .title("Flash Local ABIN Image")
        .subtitle("Writes into bank A while keeping RMK keymap storage and the Bank B Asset Partition intact")
        .build();
    flash_local_row.add_suffix(&flash_local_btn);

    let bank_a_group = adw::PreferencesGroup::builder()
        .title("Ctrl87 Firmware (Bank A)")
        .description("Every write first saves a full 1 MiB backup, shows the sector plan for confirmation, writes only differing sectors, and verifies read-back.")
        .build();
    bank_a_group.add(&release_combo);
    bank_a_group.add(&rel_action_row);
    bank_a_group.add(&flash_local_row);

    let install_vendor_btn = gtk4::Button::builder().label("Choose 0113.bin…").valign(gtk4::Align::Center).build();
    let install_vendor_row = adw::ActionRow::builder()
        .title("Install Vendor Firmware in Bank B")
        .subtitle(
            "Warning: overwrites any Bank B Asset Partition (0x78000–0xED000). Modern Ctrl87 firmware reads \
             Lighting Tables, Key Labels, and Display Slots from the Asset Partition, not vendor 1.13.",
        )
        .build();
    install_vendor_row.add_suffix(&install_vendor_btn);

    let restore_btn = gtk4::Button::builder().label("Choose Backup…").valign(gtk4::Align::Center).build();
    let restore_row = adw::ActionRow::builder()
        .title("Restore 1 MiB Flash Backup")
        .subtitle("Restores everything except the boot area (0x0–0x2000), which is never written")
        .build();
    restore_row.add_suffix(&restore_btn);

    let other_writes_group = adw::PreferencesGroup::builder().title("Bank B and Restore").build();
    other_writes_group.add(&install_vendor_row);
    other_writes_group.add(&restore_row);

    let flash_page = adw::PreferencesPage::new();
    flash_page.add(&backup_group);
    flash_page.add(&bank_a_group);
    flash_page.add(&other_writes_group);
    stack.add_titled_with_icon(&flash_page, Some("flash"), "Backup & Flash", "system-software-install-symbolic");

    // --- Bottom progress bar ---
    let progress_label = gtk4::Label::builder().halign(gtk4::Align::Start).hexpand(true).build();
    let cancel_btn = gtk4::Button::builder().label("Cancel").css_classes(["destructive-action"]).build();
    let progress_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    progress_top.append(&progress_label);
    progress_top.append(&cancel_btn);
    let progress_bar = gtk4::ProgressBar::builder().hexpand(true).build();

    let progress_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .margin_top(8)
        .margin_bottom(10)
        .margin_start(16)
        .margin_end(16)
        .build();
    progress_box.append(&progress_top);
    progress_box.append(&progress_bar);
    let progress_revealer = gtk4::Revealer::builder().child(&progress_box).reveal_child(false).build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.add_top_bar(&status_banner);
    toolbar.set_content(Some(&stack));
    toolbar.add_bottom_bar(&progress_revealer);

    toast_overlay.set_child(Some(&toolbar));
    window.set_content(Some(&toast_overlay));

    let state = Rc::new(UiState {
        window: window.clone(),
        toast_overlay,
        tx,
        busy: Cell::new(false),
        cancel: RefCell::new(None),
        hotplug_gen: Cell::new(0),
        refresh_btn: refresh_btn.clone(),
        status_banner: status_banner.clone(),
        banner_action: Cell::new(BannerAction::None),
        progress_revealer,
        progress_label,
        progress_bar,
        cancel_btn: cancel_btn.clone(),
        releases: RefCell::new(Vec::new()),
        release_model,
        release_combo,
        flash_release_btn: flash_release_btn.clone(),
        last_device_state: RefCell::new(None),
        active_fw_info: RefCell::new(None),
        active_per_key: RefCell::new(None),
        config_view,
        asset_manager: RefCell::new(None),
    });

    // --- Standalone Asset Manager page ---
    let st_busy = Rc::clone(&state);
    let st_err = Rc::clone(&state);
    let st_toast = Rc::clone(&state);
    let st_flash = Rc::clone(&state);
    let st_slots = Rc::clone(&state);
    let asset_mgr = AssetManager::new(
        window.clone(),
        AssetManagerCallbacks {
            is_busy: Rc::new(move || st_busy.busy.get()),
            show_error: Rc::new(move |e| st_err.show_error(e)),
            toast: Rc::new(move |m| st_toast.toast(m)),
            flash_bank_b: Rc::new(move |pack| pick_backup_and_write(&st_flash, WriteTarget::AssetPartition(pack))),
            on_slots_changed: Rc::new(move |names| st_slots.config_view.set_library_slot_names(names)),
        },
    );
    stack.add_titled_with_icon(&asset_mgr.root, Some("assets"), "Asset Manager", "image-x-generic-symbolic");
    *state.asset_manager.borrow_mut() = Some(asset_mgr);

    // Select initial page and attach ViewSwitcher only after all pages are added so switcher buttons
    // initialize cleanly on the first frame.
    let initial_page = std::env::var("CTRL87_SCREENSHOT_PAGE")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| String::from("configuration"));
    stack.set_visible_child_name(&initial_page);
    switcher.set_stack(Some(&stack));
    GtkWindowExt::set_focus(&window, None::<&gtk4::Widget>);

    // --- Wire signals ---
    connect_signals(
        &state,
        &refresh_btn,
        &status_banner,
        &backup_btn,
        &check_releases_btn,
        &flash_release_btn,
        &flash_local_btn,
        &install_vendor_btn,
        &restore_btn,
        &cancel_btn,
    );

    // Poll worker events on the GTK main loop.
    let state_poll = Rc::clone(&state);
    glib::timeout_add_local(Duration::from_millis(33), move || {
        while let Ok(ev) = rx.try_recv() {
            handle_event(&state_poll, ev);
        }
        glib::ControlFlow::Continue
    });

    // Initial device detection and OS USB hotplug watcher on startup.
    worker::spawn_detect(state.tx.clone());
    worker::spawn_hotplug_watcher(state.tx.clone());

    window
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn connect_signals(
    state: &Rc<UiState>,
    refresh_btn: &gtk4::Button,
    status_banner: &adw::Banner,
    backup_btn: &gtk4::Button,
    check_releases_btn: &gtk4::Button,
    flash_release_btn: &gtk4::Button,
    flash_local_btn: &gtk4::Button,
    install_vendor_btn: &gtk4::Button,
    restore_btn: &gtk4::Button,
    cancel_btn: &gtk4::Button,
) {
    let st = Rc::clone(state);
    refresh_btn.connect_clicked(move |_| {
        st.trigger_detect();
    });

    let st = Rc::clone(state);
    status_banner.connect_button_clicked(move |_| match st.banner_action.get() {
        BannerAction::None => {}
        BannerAction::Retry => st.trigger_detect(),
        BannerAction::LeaveLoader => {
            if !st.busy.get() {
                st.set_busy(true, Some("Leaving ROM loader…"), None);
                worker::spawn_leave_loader(st.tx.clone());
            }
        }
        BannerAction::CopyUdevCommand => {
            st.window.clipboard().set_text(&udev::install_command());
            st.toast("Copied udev install command to clipboard");
        }
    });

    // Window actions for the top-right Information menu (Issue #9)
    let fw_info_action = gio::SimpleAction::new("firmware-info", None);
    let st = Rc::clone(state);
    fw_info_action.connect_activate(move |_, _| {
        if st.active_fw_info.borrow().is_some() {
            return;
        }
        let dev = st.last_device_state.borrow().clone();
        let dlg = FirmwareInfoDialog::present(&st.window, st.tx.clone(), dev.as_ref());
        let st_close = Rc::clone(&st);
        dlg.connect_closed(move || {
            *st_close.active_fw_info.borrow_mut() = None;
        });
        *st.active_fw_info.borrow_mut() = Some(dlg);
    });
    state.window.add_action(&fw_info_action);

    let about_action = gio::SimpleAction::new("about", None);
    let st = Rc::clone(state);
    about_action.connect_activate(move |_, _| {
        let about = adw::AboutDialog::builder()
            .application_name("Ctrl87 Companion")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .website("https://github.com/jacerle/ctrl87-companion")
            .comments("Configure, manage Asset Libraries for, and flash the Focus Lab CTRL87 keyboard.")
            .license_type(gtk4::License::MitX11)
            .build();
        about.present(Some(&st.window));
    });
    state.window.add_action(&about_action);

    // Per-Key Static Colours editor (Issue #5)
    let st = Rc::clone(state);
    state.config_view.connect_open_per_key(move || {
        if st.busy.get() || st.active_per_key.borrow().is_some() {
            return;
        }
        let st_toast = Rc::clone(&st);
        let dlg = PerKeyDialog::present(&st.window, st.tx.clone(), Rc::new(move |msg| st_toast.toast(msg)));
        let st_close = Rc::clone(&st);
        dlg.connect_closed(move || {
            *st_close.active_per_key.borrow_mut() = None;
        });
        *st.active_per_key.borrow_mut() = Some(dlg);
    });

    let st = Rc::clone(state);
    cancel_btn.connect_clicked(move |_| {
        if let Some(tok) = st.cancel.borrow().as_ref() {
            tok.cancel();
            st.progress_label.set_label("Cancelling at next safe point…");
        }
    });

    let st = Rc::clone(state);
    backup_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let dialog = gtk4::FileDialog::builder().title("Choose Folder for 1 MiB Flash Backup").build();
        let st2 = Rc::clone(&st);
        dialog.select_folder(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(dir) = file.path()
            {
                let path = dir.join(default_backup_name());
                let cancel = CancelToken::new();
                st2.set_busy(true, Some("Starting backup…"), Some(cancel.clone()));
                worker::spawn_dump(st2.tx.clone(), path, cancel);
            }
        });
    });

    let st = Rc::clone(state);
    check_releases_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        st.set_busy(true, Some("Checking GitHub releases…"), None);
        worker::spawn_list_releases(st.tx.clone());
    });

    let st = Rc::clone(state);
    flash_release_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let idx = st.release_combo.selected() as usize;
        let Some(rel) = st.releases.borrow().get(idx).cloned() else {
            return;
        };
        pick_backup_and_write(&st, WriteTarget::BankARelease(Box::new(rel)));
    });

    let st = Rc::clone(state);
    flash_local_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let dialog = gtk4::FileDialog::builder().title("Choose Ctrl87 ABIN Firmware").build();
        let st2 = Rc::clone(&st);
        dialog.open(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                match read_and_check_abin(&path) {
                    Ok(bytes) => pick_backup_and_write(&st2, WriteTarget::BankA(bytes)),
                    Err(e) => st2.show_error(&e),
                }
            }
        });
    });

    let st = Rc::clone(state);
    install_vendor_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let dialog = gtk4::FileDialog::builder().title("Choose Vendor Firmware (0113.bin)").build();
        let st2 = Rc::clone(&st);
        dialog.open(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                match read_and_check_abin(&path) {
                    Ok(bytes) => pick_backup_and_write(&st2, WriteTarget::VendorBankB(bytes)),
                    Err(e) => st2.show_error(&e),
                }
            }
        });
    });

    let st = Rc::clone(state);
    restore_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let dialog = gtk4::FileDialog::builder().title("Choose 1 MiB Flash Backup to Restore").build();
        let st2 = Rc::clone(&st);
        dialog.open(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                match std::fs::read(&path) {
                    Ok(bytes) if bytes.len() == FLASH_SIZE as usize => {
                        pick_backup_and_write(&st2, WriteTarget::Restore(bytes));
                    }
                    Ok(bytes) => st2.show_error(&Error::FlashSize { len: bytes.len(), expected: FLASH_SIZE }),
                    Err(source) => {
                        st2.show_error(&Error::Io { context: format!("reading {}", path.display()), source });
                    }
                }
            }
        });
    });
}

fn pick_backup_and_write(state: &Rc<UiState>, target: WriteTarget) {
    let prompt = adw::AlertDialog::builder()
        .heading("Save a Flash Backup First?")
        .body(
            "You can save a verified 1 MiB flash backup (and .sha256 checksum) to a folder before writing, or skip \
             if you already have a recent backup.",
        )
        .build();
    prompt.add_responses(&[
        ("cancel", "Cancel"),
        ("skip", "Flash Without Backup"),
        ("backup", "Choose Backup Folder…"),
    ]);
    prompt.set_response_appearance("backup", adw::ResponseAppearance::Suggested);
    prompt.set_default_response(Some("backup"));
    prompt.set_close_response("cancel");

    let st = Rc::clone(state);
    prompt.choose(&state.window, gio::Cancellable::NONE, move |resp| match resp.as_str() {
        "backup" => {
            let dialog = gtk4::FileDialog::builder().title("Choose Folder for Pre-Write Flash Backup").build();
            let st2 = Rc::clone(&st);
            let target2 = target.clone();
            dialog.select_folder(Some(&st.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    let backup_path = dir.join(default_backup_name());
                    let cancel = CancelToken::new();
                    st2.set_busy(true, Some("Backing up flash before writing…"), Some(cancel.clone()));
                    worker::spawn_write(st2.tx.clone(), target2.clone(), Some(backup_path), cancel);
                }
            });
        }
        "skip" => {
            let cancel = CancelToken::new();
            st.set_busy(true, Some("Reading flash before writing…"), Some(cancel.clone()));
            worker::spawn_write(st.tx.clone(), target.clone(), None, cancel);
        }
        _ => {}
    });
}

#[allow(clippy::too_many_lines)]
fn handle_event(state: &Rc<UiState>, ev: UiEvent) {
    match ev {
        UiEvent::Hotplug(connected) => {
            if state.busy.get() {
                return;
            }
            let generation = state.hotplug_gen.get().wrapping_add(1);
            state.hotplug_gen.set(generation);
            let delay = if connected { HOTPLUG_CONNECT_SETTLE } else { HOTPLUG_DISCONNECT_SETTLE };
            let st = Rc::clone(state);
            glib::timeout_add_local_once(delay, move || {
                if st.hotplug_gen.get() != generation || st.busy.get() {
                    return;
                }
                worker::spawn_detect(st.tx.clone());
            });
        }
        UiEvent::Detected(res) => {
            *state.last_device_state.borrow_mut() = res.as_ref().ok().cloned();
            state.set_banner(&StatusBannerDisplay::from_detection(&res));
            state.config_view.on_detection(&res);
            if matches!(res, Ok(DeviceState::Ctrl87 { .. } | DeviceState::Ctrl87Dongle { .. })) {
                worker::spawn_read_config(state.tx.clone());
            }
        }
        UiEvent::ConfigLoaded(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Some(mgr) = state.asset_manager.borrow().as_ref() {
                let spec_ok = res.as_ref().map_or(true, |cfg| cfg.features.spectrum);
                mgr.set_spectrum_available(spec_ok);
            }
            state.config_view.on_config_loaded(res);
        }
        UiEvent::FirmwareInfoLoaded(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Some(dlg) = state.active_fw_info.borrow().as_ref() {
                dlg.on_info_loaded(&res);
            }
        }
        UiEvent::DisplayLabelsSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_display_labels_saved(res) {
                state.toast(&format!("Failed to update display key labels: {e}"));
            }
        }
        UiEvent::DisplaySaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_display_saved(res) {
                state.toast(&format!("Failed to update display setting: {e}"));
            }
        }
        UiEvent::LogoSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_logo_saved(res) {
                state.toast(&format!("Failed to update Esc logo LEDs: {e}"));
            }
        }
        UiEvent::BacklightSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_backlight_saved(res) {
                state.toast(&format!("Failed to update key backlight: {e}"));
            }
        }
        UiEvent::DeepSleepSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_deep_sleep_saved(res) {
                state.toast(&format!("Failed to update deep sleep: {e}"));
            }
        }
        UiEvent::SlowSleepSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_slow_sleep_saved(res) {
                state.toast(&format!("Failed to update idle clock scaling: {e}"));
            }
        }
        UiEvent::LightingIdleSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_lighting_idle_saved(res) {
                state.toast(&format!("Failed to update lighting idle settings: {e}"));
            }
        }
        UiEvent::BatteryLoaded(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_battery_loaded(res) {
                state.toast(&format!("Failed to refresh battery: {e}"));
            }
        }
        UiEvent::WirelessSaved(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            if let Err(e) = state.config_view.on_wireless_saved(res) {
                state.toast(&format!("Failed to switch output: {e}"));
            }
        }
        UiEvent::WirelessPairDone(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            match state.config_view.on_wireless_pair_done(res) {
                Ok(msg) => state.toast(&msg),
                Err(e) => state.toast(&format!("Pairing failed: {e}")),
            }
        }
        UiEvent::CrashLogUpdated(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            match state.config_view.on_crash_log_updated(res) {
                Ok(_) => state.toast("Cleared keyboard crash log"),
                Err(e) => state.toast(&format!("Failed to clear crash log: {e}")),
            }
        }
        UiEvent::KeymapResetDone(res) => {
            if let Err(Error::UsbPermission(_)) = &res {
                state.show_usb_permission_banner();
            }
            match state.config_view.on_keymap_reset_done(res) {
                Ok(()) => state.toast("Keymap & Vial settings reset — keyboard is rebooting"),
                Err(e) => state.toast(&format!("Keymap reset failed: {e}")),
            }
        }
        UiEvent::PerKeyLoaded(res) => {
            if let Some(dlg) = state.active_per_key.borrow().as_ref() {
                dlg.on_loaded(res);
            }
        }
        UiEvent::PerKeySaved(res) => {
            if let Some(dlg) = state.active_per_key.borrow().as_ref() {
                dlg.on_saved(res);
            }
        }
        UiEvent::Status(msg) => {
            if state.busy.get() {
                state.progress_label.set_label(&msg);
                state.progress_bar.pulse();
            }
        }
        UiEvent::Progress(msg, frac) => {
            if state.busy.get() {
                state.progress_label.set_label(&msg);
                state.progress_bar.set_fraction(frac.clamp(0.0, 1.0));
            }
        }
        UiEvent::ConfirmWrite { summary, reply } => {
            let dialog = adw::AlertDialog::builder()
                .heading("Confirm Flash Write")
                .body(&summary)
                .default_response("cancel")
                .close_response("cancel")
                .build();
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("write", "Erase and Program");
            dialog.set_response_appearance("write", adw::ResponseAppearance::Destructive);
            let reply_cell = RefCell::new(Some(reply));
            dialog.connect_response(None, move |_, resp| {
                if let Some(tx) = reply_cell.borrow_mut().take() {
                    let _ = tx.send(resp == "write");
                }
            });
            dialog.present(Some(&state.window));
        }
        UiEvent::Finished(Ok(msg)) => {
            state.set_busy(false, None, None);
            state.toast(&msg);
        }
        UiEvent::Finished(Err(e)) => {
            state.set_busy(false, None, None);
            state.show_error(&e);
        }
        UiEvent::ReleasesLoaded(Ok(rels)) => {
            if state.busy.get() {
                state.set_busy(false, None, None);
            }
            let labels: Vec<String> = if rels.is_empty() {
                vec!["No firmware releases found".into()]
            } else {
                rels.iter()
                    .map(|r| {
                        let pre = if r.prerelease { " [prerelease]" } else { "" };
                        format!("{} — {} ({} bytes){pre}", r.tag, r.asset.name, r.asset.size)
                    })
                    .collect()
            };
            let items: Vec<&str> = labels.iter().map(String::as_str).collect();
            state.release_model.splice(0, state.release_model.n_items(), &items);
            state.flash_release_btn.set_sensitive(!rels.is_empty());
            *state.releases.borrow_mut() = rels;
            state.toast("Updated GitHub releases list");
        }
        UiEvent::ReleasesLoaded(Err(e)) => {
            if state.busy.get() {
                state.set_busy(false, None, None);
                state.show_error(&e);
            }
        }
    }
}

fn read_and_check_abin(path: &PathBuf) -> Result<Vec<u8>, Error> {
    let bytes =
        std::fs::read(path).map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
    abin::parse(&bytes)?;
    Ok(bytes)
}

fn default_backup_name() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("ctrl87-backup-{now}.bin")
}

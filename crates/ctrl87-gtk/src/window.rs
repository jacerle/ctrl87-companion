//! Main `AdwApplicationWindow` with Keyboard, Flash, and Assets views.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ctrl87_core::api::CancelToken;
use ctrl87_core::assets::display;
use ctrl87_core::flashmap::FLASH_SIZE;
use ctrl87_core::releases::Release;
use ctrl87_core::{Error, abin, udev};
use gtk4::{gdk, gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::worker::{self, LoadedAssets, UiEvent, WriteTarget};

/// Shared UI state held on the GTK main thread.
struct UiState {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    tx: Sender<UiEvent>,
    busy: Cell<bool>,
    cancel: RefCell<Option<CancelToken>>,
    // Progress bar at bottom
    progress_revealer: gtk4::Revealer,
    progress_label: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    cancel_btn: gtk4::Button,
    // Keyboard tab
    udev_banner: adw::Banner,
    status_row: adw::ActionRow,
    // Flash tab
    releases: RefCell<Vec<Release>>,
    release_model: gtk4::StringList,
    release_combo: adw::ComboRow,
    flash_release_btn: gtk4::Button,
    // Assets tab
    loaded_assets: RefCell<Option<LoadedAssets>>,
    assets_source_row: adw::ActionRow,
    assets_lighting_row: adw::ActionRow,
    group_model: gtk4::StringList,
    group_combo: adw::ComboRow,
    preview_picture: gtk4::Picture,
    export_assets_btn: gtk4::Button,
}

impl UiState {
    fn toast(&self, msg: &str) {
        self.toast_overlay.add_toast(adw::Toast::new(msg));
    }

    fn set_busy(&self, busy: bool, initial_label: Option<&str>, cancel: Option<CancelToken>) {
        self.busy.set(busy);
        *self.cancel.borrow_mut() = cancel;
        self.progress_revealer.set_reveal_child(busy);
        self.cancel_btn.set_visible(self.cancel.borrow().is_some());
        if let Some(label) = initial_label {
            self.progress_label.set_label(label);
            self.progress_bar.set_fraction(0.0);
        }
    }

    fn show_error(&self, err: &Error) {
        if matches!(err, Error::UsbPermission(_)) {
            self.udev_banner.set_revealed(true);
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

    fn update_asset_preview(&self) {
        let guard = self.loaded_assets.borrow();
        let Some(loaded) = guard.as_ref() else {
            self.preview_picture.set_paintable(gdk::Paintable::NONE);
            return;
        };
        let idx = self.group_combo.selected() as usize;
        let Some(group) = loaded.groups.get(idx) else {
            return;
        };
        let per_row = group.frames.len().clamp(1, 8);
        let img = display::contact_sheet(&group.frames, per_row, 12, 1, 4);
        let bytes = glib::Bytes::from(&img.rgb);
        let stride = (img.width as usize) * 3;
        let texture = gdk::MemoryTexture::new(
            i32::try_from(img.width).unwrap_or(1),
            i32::try_from(img.height).unwrap_or(1),
            gdk::MemoryFormat::R8g8b8,
            &bytes,
            stride,
        );
        self.preview_picture.set_paintable(Some(&texture));
    }
}

/// Builds the main application window and connects all actions.
#[allow(clippy::too_many_lines)]
pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let (tx, rx) = mpsc::channel::<UiEvent>();

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Ctrl87 Flasher")
        .default_width(760)
        .default_height(640)
        .build();

    let stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).build();

    let refresh_btn =
        gtk4::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Refresh keyboard status").build();
    let about_btn =
        gtk4::Button::builder().icon_name("help-about-symbolic").tooltip_text("About Ctrl87 Flasher").build();

    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    header.pack_start(&refresh_btn);
    header.pack_end(&about_btn);

    // --- Keyboard page ---
    let udev_banner = adw::Banner::builder()
        .title("USB permission denied — install the udev rules to access the CTRL87 without sudo.")
        .button_label("Copy Install Command")
        .revealed(false)
        .build();

    let status_row = adw::ActionRow::builder().title("Connected Device").subtitle("Checking…").build();
    let enter_loader_btn = gtk4::Button::builder().label("Enter Loader").valign(gtk4::Align::Center).build();
    let leave_loader_btn = gtk4::Button::builder().label("Leave Loader").valign(gtk4::Align::Center).build();
    let loader_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    loader_box.append(&enter_loader_btn);
    loader_box.append(&leave_loader_btn);
    let loader_row = adw::ActionRow::builder()
        .title("ROM Loader Mode")
        .subtitle("Restart the keyboard into its Sagitta ROM loader (a700:0002) or back into firmware")
        .build();
    loader_row.add_suffix(&loader_box);

    let conn_group = adw::PreferencesGroup::builder().title("Keyboard").build();
    conn_group.add(&status_row);
    conn_group.add(&loader_row);

    let backup_btn = gtk4::Button::builder()
        .label("Save Backup…")
        .css_classes(["suggested-action"])
        .valign(gtk4::Align::Center)
        .build();
    let backup_row = adw::ActionRow::builder()
        .title("Full 1 MiB Flash Backup")
        .subtitle("Reads the entire flash twice, compares both reads, and writes a .sha256 sidecar")
        .build();
    backup_row.add_suffix(&backup_btn);
    let backup_group = adw::PreferencesGroup::builder()
        .title("Backup")
        .description("Flash dumps contain your BLE pairing keys and vendor firmware. Keep them private.")
        .build();
    backup_group.add(&backup_row);

    let keyboard_page = adw::PreferencesPage::new();
    keyboard_page.add(&conn_group);
    keyboard_page.add(&backup_group);

    let keyboard_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    keyboard_box.append(&udev_banner);
    keyboard_box.append(&keyboard_page);
    stack.add_titled_with_icon(&keyboard_box, Some("keyboard"), "Keyboard", "input-keyboard-symbolic");

    // --- Flash page ---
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
        .subtitle("Writes into bank A while keeping RMK keymap storage and bank B intact")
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
        .subtitle("Ctrl87 firmware reads its display images and lighting tables from vendor 1.13 in bank B")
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
    flash_page.add(&bank_a_group);
    flash_page.add(&other_writes_group);
    stack.add_titled_with_icon(&flash_page, Some("flash"), "Flash", "system-software-install-symbolic");

    // --- Assets page ---
    let open_assets_btn = gtk4::Button::builder()
        .label("Open File…")
        .css_classes(["suggested-action"])
        .valign(gtk4::Align::Center)
        .build();
    let export_assets_btn =
        gtk4::Button::builder().label("Export All…").sensitive(false).valign(gtk4::Align::Center).build();
    let assets_btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    assets_btns.append(&open_assets_btn);
    assets_btns.append(&export_assets_btn);

    let assets_source_row = adw::ActionRow::builder()
        .title("Source File")
        .subtitle("Open a 1 MiB flash dump or vendor 0113.bin to preview and export display and lighting assets")
        .build();
    assets_source_row.add_suffix(&assets_btns);

    let assets_lighting_row = adw::ActionRow::builder().title("Lighting Tables").subtitle("Not loaded").build();
    let group_model = gtk4::StringList::new(&["No file loaded"]);
    let group_combo = adw::ComboRow::builder().title("Display Group Preview").model(&group_model).build();

    let assets_group = adw::PreferencesGroup::builder().title("Vendor fw 1.13 Assets").build();
    assets_group.add(&assets_source_row);
    assets_group.add(&assets_lighting_row);
    assets_group.add(&group_combo);

    let preview_picture =
        gtk4::Picture::builder().can_shrink(true).content_fit(gtk4::ContentFit::Contain).height_request(240).build();
    let preview_frame = gtk4::Frame::builder().child(&preview_picture).margin_top(6).build();
    let preview_group = adw::PreferencesGroup::builder().title("Contact Sheet Preview").build();
    preview_group.add(&preview_frame);

    let assets_page = adw::PreferencesPage::new();
    assets_page.add(&assets_group);
    assets_page.add(&preview_group);
    stack.add_titled_with_icon(&assets_page, Some("assets"), "Assets", "image-x-generic-symbolic");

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
    toolbar.set_content(Some(&stack));
    toolbar.add_bottom_bar(&progress_revealer);

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&toolbar));
    window.set_content(Some(&toast_overlay));

    let state = Rc::new(UiState {
        window: window.clone(),
        toast_overlay,
        tx,
        busy: Cell::new(false),
        cancel: RefCell::new(None),
        progress_revealer,
        progress_label,
        progress_bar,
        cancel_btn: cancel_btn.clone(),
        udev_banner: udev_banner.clone(),
        status_row,
        releases: RefCell::new(Vec::new()),
        release_model,
        release_combo,
        flash_release_btn: flash_release_btn.clone(),
        loaded_assets: RefCell::new(None),
        assets_source_row,
        assets_lighting_row,
        group_model,
        group_combo: group_combo.clone(),
        preview_picture,
        export_assets_btn: export_assets_btn.clone(),
    });

    // --- Wire signals ---
    connect_signals(
        &state,
        &refresh_btn,
        &about_btn,
        &udev_banner,
        &enter_loader_btn,
        &leave_loader_btn,
        &backup_btn,
        &check_releases_btn,
        &flash_release_btn,
        &flash_local_btn,
        &install_vendor_btn,
        &restore_btn,
        &open_assets_btn,
        &export_assets_btn,
        &group_combo,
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

    // Initial device detection on startup.
    worker::spawn_detect(state.tx.clone());

    window
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn connect_signals(
    state: &Rc<UiState>,
    refresh_btn: &gtk4::Button,
    about_btn: &gtk4::Button,
    udev_banner: &adw::Banner,
    enter_loader_btn: &gtk4::Button,
    leave_loader_btn: &gtk4::Button,
    backup_btn: &gtk4::Button,
    check_releases_btn: &gtk4::Button,
    flash_release_btn: &gtk4::Button,
    flash_local_btn: &gtk4::Button,
    install_vendor_btn: &gtk4::Button,
    restore_btn: &gtk4::Button,
    open_assets_btn: &gtk4::Button,
    export_assets_btn: &gtk4::Button,
    group_combo: &adw::ComboRow,
    cancel_btn: &gtk4::Button,
) {
    let st = Rc::clone(state);
    refresh_btn.connect_clicked(move |_| {
        st.status_row.set_subtitle("Checking…");
        worker::spawn_detect(st.tx.clone());
    });

    let st = Rc::clone(state);
    about_btn.connect_clicked(move |_| {
        let about = adw::AboutDialog::builder()
            .application_name("Ctrl87 Flasher")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .website("https://github.com/jacerle/ctrl87-flasher")
            .comments("Back up, extract assets from, and flash the Focus Lab CTRL87 keyboard.")
            .license_type(gtk4::License::MitX11)
            .build();
        about.present(Some(&st.window));
    });

    let st = Rc::clone(state);
    udev_banner.connect_button_clicked(move |_| {
        st.window.clipboard().set_text(&udev::install_command());
        st.toast("Copied udev install command to clipboard");
    });

    let st = Rc::clone(state);
    cancel_btn.connect_clicked(move |_| {
        if let Some(tok) = st.cancel.borrow().as_ref() {
            tok.cancel();
            st.progress_label.set_label("Cancelling at next safe point…");
        }
    });

    let st = Rc::clone(state);
    enter_loader_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        st.set_busy(true, Some("Entering ROM loader…"), None);
        worker::spawn_enter_loader(st.tx.clone());
    });

    let st = Rc::clone(state);
    leave_loader_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        st.set_busy(true, Some("Leaving ROM loader…"), None);
        worker::spawn_leave_loader(st.tx.clone());
    });

    let st = Rc::clone(state);
    backup_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let dialog =
            gtk4::FileDialog::builder().title("Save 1 MiB Flash Backup").initial_name(default_backup_name()).build();
        let st2 = Rc::clone(&st);
        dialog.save(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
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

    let st = Rc::clone(state);
    open_assets_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let dialog = gtk4::FileDialog::builder().title("Open Flash Dump or Vendor 0113.bin").build();
        let st2 = Rc::clone(&st);
        dialog.open(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                st2.set_busy(true, Some("Loading assets…"), None);
                worker::spawn_load_assets(st2.tx.clone(), path);
            }
        });
    });

    let st = Rc::clone(state);
    export_assets_btn.connect_clicked(move |_| {
        if st.busy.get() {
            return;
        }
        let Some(bytes) = st.loaded_assets.borrow().as_ref().map(|a| a.source_bytes.clone()) else {
            return;
        };
        let dialog = gtk4::FileDialog::builder().title("Choose Export Folder").build();
        let st2 = Rc::clone(&st);
        dialog.select_folder(Some(&st.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(dir) = file.path()
            {
                st2.set_busy(true, Some("Exporting display & lighting assets…"), None);
                worker::spawn_export_assets(st2.tx.clone(), bytes.clone(), dir);
            }
        });
    });

    let st = Rc::clone(state);
    group_combo.connect_selected_notify(move |_| {
        st.update_asset_preview();
    });
}

fn pick_backup_and_write(state: &Rc<UiState>, target: WriteTarget) {
    let dialog = gtk4::FileDialog::builder()
        .title("Save Mandatory Pre-Write Backup")
        .initial_name(default_backup_name())
        .build();
    let st = Rc::clone(state);
    dialog.save(Some(&state.window), gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res
            && let Some(backup_path) = file.path()
        {
            let cancel = CancelToken::new();
            st.set_busy(true, Some("Backing up flash before writing…"), Some(cancel.clone()));
            worker::spawn_write(st.tx.clone(), target.clone(), backup_path, cancel);
        }
    });
}

fn handle_event(state: &Rc<UiState>, ev: UiEvent) {
    match ev {
        UiEvent::Detected(Ok(dev)) => {
            state.udev_banner.set_revealed(false);
            state.status_row.set_subtitle(&dev.to_string());
        }
        UiEvent::Detected(Err(e)) => {
            if matches!(e, Error::UsbPermission(_)) {
                state.udev_banner.set_revealed(true);
            }
            state.status_row.set_subtitle(&format!("Error: {e}"));
        }
        UiEvent::Status(msg) => {
            state.progress_label.set_label(&msg);
            state.progress_bar.pulse();
        }
        UiEvent::Progress(msg, frac) => {
            state.progress_label.set_label(&msg);
            state.progress_bar.set_fraction(frac.clamp(0.0, 1.0));
        }
        UiEvent::ConfirmWrite { summary, reply } => {
            let dialog = adw::AlertDialog::builder()
                .heading("Confirm Flash Write")
                .body(&summary)
                .default_response("cancel")
                .close_response("cancel")
                .build();
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("write", "Erase & Program");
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
        UiEvent::Finished(Err(e)) | UiEvent::ReleasesLoaded(Err(e)) | UiEvent::AssetsLoaded(Err(e)) => {
            state.set_busy(false, None, None);
            state.show_error(&e);
        }
        UiEvent::ReleasesLoaded(Ok(rels)) => {
            state.set_busy(false, None, None);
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
        UiEvent::AssetsLoaded(Ok(loaded)) => {
            state.set_busy(false, None, None);
            let labels: Vec<String> =
                loaded.groups.iter().map(|g| format!("{} ({}, {} frames)", g.name, g.format, g.frames.len())).collect();
            let items: Vec<&str> = labels.iter().map(String::as_str).collect();
            state.assets_source_row.set_subtitle(&loaded.source_path.display().to_string());
            state.assets_lighting_row.set_subtitle(&loaded.lighting_summary);
            state.group_model.splice(0, state.group_model.n_items(), &items);
            state.export_assets_btn.set_sensitive(true);
            *state.loaded_assets.borrow_mut() = Some(loaded);
            state.group_combo.set_selected(0);
            state.update_asset_preview();
            state.toast("Loaded fw 1.13 display and lighting assets");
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

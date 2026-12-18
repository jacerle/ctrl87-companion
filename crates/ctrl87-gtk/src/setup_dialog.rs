//! Guided First-Time Setup wizard (`adw::Dialog`) walking a new user from a stock keyboard to:
//! 1. Untouched **Stock Backup** + automatic **Asset Library** extraction
//! 2. Unsupported stock firmware warning and fallback choice (supply a supported firmware file or continue custom-only)
//! 3. Combined RMK (Bank A) + **Asset Partition** (Bank B) flash in one loader session

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

use ctrl87_core::api::CancelToken;
use ctrl87_core::asset_library::{AssetLibrary, BackupAndExtractReport, ExtractResult, MANIFEST_FILE};
use ctrl87_core::releases::Release;
use ctrl87_core::{Error, abin};
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::{BudgetDisplay, SetupState};
use crate::worker::{self, UiEvent, WriteOutcome, WriteTarget};

/// Controller for the Guided First-Time Setup wizard dialog.
pub struct SetupWizard {
    dialog: adw::Dialog,
    window: adw::ApplicationWindow,
    tx: Sender<UiEvent>,
    on_open_library: Rc<dyn Fn(&Path)>,
    on_busy_changed: Rc<dyn Fn(bool)>,

    state: RefCell<SetupState>,
    busy: Cell<bool>,
    cancel: RefCell<Option<CancelToken>>,

    // Step 1 folders (`None` until chosen via portal inside Flatpak)
    backup_dir: RefCell<Option<PathBuf>>,
    library_dir: RefCell<Option<PathBuf>>,

    // Shared releases for Step 3
    releases: RefCell<Vec<Release>>,

    // Widgets
    stack: gtk4::Stack,
    progress_revealer: gtk4::Revealer,
    progress_label: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    cancel_btn: gtk4::Button,

    // Step 1 widgets
    backup_path_row: adw::ActionRow,
    library_dir_row: adw::ActionRow,
    start_backup_btn: gtk4::Button,

    // Step 2 (unsupported stock firmware) widgets
    unsupported_backup_row: adw::ActionRow,
    unsupported_warning_label: gtk4::Label,
    choose_supported_row: adw::ActionRow,
    choose_supported_btn: gtk4::Button,
    custom_only_btn: gtk4::Button,

    // Step 3 (ready to flash) widgets
    flash_backup_row: adw::ActionRow,
    flash_library_row: adw::ActionRow,
    flash_budget_label: gtk4::Label,
    flash_budget_bar: gtk4::ProgressBar,
    flash_budget_warning: gtk4::Label,
    release_model: gtk4::StringList,
    release_combo: adw::ComboRow,
    load_releases_btn: gtk4::Button,
    flash_release_btn: gtk4::Button,
    flash_local_btn: gtk4::Button,

    // Step 4 (complete) widgets
    done_status: adw::StatusPage,
}

impl SetupWizard {
    /// Creates and presents a new Guided First-Time Setup wizard dialog.
    #[allow(clippy::too_many_lines)]
    pub fn new(
        window: &adw::ApplicationWindow,
        tx: Sender<UiEvent>,
        initial_releases: Vec<Release>,
        on_open_library: Rc<dyn Fn(&Path)>,
        on_busy_changed: Rc<dyn Fn(bool)>,
    ) -> Rc<Self> {
        let dialog =
            adw::Dialog::builder().title("Guided First-Time Setup").content_width(640).content_height(560).build();

        let header = adw::HeaderBar::new();
        let stack = gtk4::Stack::builder().transition_type(gtk4::StackTransitionType::SlideLeftRight).build();

        // --- Default paths (inside Flatpak, $HOME is ephemeral so require choosing real host folders) ---
        let (default_backup_dir, default_library) = if crate::logic::is_flatpak() {
            (None, None)
        } else {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
            (Some(home.clone()), Some(home.join("Ctrl87-Asset-Library")))
        };

        // --- Step 1: Backup and Extract ---
        let choose_backup_btn = gtk4::Button::builder().label("Choose…").valign(gtk4::Align::Center).build();
        let backup_sub = default_backup_dir.as_ref().map_or_else(
            || String::from("Not chosen yet — click Choose… to select a backup folder"),
            |p| p.display().to_string(),
        );
        let backup_path_row = adw::ActionRow::builder()
            .title("Stock Backup Folder")
            .subtitle(glib::markup_escape_text(&backup_sub))
            .build();
        backup_path_row.add_suffix(&choose_backup_btn);

        let choose_lib_btn = gtk4::Button::builder().label("Choose…").valign(gtk4::Align::Center).build();
        let lib_sub = default_library.as_ref().map_or_else(
            || String::from("Not chosen yet — click Choose… to select an Asset Library folder"),
            |p| p.display().to_string(),
        );
        let library_dir_row = adw::ActionRow::builder()
            .title("Asset Library Folder")
            .subtitle(glib::markup_escape_text(&lib_sub))
            .build();
        library_dir_row.add_suffix(&choose_lib_btn);

        let step1_group = adw::PreferencesGroup::builder()
            .title("Step 1 of 3: Save Stock Backup and Extract Assets")
            .description(
                "Reads your keyboard's full 1 MiB flash twice to save an untouched Stock Backup (never overwritten), \
                 then extracts Lighting Tables, Key Labels, and stock Display Slots into a local Asset Library.",
            )
            .build();
        step1_group.add(&backup_path_row);
        step1_group.add(&library_dir_row);

        let start_backup_btn = gtk4::Button::builder()
            .label("Start Backup and Extract")
            .css_classes(["suggested-action", "pill"])
            .halign(gtk4::Align::Center)
            .margin_top(12)
            .build();

        let step1_page = adw::PreferencesPage::new();
        step1_page.add(&step1_group);
        let step1_action_group = adw::PreferencesGroup::new();
        step1_action_group.add(&start_backup_btn);
        step1_page.add(&step1_action_group);
        stack.add_named(&step1_page, Some("step-backup"));

        // --- Step 2: Unsupported Stock Firmware Warning & Choice ---
        let unsupported_backup_row = adw::ActionRow::builder().title("Stock Backup Saved").subtitle("—").build();
        let unsupported_warning_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .wrap(true)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["warning"])
            .build();
        let warn_frame = gtk4::Frame::builder().child(&unsupported_warning_label).build();

        let choose_supported_btn = gtk4::Button::builder()
            .label("Choose Stock Firmware File…")
            .css_classes(["suggested-action"])
            .valign(gtk4::Align::Center)
            .build();
        let choose_supported_row = adw::ActionRow::builder()
            .title("Extract from a Supported Stock Firmware File")
            .subtitle("Pick a supported vendor update file or Stock Backup to populate stock assets")
            .build();
        choose_supported_row.add_suffix(&choose_supported_btn);

        let custom_only_btn =
            gtk4::Button::builder().label("Use Custom-Only Library").valign(gtk4::Align::Center).build();
        let custom_only_row = adw::ActionRow::builder()
            .title("Continue Without Stock Assets")
            .subtitle("Initialize a custom-only Asset Library and add your own images or animations later")
            .build();
        custom_only_row.add_suffix(&custom_only_btn);

        let step2_status_group = adw::PreferencesGroup::builder()
            .title("Step 2 of 3: Unsupported Stock Firmware Detected")
            .description("Your Stock Backup is safely saved. Choose how to populate your local Asset Library:")
            .build();
        step2_status_group.add(&unsupported_backup_row);
        step2_status_group.add(&warn_frame);

        let step2_choices_group = adw::PreferencesGroup::builder().title("Choose Next Step").build();
        step2_choices_group.add(&choose_supported_row);
        step2_choices_group.add(&custom_only_row);

        let step2_page = adw::PreferencesPage::new();
        step2_page.add(&step2_status_group);
        step2_page.add(&step2_choices_group);
        stack.add_named(&step2_page, Some("step-unsupported"));

        // --- Step 3: Flash RMK Firmware + Asset Partition ---
        let flash_backup_row = adw::ActionRow::builder().title("Stock Backup").subtitle("—").build();
        let flash_library_row = adw::ActionRow::builder().title("Asset Library").subtitle("—").build();

        let flash_budget_label =
            gtk4::Label::builder().label("0.0 / 468 KiB").halign(gtk4::Align::Start).css_classes(["heading"]).build();
        let flash_budget_bar = gtk4::ProgressBar::builder().hexpand(true).build();
        let flash_budget_warning =
            gtk4::Label::builder().halign(gtk4::Align::Start).wrap(true).visible(false).css_classes(["error"]).build();
        let flash_budget_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        flash_budget_box.append(&flash_budget_label);
        flash_budget_box.append(&flash_budget_bar);
        flash_budget_box.append(&flash_budget_warning);
        let flash_budget_frame = gtk4::Frame::builder().child(&flash_budget_box).build();

        let step3_summary_group = adw::PreferencesGroup::builder()
            .title("Step 3 of 3: Flash RMK Firmware and Asset Partition")
            .description(
                "Programs Bank A (Ctrl87 RMK firmware) and Bank B (Asset Partition) together in one loader session. \
                 The boot area (0x0–0x2000) and 0xED000 are never touched.",
            )
            .build();
        step3_summary_group.add(&flash_backup_row);
        step3_summary_group.add(&flash_library_row);
        step3_summary_group.add(&flash_budget_frame);

        let release_model = gtk4::StringList::new(&["Click 'Load Releases' to fetch from GitHub"]);
        let release_combo = adw::ComboRow::builder().title("Ctrl87 GitHub Release").model(&release_model).build();
        let load_releases_btn = gtk4::Button::builder().label("Load Releases").valign(gtk4::Align::Center).build();
        let flash_release_btn = gtk4::Button::builder()
            .label("Flash Release and Assets")
            .css_classes(["suggested-action"])
            .sensitive(false)
            .valign(gtk4::Align::Center)
            .build();
        let rel_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        rel_box.append(&load_releases_btn);
        rel_box.append(&flash_release_btn);
        let rel_row = adw::ActionRow::builder()
            .title("Flash GitHub Release + Asset Partition")
            .subtitle("Downloads and verifies SHA-256 and ABIN header before touching the keyboard")
            .build();
        rel_row.add_suffix(&rel_box);

        let flash_local_btn =
            gtk4::Button::builder().label("Choose ABIN and Flash…").valign(gtk4::Align::Center).build();
        let local_row = adw::ActionRow::builder()
            .title("Flash Local ABIN + Asset Partition")
            .subtitle("Pick a local Ctrl87 ABIN firmware image to flash alongside your Asset Partition")
            .build();
        local_row.add_suffix(&flash_local_btn);

        let step3_fw_group = adw::PreferencesGroup::builder().title("Select Ctrl87 Firmware (Bank A)").build();
        step3_fw_group.add(&release_combo);
        step3_fw_group.add(&rel_row);
        step3_fw_group.add(&local_row);

        let step3_page = adw::PreferencesPage::new();
        step3_page.add(&step3_summary_group);
        step3_page.add(&step3_fw_group);
        stack.add_named(&step3_page, Some("step-flash"));

        // --- Step 4: Complete ---
        let done_status = adw::StatusPage::builder()
            .icon_name("object-select-symbolic")
            .title("Setup Complete")
            .description("Your Stock Backup, Asset Library, and keyboard flash are all set.")
            .build();
        let open_mgr_btn =
            gtk4::Button::builder().label("Open in Asset Manager").css_classes(["suggested-action", "pill"]).build();
        let close_done_btn = gtk4::Button::builder().label("Close").css_classes(["pill"]).build();
        let done_btns = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .halign(gtk4::Align::Center)
            .build();
        done_btns.append(&open_mgr_btn);
        done_btns.append(&close_done_btn);
        done_status.set_child(Some(&done_btns));
        stack.add_named(&done_status, Some("step-done"));

        // --- Bottom progress bar inside dialog ---
        let progress_label = gtk4::Label::builder().halign(gtk4::Align::Start).hexpand(true).build();
        let cancel_btn = gtk4::Button::builder().label("Cancel").css_classes(["destructive-action"]).build();
        let prog_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        prog_top.append(&progress_label);
        prog_top.append(&cancel_btn);
        let progress_bar = gtk4::ProgressBar::builder().hexpand(true).build();
        let prog_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(8)
            .margin_bottom(10)
            .margin_start(16)
            .margin_end(16)
            .build();
        prog_box.append(&prog_top);
        prog_box.append(&progress_bar);
        let progress_revealer = gtk4::Revealer::builder().child(&prog_box).reveal_child(false).build();

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&stack));
        toolbar.add_bottom_bar(&progress_revealer);
        dialog.set_child(Some(&toolbar));

        let wiz = Rc::new(Self {
            dialog: dialog.clone(),
            window: window.clone(),
            tx,
            on_open_library,
            on_busy_changed,
            state: RefCell::new(SetupState::BackupAndExtract),
            busy: Cell::new(false),
            cancel: RefCell::new(None),
            backup_dir: RefCell::new(default_backup_dir),
            library_dir: RefCell::new(default_library),
            releases: RefCell::new(Vec::new()),
            stack,
            progress_revealer,
            progress_label,
            progress_bar,
            cancel_btn: cancel_btn.clone(),
            backup_path_row,
            library_dir_row,
            start_backup_btn: start_backup_btn.clone(),
            unsupported_backup_row,
            unsupported_warning_label,
            choose_supported_row,
            choose_supported_btn: choose_supported_btn.clone(),
            custom_only_btn: custom_only_btn.clone(),
            flash_backup_row,
            flash_library_row,
            flash_budget_label,
            flash_budget_bar,
            flash_budget_warning,
            release_model,
            release_combo,
            load_releases_btn: load_releases_btn.clone(),
            flash_release_btn: flash_release_btn.clone(),
            flash_local_btn: flash_local_btn.clone(),
            done_status,
        });

        wiz.set_releases(initial_releases);
        wiz.wire_signals(
            &choose_backup_btn,
            &choose_lib_btn,
            &start_backup_btn,
            &choose_supported_btn,
            &custom_only_btn,
            &load_releases_btn,
            &flash_release_btn,
            &flash_local_btn,
            &open_mgr_btn,
            &close_done_btn,
            &cancel_btn,
        );
        wiz.sync_ui();
        dialog.present(Some(window));

        wiz
    }

    /// Updates the dialog's progress bar with a status message.
    pub fn on_status(&self, msg: &str) {
        if self.busy.get() {
            self.progress_label.set_label(msg);
            self.progress_bar.pulse();
        }
    }

    /// Updates the dialog's progress bar with a fractional progress update.
    pub fn on_progress(&self, msg: &str, frac: f64) {
        if self.busy.get() {
            self.progress_label.set_label(msg);
            self.progress_bar.set_fraction(frac.clamp(0.0, 1.0));
        }
    }

    /// Updates the GitHub releases dropdown in Step 3.
    pub fn set_releases(&self, rels: Vec<Release>) {
        if self.busy.get() && matches!(*self.state.borrow(), SetupState::ReadyToFlash { .. }) {
            self.set_busy(false, None, None);
        }
        let labels: Vec<String> = if rels.is_empty() {
            vec!["Click 'Load Releases' to fetch from GitHub".into()]
        } else {
            rels.iter()
                .map(|r| {
                    let pre = if r.prerelease { " [prerelease]" } else { "" };
                    format!("{} — {} ({} bytes){pre}", r.tag, r.asset.name, r.asset.size)
                })
                .collect()
        };
        let items: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.release_model.splice(0, self.release_model.n_items(), &items);
        *self.releases.borrow_mut() = rels;
        self.sync_ui();
    }

    /// Handles completion of Step 1 (`backup_and_extract_from_device`).
    pub fn on_backup_done(&self, res: Result<(BackupAndExtractReport, PathBuf), Error>) {
        self.set_busy(false, None, None);
        match res {
            Ok((report, lib_dir)) => {
                let next = SetupState::from_backup_report(report, lib_dir);
                *self.state.borrow_mut() = next;
                self.sync_ui();
            }
            Err(e) => self.show_error(&e),
        }
    }

    /// Handles completion of Step 2a (extracting from a user-supplied 1.13 file).
    pub fn on_file_extract_done(&self, res: Result<ExtractResult, Error>) {
        self.set_busy(false, None, None);
        match res {
            Ok(ExtractResult::Extracted { library, .. }) => {
                let cur = self.state.borrow().clone();
                *self.state.borrow_mut() = cur.with_library(&library);
                self.sync_ui();
            }
            Ok(ExtractResult::Unsupported { warning, .. }) => {
                self.show_warning("Unsupported Firmware File", &warning);
            }
            Err(e) => self.show_error(&e),
        }
    }

    /// Handles completion of Step 2b (custom-only library initialization).
    pub fn on_custom_init_done(&self, res: Result<AssetLibrary, Error>) {
        self.set_busy(false, None, None);
        match res {
            Ok(library) => {
                let cur = self.state.borrow().clone();
                *self.state.borrow_mut() = cur.with_library(&library);
                self.sync_ui();
            }
            Err(e) => self.show_error(&e),
        }
    }

    /// Handles completion of Step 3 (combined Bank A + Bank B flash).
    pub fn on_flash_done(&self, res: Result<WriteOutcome, Error>) {
        self.set_busy(false, None, None);
        match res {
            Ok(WriteOutcome::Cancelled(msg)) => {
                self.show_warning("Flash Cancelled", &msg);
            }
            Ok(WriteOutcome::Completed(msg)) => {
                let cur = self.state.borrow().clone();
                *self.state.borrow_mut() = cur.with_flash_complete(msg);
                self.sync_ui();
            }
            Err(e) => self.show_error(&e),
        }
    }

    /// Clears busy state on generic release-fetch error.
    pub fn on_releases_error(&self, err: &Error) {
        if self.busy.get() {
            self.set_busy(false, None, None);
            self.show_error(err);
        }
    }

    /// Connects a close callback so the parent window can drop its active wizard reference.
    pub fn connect_closed<F: Fn() + 'static>(&self, f: F) {
        self.dialog.connect_closed(move |_| f());
    }

    fn set_busy(&self, busy: bool, label: Option<&str>, cancel: Option<CancelToken>) {
        self.busy.set(busy);
        self.dialog.set_can_close(!busy);
        (self.on_busy_changed)(busy);
        *self.cancel.borrow_mut() = cancel;
        self.progress_revealer.set_reveal_child(busy);
        self.cancel_btn.set_visible(self.cancel.borrow().is_some());
        if let Some(text) = label {
            self.progress_label.set_label(text);
            self.progress_bar.set_fraction(0.0);
        }
        self.sync_ui();
    }

    fn sync_ui(&self) {
        let state = self.state.borrow().clone();
        let busy = self.busy.get();
        self.stack.set_visible_child_name(state.page_name());

        let step1_ready = self.backup_dir.borrow().is_some() && self.library_dir.borrow().is_some();
        self.start_backup_btn.set_sensitive(!busy && step1_ready);
        self.choose_supported_btn.set_sensitive(!busy);
        self.custom_only_btn.set_sensitive(!busy);
        self.load_releases_btn.set_sensitive(!busy);

        match &state {
            SetupState::BackupAndExtract => {}
            SetupState::UnsupportedStockFirmware { backup, warning, supported_versions, .. } => {
                let short_sha = &backup.sha256[..12.min(backup.sha256.len())];
                let sub = format!("{} (SHA-256 {short_sha}…)", backup.path.display());
                self.unsupported_backup_row.set_subtitle(&glib::markup_escape_text(&sub));
                let full_warn = if supported_versions.is_empty() {
                    warning.clone()
                } else {
                    format!("{warning}\nSupported stock versions: {}", supported_versions.join(", "))
                };
                self.unsupported_warning_label.set_label(&full_warn);
                if !supported_versions.is_empty() {
                    let versions = supported_versions.join(", ");
                    let row_sub = format!(
                        "Pick a supported vendor firmware update file ({versions}) or Stock Backup to populate stock assets"
                    );
                    self.choose_supported_row.set_subtitle(&glib::markup_escape_text(&row_sub));
                }
            }
            SetupState::ReadyToFlash { backup, library_dir, library_summary, budget } => {
                let short_sha = &backup.sha256[..12.min(backup.sha256.len())];
                let bak_sub = format!("{} (SHA-256 {short_sha}…)", backup.path.display());
                self.flash_backup_row.set_subtitle(&glib::markup_escape_text(&bak_sub));

                let lib_sub = format!("{} — {library_summary}", library_dir.display());
                self.flash_library_row.set_subtitle(&glib::markup_escape_text(&lib_sub));

                let display = BudgetDisplay::from_summary(budget);
                self.flash_budget_label.set_label(&display.headline);
                self.flash_budget_bar.set_fraction(display.fraction);
                if display.can_flash {
                    self.flash_budget_bar.remove_css_class("error");
                    self.flash_budget_warning.set_visible(false);
                } else {
                    self.flash_budget_bar.add_css_class("error");
                    if let Some(warn) = &display.warning {
                        self.flash_budget_warning.set_label(warn);
                        self.flash_budget_warning.set_visible(true);
                    }
                }

                let has_release = !self.releases.borrow().is_empty();
                self.flash_release_btn.set_sensitive(!busy && state.can_flash_combined(has_release));
                self.flash_local_btn.set_sensitive(!busy && state.can_flash_combined(true));
            }
            SetupState::Complete { backup, library_dir, flash_summary } => {
                let desc = format!(
                    "Stock Backup: {}\nAsset Library: {}\n\n{flash_summary}",
                    backup.path.display(),
                    library_dir.display(),
                );
                self.done_status.set_description(Some(&desc));
            }
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn wire_signals(
        self: &Rc<Self>,
        choose_backup_btn: &gtk4::Button,
        choose_lib_btn: &gtk4::Button,
        start_backup_btn: &gtk4::Button,
        choose_supported_btn: &gtk4::Button,
        custom_only_btn: &gtk4::Button,
        load_releases_btn: &gtk4::Button,
        flash_release_btn: &gtk4::Button,
        flash_local_btn: &gtk4::Button,
        open_mgr_btn: &gtk4::Button,
        close_done_btn: &gtk4::Button,
        cancel_btn: &gtk4::Button,
    ) {
        let wiz = Rc::clone(self);
        cancel_btn.connect_clicked(move |_| {
            if let Some(tok) = wiz.cancel.borrow().as_ref() {
                tok.cancel();
                wiz.progress_label.set_label("Cancelling at next safe point…");
            }
        });

        let wiz = Rc::clone(self);
        choose_backup_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder().title("Choose Folder for Untouched Stock Backup").build();
            let wiz2 = Rc::clone(&wiz);
            dialog.select_folder(Some(&wiz.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    wiz2.backup_path_row.set_subtitle(&glib::markup_escape_text(&dir.display().to_string()));
                    *wiz2.backup_dir.borrow_mut() = Some(dir);
                    wiz2.sync_ui();
                }
            });
        });

        let wiz = Rc::clone(self);
        choose_lib_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder().title("Choose Asset Library Folder").build();
            let wiz2 = Rc::clone(&wiz);
            dialog.select_folder(Some(&wiz.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    wiz2.library_dir_row.set_subtitle(&glib::markup_escape_text(&dir.display().to_string()));
                    *wiz2.library_dir.borrow_mut() = Some(dir);
                    wiz2.sync_ui();
                }
            });
        });

        let wiz = Rc::clone(self);
        start_backup_btn.connect_clicked(move |_| {
            if wiz.busy.get() {
                return;
            }
            let Some(backup_dir) = wiz.backup_dir.borrow().clone() else {
                return;
            };
            let Some(library_dir) = wiz.library_dir.borrow().clone() else {
                return;
            };
            let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let backup_path = backup_dir.join(format!("ctrl87-stock-backup-{ts}.bin"));
            if backup_path.exists() {
                wiz.show_warning(
                    "Stock Backup Already Exists",
                    &format!(
                        "Refusing to overwrite existing Stock Backup at {}.\nWait a moment or choose another folder \
                         so your original factory dump stays untouched.",
                        backup_path.display()
                    ),
                );
                return;
            }
            if library_dir.join(MANIFEST_FILE).exists() {
                wiz.show_warning(
                    "Asset Library Already Exists",
                    &format!(
                        "An Asset Library already exists at {}.\nChoose a new folder so existing custom slots and \
                         settings are not overwritten.",
                        library_dir.display()
                    ),
                );
                return;
            }
            let cancel = CancelToken::new();
            wiz.set_busy(true, Some("Taking verified Stock Backup and extracting assets…"), Some(cancel.clone()));
            worker::spawn_guided_backup_and_extract(wiz.tx.clone(), backup_path, library_dir, cancel);
        });

        let wiz = Rc::clone(self);
        choose_supported_btn.connect_clicked(move |_| {
            if wiz.busy.get() {
                return;
            }
            let SetupState::UnsupportedStockFirmware { library_dir, .. } = wiz.state.borrow().clone() else {
                return;
            };
            let dialog = gtk4::FileDialog::builder().title("Choose Supported Stock Firmware File").build();
            let wiz2 = Rc::clone(&wiz);
            dialog.open(Some(&wiz.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    wiz2.set_busy(true, Some("Extracting stock assets from firmware file…"), None);
                    worker::spawn_guided_extract_file(wiz2.tx.clone(), library_dir.clone(), path);
                }
            });
        });

        let wiz = Rc::clone(self);
        custom_only_btn.connect_clicked(move |_| {
            if wiz.busy.get() {
                return;
            }
            let SetupState::UnsupportedStockFirmware { library_dir, .. } = wiz.state.borrow().clone() else {
                return;
            };
            wiz.set_busy(true, Some("Initializing custom-only Asset Library…"), None);
            worker::spawn_guided_init_custom(wiz.tx.clone(), library_dir);
        });

        let wiz = Rc::clone(self);
        load_releases_btn.connect_clicked(move |_| {
            if wiz.busy.get() {
                return;
            }
            wiz.set_busy(true, Some("Loading GitHub releases…"), None);
            worker::spawn_list_releases(wiz.tx.clone());
        });

        let wiz = Rc::clone(self);
        flash_release_btn.connect_clicked(move |_| {
            if wiz.busy.get() {
                return;
            }
            let SetupState::ReadyToFlash { backup, library_dir, .. } = wiz.state.borrow().clone() else {
                return;
            };
            let idx = wiz.release_combo.selected() as usize;
            let Some(rel) = wiz.releases.borrow().get(idx).cloned() else {
                return;
            };
            let pack = match AssetLibrary::open(&library_dir).and_then(|lib| lib.pack_asset_partition()) {
                Ok(pack) => pack,
                Err(e) => {
                    wiz.show_error(&e);
                    return;
                }
            };
            let cancel = CancelToken::new();
            wiz.set_busy(true, Some("Preparing combined Bank A and Bank B flash…"), Some(cancel.clone()));
            worker::spawn_guided_flash(
                wiz.tx.clone(),
                WriteTarget::BankAReleaseAndAssets { release: Box::new(rel), pack },
                backup,
                cancel,
            );
        });

        let wiz = Rc::clone(self);
        flash_local_btn.connect_clicked(move |_| {
            if wiz.busy.get() {
                return;
            }
            let SetupState::ReadyToFlash { backup, library_dir, .. } = wiz.state.borrow().clone() else {
                return;
            };
            let dialog = gtk4::FileDialog::builder().title("Choose Ctrl87 ABIN Firmware").build();
            let wiz2 = Rc::clone(&wiz);
            dialog.open(Some(&wiz.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    let image = match std::fs::read(&path)
                        .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })
                        .and_then(|bytes| {
                            abin::parse(&bytes)?;
                            Ok(bytes)
                        }) {
                        Ok(bytes) => bytes,
                        Err(e) => {
                            wiz2.show_error(&e);
                            return;
                        }
                    };
                    let pack = match AssetLibrary::open(&library_dir).and_then(|lib| lib.pack_asset_partition()) {
                        Ok(pack) => pack,
                        Err(e) => {
                            wiz2.show_error(&e);
                            return;
                        }
                    };
                    let cancel = CancelToken::new();
                    wiz2.set_busy(true, Some("Preparing combined Bank A and Bank B flash…"), Some(cancel.clone()));
                    worker::spawn_guided_flash(
                        wiz2.tx.clone(),
                        WriteTarget::BankAAndAssets { image, pack },
                        backup.clone(),
                        cancel,
                    );
                }
            });
        });

        let wiz = Rc::clone(self);
        open_mgr_btn.connect_clicked(move |_| {
            let lib_dir = match &*wiz.state.borrow() {
                SetupState::Complete { library_dir, .. } => Some(library_dir.clone()),
                _ => None,
            };
            wiz.dialog.close();
            if let Some(dir) = lib_dir {
                (wiz.on_open_library)(&dir);
            }
        });

        let wiz = Rc::clone(self);
        close_done_btn.connect_clicked(move |_| {
            wiz.dialog.close();
        });
    }

    fn show_error(&self, err: &Error) {
        let dialog = adw::AlertDialog::builder()
            .heading("Setup Step Failed")
            .body(err.to_string())
            .default_response("ok")
            .close_response("ok")
            .build();
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }

    fn show_warning(&self, heading: &str, body: &str) {
        let dialog =
            adw::AlertDialog::builder().heading(heading).body(body).default_response("ok").close_response("ok").build();
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }
}

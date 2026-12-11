//! Standalone **Asset Manager** page for managing a local **Asset Library**, live `16 × 12` previews,
//! custom media import options, Bank B budget tracking, and Bank B-only flashing.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use ctrl87_core::Error;
use ctrl87_core::asset_library::{AssetLibrary, ExtractResult, ExtractionStatus};
use ctrl87_core::assets::display::{COLS, ROWS};
use ctrl87_core::assets::extractor::ExtractorRegistry;
use ctrl87_core::assets::media::MediaImportOptions;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::{self, BudgetDisplay, PreviewAnimation};

/// Callbacks from the Asset Manager back to the main window.
pub struct AssetManagerCallbacks {
    /// Returns `true` if a background hardware operation is currently running.
    pub is_busy: Rc<dyn Fn() -> bool>,
    /// Displays an error dialog.
    pub show_error: Rc<dyn Fn(&Error)>,
    /// Displays a toast message.
    pub toast: Rc<dyn Fn(&str)>,
    /// Starts the mandatory pre-write backup + Bank B-only flash flow for the packed `C87A` bytes.
    pub flash_bank_b: Rc<dyn Fn(Vec<u8>)>,
}

/// Controller and widget handles for the standalone **Asset Manager** tab.
pub struct AssetManager {
    /// Root widget added to the main `adw::ViewStack`.
    pub root: adw::PreferencesPage,
    window: adw::ApplicationWindow,
    callbacks: AssetManagerCallbacks,
    library: RefCell<Option<AssetLibrary>>,
    selected_slot_id: RefCell<Option<String>>,
    animation: RefCell<Option<PreviewAnimation>>,
    anim_gen: Cell<u64>,
    updating_controls: Cell<bool>,

    // Library header widgets
    library_row: adw::ActionRow,
    extract_stock_btn: gtk4::Button,
    add_media_btn: gtk4::Button,

    // Budget widgets
    budget_label: gtk4::Label,
    budget_bar: gtk4::ProgressBar,
    budget_warning_label: gtk4::Label,
    flash_bank_b_btn: gtk4::Button,

    // Slot list widgets
    slot_list: gtk4::ListBox,
    empty_slots_label: gtk4::Label,

    // Live 16x12 preview widgets
    preview_area: gtk4::DrawingArea,
    preview_caption: gtk4::Label,

    // Custom slot import option controls
    options_group: adw::PreferencesGroup,
    scale_combo: adw::ComboRow,
    filter_combo: adw::ComboRow,
    encoding_combo: adw::ComboRow,
    max_frames_spin: adw::SpinRow,
}

impl AssetManager {
    /// Builds the **Asset Manager** page and wires all widget signals.
    #[allow(clippy::too_many_lines)]
    pub fn new(window: adw::ApplicationWindow, callbacks: AssetManagerCallbacks) -> Rc<Self> {
        // --- Library group ---
        let open_lib_btn = gtk4::Button::builder().label("Open Library…").valign(gtk4::Align::Center).build();
        let new_lib_btn = gtk4::Button::builder().label("New Library…").valign(gtk4::Align::Center).build();
        let extract_stock_btn = gtk4::Button::builder()
            .label("Extract from Stock…")
            .tooltip_text(
                "Extract Lighting Tables, Key Labels, and stock Display Slots from a Stock Backup or fw 1.13 file",
            )
            .valign(gtk4::Align::Center)
            .build();
        let lib_btns = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();
        lib_btns.append(&open_lib_btn);
        lib_btns.append(&new_lib_btn);
        lib_btns.append(&extract_stock_btn);

        let library_row = adw::ActionRow::builder()
            .title("Local Asset Library")
            .subtitle("Open an existing Asset Library folder, create a new one, or extract from a Stock Backup")
            .build();
        let lib_actions_row =
            adw::PreferencesRow::builder().activatable(false).selectable(false).child(&lib_btns).build();

        let library_group = adw::PreferencesGroup::builder().title("Asset Library").build();
        library_group.add(&library_row);
        library_group.add(&lib_actions_row);

        // --- Budget & Flash Bank B group ---
        let budget_label = gtk4::Label::builder()
            .label("0.0 / 468 KiB (0 / 479,232 B)")
            .halign(gtk4::Align::Start)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let flash_bank_b_btn = gtk4::Button::builder()
            .label("Flash Bank B Assets…")
            .css_classes(["suggested-action"])
            .sensitive(false)
            .valign(gtk4::Align::Center)
            .build();
        let budget_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        budget_top.append(&budget_label);
        budget_top.append(&flash_bank_b_btn);

        let budget_bar = gtk4::ProgressBar::builder().hexpand(true).build();
        let budget_warning_label =
            gtk4::Label::builder().halign(gtk4::Align::Start).wrap(true).visible(false).css_classes(["error"]).build();

        let budget_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        budget_box.append(&budget_top);
        budget_box.append(&budget_bar);
        budget_box.append(&budget_warning_label);

        let budget_frame = gtk4::Frame::builder().child(&budget_box).build();
        let budget_group = adw::PreferencesGroup::builder()
            .title("Bank B Asset Partition Budget")
            .description("Flashes Bank B (0x78000–0xED000) only. Bank A firmware, Vial keymap, BLE pairings, and 0xED000 stay untouched.")
            .build();
        budget_group.add(&budget_frame);

        // --- Display Slots group ---
        let add_media_btn = gtk4::Button::builder()
            .label("Add Media…")
            .icon_name("list-add-symbolic")
            .tooltip_text("Import PNG, GIF, APNG, or JPEG as a 16 × 12 Display Slot")
            .sensitive(false)
            .valign(gtk4::Align::Center)
            .build();
        let slots_group = adw::PreferencesGroup::builder()
            .title("Display Slots")
            .description("Enabled slots are packed in this order. Toggle, reorder, remove, or select a slot to preview and customize.")
            .header_suffix(&add_media_btn)
            .build();

        let slot_list =
            gtk4::ListBox::builder().selection_mode(gtk4::SelectionMode::Single).css_classes(["boxed-list"]).build();
        let empty_slots_label = gtk4::Label::builder()
            .label("Open or create an Asset Library to manage Display Slots.")
            .margin_top(16)
            .margin_bottom(16)
            .css_classes(["dim-label"])
            .build();
        slot_list.set_placeholder(Some(&empty_slots_label));
        slots_group.add(&slot_list);

        // --- Live 16 × 12 Preview group ---
        let preview_area = gtk4::DrawingArea::builder()
            .content_width(320)
            .content_height(240)
            .hexpand(true)
            .halign(gtk4::Align::Center)
            .build();
        let preview_caption = gtk4::Label::builder()
            .label("Select a Display Slot to preview at 16 × 12")
            .halign(gtk4::Align::Center)
            .css_classes(["dim-label"])
            .build();
        let preview_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        preview_box.append(&preview_area);
        preview_box.append(&preview_caption);
        let preview_frame = gtk4::Frame::builder().child(&preview_box).build();

        let preview_group = adw::PreferencesGroup::builder().title("Live 16 × 12 Preview").build();
        preview_group.add(&preview_frame);

        // --- Custom Slot Import Options group ---
        let scale_model = gtk4::StringList::new(&["Fit (letterbox)", "Center-Crop (fill 16 × 12)"]);
        let scale_combo = adw::ComboRow::builder()
            .title("Scaling Mode")
            .subtitle("How non-4:3 images fit onto the 16 × 12 LED matrix")
            .model(&scale_model)
            .build();

        let filter_model = gtk4::StringList::new(&["Smooth (photos and animations)", "Nearest-neighbor (pixel art)"]);
        let filter_combo = adw::ComboRow::builder()
            .title("Downscale Filter")
            .subtitle("Resampling filter used when scaling to 16 × 12")
            .model(&filter_model)
            .build();

        let encoding_model =
            gtk4::StringList::new(&["RGB565 (384 B/frame, default)", "RGB888 (576 B/frame, full 24-bit)"]);
        let encoding_combo = adw::ComboRow::builder()
            .title("Pixel Encoding")
            .subtitle("RGB565 saves 33% space per frame; RGB888 preserves 24-bit colour")
            .model(&encoding_model)
            .build();

        let max_frames_adj = gtk4::Adjustment::new(0.0, 0.0, 512.0, 1.0, 10.0, 0.0);
        let max_frames_spin = adw::SpinRow::builder()
            .title("Max Frames")
            .subtitle("0 = keep all frames; positive values reduce frame count while preserving animation duration")
            .adjustment(&max_frames_adj)
            .numeric(true)
            .build();

        let options_group = adw::PreferencesGroup::builder()
            .title("Custom Slot Import Options")
            .description("Select a custom Display Slot to adjust fit/crop, scaling filter, encoding, or frame count.")
            .visible(false)
            .build();
        options_group.add(&scale_combo);
        options_group.add(&filter_combo);
        options_group.add(&encoding_combo);
        options_group.add(&max_frames_spin);

        let root = adw::PreferencesPage::new();
        root.add(&library_group);
        root.add(&budget_group);
        root.add(&slots_group);
        root.add(&preview_group);
        root.add(&options_group);

        let mgr = Rc::new(Self {
            root,
            window,
            callbacks,
            library: RefCell::new(None),
            selected_slot_id: RefCell::new(None),
            animation: RefCell::new(None),
            anim_gen: Cell::new(0),
            updating_controls: Cell::new(false),
            library_row,
            extract_stock_btn: extract_stock_btn.clone(),
            add_media_btn: add_media_btn.clone(),
            budget_label,
            budget_bar,
            budget_warning_label,
            flash_bank_b_btn: flash_bank_b_btn.clone(),
            slot_list: slot_list.clone(),
            empty_slots_label,
            preview_area: preview_area.clone(),
            preview_caption,
            options_group,
            scale_combo: scale_combo.clone(),
            filter_combo: filter_combo.clone(),
            encoding_combo: encoding_combo.clone(),
            max_frames_spin: max_frames_spin.clone(),
        });

        mgr.wire_draw_func();
        mgr.wire_signals(
            &open_lib_btn,
            &new_lib_btn,
            &extract_stock_btn,
            &add_media_btn,
            &flash_bank_b_btn,
            &slot_list,
            &scale_combo,
            &filter_combo,
            &encoding_combo,
            &max_frames_spin,
        );

        mgr
    }

    /// Loads an existing **Asset Library** directory into the Asset Manager and refreshes all UI state.
    pub fn load_library(self: &Rc<Self>, dir: &Path) {
        match AssetLibrary::open(dir) {
            Ok(lib) => {
                *self.library.borrow_mut() = Some(lib);
                let first_id =
                    self.library.borrow().as_ref().and_then(|l| l.manifest().slots.first().map(|s| s.id.clone()));
                *self.selected_slot_id.borrow_mut() = first_id;
                self.refresh_all();
                (self.callbacks.toast)(&format!("Opened Asset Library: {}", dir.display()));
            }
            Err(e) => (self.callbacks.show_error)(&e),
        }
    }

    /// Updates sensitivity of hardware-touching controls when the main window enters/leaves busy state.
    pub fn sync_busy(self: &Rc<Self>) {
        self.refresh_budget();
    }

    fn wire_draw_func(self: &Rc<Self>) {
        let mgr = Rc::clone(self);
        self.preview_area.set_draw_func(move |_, cr, width, height| {
            let w = f64::from(width.max(1));
            let h = f64::from(height.max(1));

            // Dark keyboard display bezel background
            cr.set_source_rgb(0.05, 0.05, 0.06);
            cr.rectangle(0.0, 0.0, w, h);
            let _ = cr.fill();

            let pad = 10.0;
            let avail_w = (w - pad * 2.0).max(16.0);
            let avail_h = (h - pad * 2.0).max(12.0);
            let cols_f = f64::from(u16::try_from(COLS).unwrap_or(16));
            let rows_f = f64::from(u16::try_from(ROWS).unwrap_or(12));
            let pitch = (avail_w / cols_f).min(avail_h / rows_f);
            let grid_w = pitch * cols_f;
            let grid_h = pitch * rows_f;
            let origin_x = (w - grid_w) / 2.0;
            let origin_y = (h - grid_h) / 2.0;
            let gap = (pitch * 0.14).clamp(1.0, 3.0);
            let led_size = (pitch - gap).max(1.0);

            let anim_guard = mgr.animation.borrow();
            let frame = anim_guard.as_ref().and_then(PreviewAnimation::current_frame);

            for r in 0..ROWS {
                for c in 0..COLS {
                    let rgb = frame.map_or([0, 0, 0], |f| f.pixels[r][c]);
                    if rgb == [0, 0, 0] {
                        cr.set_source_rgb(0.11, 0.11, 0.13);
                    } else {
                        cr.set_source_rgb(
                            f64::from(rgb[0]) / 255.0,
                            f64::from(rgb[1]) / 255.0,
                            f64::from(rgb[2]) / 255.0,
                        );
                    }
                    let x = origin_x + f64::from(u16::try_from(c).unwrap_or(0)) * pitch + gap / 2.0;
                    let y = origin_y + f64::from(u16::try_from(r).unwrap_or(0)) * pitch + gap / 2.0;
                    cr.rectangle(x, y, led_size, led_size);
                    let _ = cr.fill();
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn wire_signals(
        self: &Rc<Self>,
        open_lib_btn: &gtk4::Button,
        new_lib_btn: &gtk4::Button,
        extract_stock_btn: &gtk4::Button,
        add_media_btn: &gtk4::Button,
        flash_bank_b_btn: &gtk4::Button,
        slot_list: &gtk4::ListBox,
        scale_combo: &adw::ComboRow,
        filter_combo: &adw::ComboRow,
        encoding_combo: &adw::ComboRow,
        max_frames_spin: &adw::SpinRow,
    ) {
        let mgr = Rc::clone(self);
        open_lib_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder().title("Open Asset Library Folder").build();
            let mgr2 = Rc::clone(&mgr);
            dialog.select_folder(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    mgr2.load_library(&dir);
                }
            });
        });

        let mgr = Rc::clone(self);
        new_lib_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder().title("Choose Folder for New Asset Library").build();
            let mgr2 = Rc::clone(&mgr);
            dialog.select_folder(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    match AssetLibrary::init_custom_only(&dir) {
                        Ok(lib) => {
                            *mgr2.library.borrow_mut() = Some(lib);
                            *mgr2.selected_slot_id.borrow_mut() = None;
                            mgr2.refresh_all();
                            (mgr2.callbacks.toast)(&format!("Created Asset Library in {}", dir.display()));
                        }
                        Err(e) => (mgr2.callbacks.show_error)(&e),
                    }
                }
            });
        });

        let mgr = Rc::clone(self);
        extract_stock_btn.connect_clicked(move |_| {
            let dialog =
                gtk4::FileDialog::builder().title("Choose Stock Backup (1 MiB) or Vendor fw 1.13 File").build();
            let mgr2 = Rc::clone(&mgr);
            dialog.open(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(source_path) = file.path()
                {
                    mgr2.extract_from_stock_file(&source_path);
                }
            });
        });

        let mgr = Rc::clone(self);
        add_media_btn.connect_clicked(move |_| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Images and Animations (PNG, GIF, APNG, JPEG)"));
            for mime in ["image/png", "image/gif", "image/apng", "image/jpeg"] {
                filter.add_mime_type(mime);
            }
            for pat in ["*.png", "*.PNG", "*.gif", "*.GIF", "*.apng", "*.APNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG"] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title("Add Custom Media (PNG, GIF, APNG, JPEG)")
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let mgr2 = Rc::clone(&mgr);
            dialog.open(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    mgr2.import_media_from_path(&path);
                }
            });
        });

        let mgr = Rc::clone(self);
        flash_bank_b_btn.connect_clicked(move |_| {
            if (mgr.callbacks.is_busy)() {
                return;
            }
            let pack_res = {
                let guard = mgr.library.borrow();
                let Some(lib) = guard.as_ref() else {
                    return;
                };
                lib.pack_asset_partition()
            };
            match pack_res {
                Ok(pack) => (mgr.callbacks.flash_bank_b)(pack),
                Err(e) => (mgr.callbacks.show_error)(&e),
            }
        });

        let mgr = Rc::clone(self);
        slot_list.connect_row_selected(move |_, row| {
            let new_id = row.and_then(|r| {
                let idx = usize::try_from(r.index()).ok()?;
                mgr.library.borrow().as_ref()?.manifest().slots.get(idx).map(|s| s.id.clone())
            });
            *mgr.selected_slot_id.borrow_mut() = new_id;
            mgr.refresh_selected_slot();
        });

        let mgr = Rc::clone(self);
        scale_combo.connect_selected_notify(move |_| mgr.apply_import_options_from_ui());
        let mgr = Rc::clone(self);
        filter_combo.connect_selected_notify(move |_| mgr.apply_import_options_from_ui());
        let mgr = Rc::clone(self);
        encoding_combo.connect_selected_notify(move |_| mgr.apply_import_options_from_ui());
        let mgr = Rc::clone(self);
        max_frames_spin.connect_value_notify(move |_| mgr.apply_import_options_from_ui());
    }

    fn extract_from_stock_file(self: &Rc<Self>, source_path: &Path) {
        let registry = ExtractorRegistry::builtin();
        let has_open_lib = self.library.borrow().is_some();

        if has_open_lib {
            let status_res = {
                let mut guard = self.library.borrow_mut();
                let Some(lib) = guard.as_mut() else {
                    return;
                };
                lib.populate_from_stock_file(source_path, &registry)
            };
            match status_res {
                Ok(ExtractionStatus::Extracted { firmware_version, slot_count, .. }) => {
                    self.refresh_all();
                    (self.callbacks.toast)(&format!(
                        "Extracted {slot_count} Display Slots from stock fw {firmware_version}"
                    ));
                }
                Ok(ExtractionStatus::UnsupportedFirmware { warning, .. }) => {
                    self.show_warning("Unsupported Stock Firmware", &warning);
                }
                Err(e) => (self.callbacks.show_error)(&e),
            }
        } else {
            // No library open yet: ask the user where to create the Asset Library folder.
            let source_owned = source_path.to_path_buf();
            let dialog = gtk4::FileDialog::builder().title("Choose Destination Asset Library Folder").build();
            let mgr = Rc::clone(self);
            dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    match AssetLibrary::extract_from_file(&dir, &source_owned, &registry) {
                        Ok(ExtractResult::Extracted { library, .. }) => {
                            let first_id = library.manifest().slots.first().map(|s| s.id.clone());
                            *mgr.library.borrow_mut() = Some(library);
                            *mgr.selected_slot_id.borrow_mut() = first_id;
                            mgr.refresh_all();
                            (mgr.callbacks.toast)(&format!("Extracted stock assets into {}", dir.display()));
                        }
                        Ok(ExtractResult::Unsupported { warning, .. }) => {
                            mgr.show_warning("Unsupported Stock Firmware", &warning);
                        }
                        Err(e) => (mgr.callbacks.show_error)(&e),
                    }
                }
            });
        }
    }

    fn import_media_from_path(self: &Rc<Self>, path: &Path) {
        let res = {
            let mut guard = self.library.borrow_mut();
            let Some(lib) = guard.as_mut() else {
                return;
            };
            lib.import_media_file(path, None, MediaImportOptions::default())
        };
        match res {
            Ok(entry) => {
                *self.selected_slot_id.borrow_mut() = Some(entry.id.clone());
                self.refresh_all();
                (self.callbacks.toast)(&format!("Imported \"{}\" ({} frame(s))", entry.name, entry.frame_count));
            }
            Err(e) => (self.callbacks.show_error)(&e),
        }
    }

    fn apply_import_options_from_ui(self: &Rc<Self>) {
        if self.updating_controls.get() {
            return;
        }
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let opts = logic::import_options_from_controls(
            self.scale_combo.selected(),
            self.filter_combo.selected(),
            self.encoding_combo.selected(),
            self.max_frames_spin.value(),
        );
        let res = {
            let mut guard = self.library.borrow_mut();
            let Some(lib) = guard.as_mut() else {
                return;
            };
            // Only apply if this slot actually has custom import metadata.
            let is_custom = lib.manifest().slots.iter().any(|s| s.id == slot_id && s.import.is_some());
            if !is_custom {
                return;
            }
            lib.update_slot_import_options(&slot_id, opts)
        };
        match res {
            Ok(_) => {
                self.refresh_all();
            }
            Err(e) => (self.callbacks.show_error)(&e),
        }
    }

    fn refresh_all(self: &Rc<Self>) {
        self.refresh_header();
        self.refresh_slot_list();
        self.refresh_budget();
        self.refresh_selected_slot();
    }

    fn refresh_header(self: &Rc<Self>) {
        let guard = self.library.borrow();
        if let Some(lib) = guard.as_ref() {
            let summary = logic::format_library_summary(lib);
            let subtitle = format!("{} — {summary}", lib.dir().display());
            self.library_row.set_subtitle(&glib::markup_escape_text(&subtitle));
            self.add_media_btn.set_sensitive(true);
            self.extract_stock_btn.set_sensitive(true);
            self.empty_slots_label.set_label("No Display Slots yet. Click 'Add Media…' or 'Extract from Stock…'.");
        } else {
            self.library_row.set_subtitle(
                "Open an existing Asset Library folder, create a new one, or extract from a Stock Backup",
            );
            self.add_media_btn.set_sensitive(false);
            self.empty_slots_label.set_label("Open or create an Asset Library to manage Display Slots.");
        }
    }

    fn refresh_budget(self: &Rc<Self>) {
        let guard = self.library.borrow();
        let busy = (self.callbacks.is_busy)();
        let Some(lib) = guard.as_ref() else {
            self.budget_label.set_label("0.0 / 468 KiB (0 / 479,232 B)");
            self.budget_bar.set_fraction(0.0);
            self.budget_bar.remove_css_class("error");
            self.budget_warning_label.set_visible(false);
            self.flash_bank_b_btn.set_sensitive(false);
            return;
        };

        let summary = lib.budget();
        let display = BudgetDisplay::from_summary(&summary);
        self.budget_label.set_label(&display.headline);
        self.budget_bar.set_fraction(display.fraction);
        if display.can_flash {
            self.budget_bar.remove_css_class("error");
            self.budget_warning_label.set_visible(false);
        } else {
            self.budget_bar.add_css_class("error");
            if let Some(warn) = &display.warning {
                self.budget_warning_label.set_label(warn);
                self.budget_warning_label.set_visible(true);
            }
        }
        self.flash_bank_b_btn.set_sensitive(display.can_flash && !busy);
    }

    #[allow(clippy::too_many_lines)]
    fn refresh_slot_list(self: &Rc<Self>) {
        while let Some(child) = self.slot_list.first_child() {
            self.slot_list.remove(&child);
        }

        let slots = {
            let guard = self.library.borrow();
            let Some(lib) = guard.as_ref() else {
                return;
            };
            lib.manifest().slots.clone()
        };

        let total = slots.len();
        let selected_id = self.selected_slot_id.borrow().clone();
        let mut row_to_select: Option<gtk4::ListBoxRow> = None;

        for (idx, entry) in slots.iter().enumerate() {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&entry.name))
                .subtitle(glib::markup_escape_text(&logic::format_slot_subtitle(entry)))
                .activatable(true)
                .build();

            let enable_switch = gtk4::Switch::builder()
                .active(entry.enabled)
                .valign(gtk4::Align::Center)
                .tooltip_text("Include this Display Slot in Bank B Asset Partition")
                .build();
            let mgr_toggle = Rc::clone(self);
            let id_toggle = entry.id.clone();
            enable_switch.connect_active_notify(move |sw| {
                let active = sw.is_active();
                let res = {
                    let mut guard = mgr_toggle.library.borrow_mut();
                    guard.as_mut().map(|lib| lib.set_slot_enabled(&id_toggle, active))
                };
                if let Some(Err(e)) = res {
                    (mgr_toggle.callbacks.show_error)(&e);
                } else {
                    mgr_toggle.refresh_header();
                    mgr_toggle.refresh_budget();
                }
            });

            let up_btn = gtk4::Button::builder()
                .icon_name("go-up-symbolic")
                .tooltip_text("Move slot up")
                .css_classes(["flat"])
                .valign(gtk4::Align::Center)
                .sensitive(idx > 0)
                .build();
            let mgr_up = Rc::clone(self);
            let id_up = entry.id.clone();
            up_btn.connect_clicked(move |_| {
                if idx == 0 {
                    return;
                }
                let res = {
                    let mut guard = mgr_up.library.borrow_mut();
                    guard.as_mut().map(|lib| lib.move_slot(&id_up, idx - 1))
                };
                match res {
                    Some(Ok(())) => mgr_up.refresh_all(),
                    Some(Err(e)) => (mgr_up.callbacks.show_error)(&e),
                    None => {}
                }
            });

            let down_btn = gtk4::Button::builder()
                .icon_name("go-down-symbolic")
                .tooltip_text("Move slot down")
                .css_classes(["flat"])
                .valign(gtk4::Align::Center)
                .sensitive(idx + 1 < total)
                .build();
            let mgr_down = Rc::clone(self);
            let id_down = entry.id.clone();
            down_btn.connect_clicked(move |_| {
                if idx + 1 >= total {
                    return;
                }
                let res = {
                    let mut guard = mgr_down.library.borrow_mut();
                    guard.as_mut().map(|lib| lib.move_slot(&id_down, idx + 1))
                };
                match res {
                    Some(Ok(())) => mgr_down.refresh_all(),
                    Some(Err(e)) => (mgr_down.callbacks.show_error)(&e),
                    None => {}
                }
            });

            let remove_btn = gtk4::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove Display Slot")
                .css_classes(["flat", "destructive-action"])
                .valign(gtk4::Align::Center)
                .build();
            let mgr_rm = Rc::clone(self);
            let id_rm = entry.id.clone();
            remove_btn.connect_clicked(move |_| {
                let res = {
                    let mut guard = mgr_rm.library.borrow_mut();
                    guard.as_mut().map(|lib| lib.remove_slot(&id_rm))
                };
                match res {
                    Some(Ok(removed)) => {
                        if mgr_rm.selected_slot_id.borrow().as_deref() == Some(id_rm.as_str()) {
                            let next = mgr_rm
                                .library
                                .borrow()
                                .as_ref()
                                .and_then(|l| l.manifest().slots.first().map(|s| s.id.clone()));
                            *mgr_rm.selected_slot_id.borrow_mut() = next;
                        }
                        mgr_rm.refresh_all();
                        (mgr_rm.callbacks.toast)(&format!("Removed \"{}\"", removed.name));
                    }
                    Some(Err(e)) => (mgr_rm.callbacks.show_error)(&e),
                    None => {}
                }
            });

            let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            controls.append(&enable_switch);
            controls.append(&up_btn);
            controls.append(&down_btn);
            controls.append(&remove_btn);
            row.add_suffix(&controls);

            let lb_row: gtk4::ListBoxRow = row.upcast();
            if selected_id.as_deref() == Some(entry.id.as_str()) {
                row_to_select = Some(lb_row.clone());
            }
            self.slot_list.append(&lb_row);
        }

        if let Some(row) = row_to_select {
            self.slot_list.select_row(Some(&row));
        }
    }

    fn refresh_selected_slot(self: &Rc<Self>) {
        // Bump generation to cancel any running animation timer immediately.
        let generation = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(generation);

        let selected_id = self.selected_slot_id.borrow().clone();
        let loaded = {
            let guard = self.library.borrow();
            guard.as_ref().and_then(|lib| {
                let id = selected_id.as_deref()?;
                let entry = lib.manifest().slots.iter().find(|s| s.id == id)?.clone();
                let slot = lib.load_slot(&entry).ok()?;
                Some((entry, slot))
            })
        };

        let Some((entry, slot)) = loaded else {
            *self.animation.borrow_mut() = None;
            self.preview_caption.set_label("Select a Display Slot to preview at 16 × 12");
            self.preview_area.queue_draw();
            self.options_group.set_visible(false);
            return;
        };

        // Populate custom import options if this is a Custom slot.
        if let Some(import_meta) = &entry.import {
            self.updating_controls.set(true);
            self.scale_combo.set_selected(logic::scale_mode_to_index(import_meta.options.scale_mode));
            self.filter_combo.set_selected(logic::filter_to_index(import_meta.options.filter));
            self.encoding_combo.set_selected(logic::encoding_to_index(import_meta.options.encoding));
            self.max_frames_spin.set_value(logic::max_frames_to_spin(import_meta.options.max_frames));
            self.updating_controls.set(false);
            self.options_group.set_visible(true);
        } else {
            self.options_group.set_visible(false);
        }

        let anim = PreviewAnimation::from_slot(&slot);
        let is_animated = anim.is_animated();
        let initial_delay = anim.current_delay_ms();
        self.preview_caption.set_label(&anim.caption());
        *self.animation.borrow_mut() = Some(anim);
        self.preview_area.queue_draw();

        if is_animated && initial_delay > 0 {
            self.schedule_next_frame(generation, initial_delay);
        }
    }

    fn schedule_next_frame(self: &Rc<Self>, expected_gen: u64, delay_ms: u64) {
        let mgr = Rc::clone(self);
        glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
            if mgr.anim_gen.get() != expected_gen {
                return;
            }
            let next_delay = {
                let mut guard = mgr.animation.borrow_mut();
                let Some(anim) = guard.as_mut() else {
                    return;
                };
                anim.advance();
                mgr.preview_caption.set_label(&anim.caption());
                anim.current_delay_ms()
            };
            mgr.preview_area.queue_draw();
            if next_delay > 0 {
                mgr.schedule_next_frame(expected_gen, next_delay);
            }
        });
    }

    fn show_warning(&self, heading: &str, body: &str) {
        let dialog =
            adw::AlertDialog::builder().heading(heading).body(body).default_response("ok").close_response("ok").build();
        dialog.add_response("ok", "OK");
        dialog.present(Some(&self.window));
    }
}

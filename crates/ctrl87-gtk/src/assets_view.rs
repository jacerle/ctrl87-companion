//! Standalone **Asset Manager** page for managing a local **Asset Library**, drag-to-reorder Display Slots,
//! a per-slot detail sub-page with live `16 × 12` preview, typing-reactive speed & custom import options,
//! Bank B budget tracking, and Bank B-only flashing.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ctrl87_core::Error;
use ctrl87_core::asset_library::{
    AssetLibrary, DEFAULT_SPEED_PERCENT, ExtractResult, ExtractionStatus, MAX_SPEED_PERCENT, MIN_SPEED_PERCENT,
};
use ctrl87_core::asset_partition::SlotEncoding;
use ctrl87_core::assets::display::{COLS, ROWS};
use ctrl87_core::assets::extractor::ExtractorRegistry;
use ctrl87_core::assets::media::MediaImportOptions;
use ctrl87_core::assets::recolor::{ColorOverride, RecolorMode, extract_wallpaper_accent_file};
use ctrl87_core::spectrum::{SpectrumStyle, SpectrumThemeConfig};
use gtk4::{gdk, gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::{self, AppState, BudgetDisplay, PreviewAnimation};

const PAGE_TAG_LIST: &str = "list";
const PAGE_TAG_DETAIL: &str = "detail";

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
    /// Notifies the main window of enabled Display Slot names whenever the library loads or changes.
    pub on_slots_changed: Rc<dyn Fn(Vec<String>)>,
}

/// Controller and widget handles for the standalone **Asset Manager** tab.
pub struct AssetManager {
    /// Root navigation view added to the main `adw::ViewStack`.
    pub root: adw::NavigationView,
    detail_page: adw::NavigationPage,
    window: adw::ApplicationWindow,
    callbacks: AssetManagerCallbacks,
    state_path: PathBuf,
    app_state: RefCell<AppState>,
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
    spectrum_group: adw::PreferencesGroup,

    // Detail sub-page widgets: live 16x12 preview
    preview_area: gtk4::DrawingArea,
    preview_caption: gtk4::Label,

    // Detail sub-page widgets: animation behaviour
    playback_group: adw::PreferencesGroup,
    speed_row: adw::ActionRow,
    speed_minus_btn: gtk4::Button,
    speed_plus_btn: gtk4::Button,
    speed_reset_btn: gtk4::Button,
    reactive_speed_switch: adw::SwitchRow,

    // Detail sub-page widgets: colour theme override
    color_group: adw::PreferencesGroup,
    color_row: adw::ActionRow,
    color_button: gtk4::ColorDialogButton,
    reset_color_btn: gtk4::Button,
    recolor_mode_combo: adw::ComboRow,

    // Detail sub-page widgets: custom slot import option controls
    options_group: adw::PreferencesGroup,
    scale_combo: adw::ComboRow,
    filter_combo: adw::ComboRow,
    encoding_combo: adw::ComboRow,
    max_frames_spin: adw::SpinRow,
}

impl AssetManager {
    /// Builds the **Asset Manager** navigation view and wires all widget signals.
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
            .description(
                "Enabled slots are packed in this order. Drag the handle on the left to reorder, \
                 or select a slot to preview and configure.",
            )
            .header_suffix(&add_media_btn)
            .build();

        let slot_list =
            gtk4::ListBox::builder().selection_mode(gtk4::SelectionMode::None).css_classes(["boxed-list"]).build();
        let empty_slots_label = gtk4::Label::builder()
            .label("Open or create an Asset Library to manage Display Slots.")
            .margin_top(16)
            .margin_bottom(16)
            .css_classes(["dim-label"])
            .build();
        slot_list.set_placeholder(Some(&empty_slots_label));
        slots_group.add(&slot_list);

        // --- Audio Visualizations group ---
        let spectrum_group = adw::PreferencesGroup::builder()
            .title("Audio Visualizations")
            .description(
                "Choose the colour theme or character for each live audio spectrum visualizer. \
                 Changes apply live while streaming via the CLI or GNOME Quick Settings extension.",
            )
            .build();
        let spectrum_themes = Rc::new(RefCell::new(SpectrumThemeConfig::load_default()));
        for &style in &SpectrumStyle::CANONICAL {
            let model = gtk4::StringList::new(style.themes());
            let selected = u32::from(spectrum_themes.borrow().theme_for(style));
            let row = adw::ComboRow::builder()
                .title(style.label())
                .subtitle(style.description())
                .model(&model)
                .selected(selected)
                .build();
            let themes_ref = Rc::clone(&spectrum_themes);
            let show_error = Rc::clone(&callbacks.show_error);
            row.connect_selected_notify(move |combo| {
                #[allow(clippy::cast_possible_truncation)]
                let idx = combo.selected() as u8;
                let mut cfg = themes_ref.borrow_mut();
                if cfg.theme_for(style) == idx {
                    return;
                }
                cfg.set_theme(style, idx);
                if let Err(err) = cfg.save_default() {
                    show_error(&err);
                }
            });
            spectrum_group.add(&row);
        }

        let list_prefs = adw::PreferencesPage::new();
        list_prefs.add(&library_group);
        list_prefs.add(&budget_group);
        list_prefs.add(&slots_group);
        list_prefs.add(&spectrum_group);

        let list_page = adw::NavigationPage::builder().tag(PAGE_TAG_LIST).title("Assets").child(&list_prefs).build();

        // --- Detail sub-page: Live 16 × 12 Preview group ---
        let preview_area = gtk4::DrawingArea::builder()
            .content_width(320)
            .content_height(240)
            .hexpand(true)
            .halign(gtk4::Align::Center)
            .build();
        let preview_caption = gtk4::Label::builder()
            .label("16 × 12 LED Matrix Preview")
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

        // --- Detail sub-page: Animation Behaviour group (animations only) ---
        let speed_minus_btn = gtk4::Button::builder()
            .icon_name("list-remove-symbolic")
            .valign(gtk4::Align::Center)
            .tooltip_text("Decrease playback speed by 0.1×")
            .build();
        let speed_plus_btn = gtk4::Button::builder()
            .icon_name("list-add-symbolic")
            .valign(gtk4::Align::Center)
            .tooltip_text("Increase playback speed by 0.1×")
            .build();
        let speed_stepper = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["linked"])
            .valign(gtk4::Align::Center)
            .build();
        speed_stepper.append(&speed_minus_btn);
        speed_stepper.append(&speed_plus_btn);

        let speed_reset_btn = gtk4::Button::builder()
            .label("Reset")
            .valign(gtk4::Align::Center)
            .tooltip_text("Reset playback speed to base speed (× 1.0)")
            .sensitive(false)
            .build();
        let speed_controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        speed_controls.append(&speed_stepper);
        speed_controls.append(&speed_reset_btn);

        let speed_row = adw::ActionRow::builder()
            .title("Playback Speed")
            .subtitle(logic::format_speed_label(DEFAULT_SPEED_PERCENT))
            .build();
        speed_row.add_suffix(&speed_controls);

        let reactive_speed_switch = adw::SwitchRow::builder()
            .title("Typing-Reactive Speed")
            .subtitle(
                "Plays faster the faster you type, scaled from the playback speed above. \
                 Key labels are hidden while active.",
            )
            .build();
        let playback_group = adw::PreferencesGroup::builder().title("Animation Behaviour").visible(false).build();
        playback_group.add(&speed_row);
        playback_group.add(&reactive_speed_switch);

        // --- Detail sub-page: Colour Theme group (RGB565 / RGB888 slots) ---
        let color_dialog = gtk4::ColorDialog::builder().title("Choose Base Colour").with_alpha(false).build();
        let color_button = gtk4::ColorDialogButton::builder()
            .dialog(&color_dialog)
            .valign(gtk4::Align::Center)
            .tooltip_text("Pick a base colour for this Display Slot")
            .build();
        let reset_color_btn = gtk4::Button::builder()
            .label("Reset")
            .valign(gtk4::Align::Center)
            .tooltip_text("Reset to default colours")
            .sensitive(false)
            .build();
        let color_controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        color_controls.append(&color_button);
        color_controls.append(&reset_color_btn);

        let color_row = adw::ActionRow::builder().title("Base Colour").subtitle("Default colours").build();
        color_row.add_suffix(&color_controls);

        let recolor_mode_model =
            gtk4::StringList::new(&["Hue Shift (preserve multi-colour harmony)", "Tint (uniform colour theme)"]);
        let recolor_mode_combo = adw::ComboRow::builder()
            .title("Recolour Mode")
            .subtitle("Hue Shift keeps relative colour contrast; Tint recolours all pixels to one hue")
            .model(&recolor_mode_model)
            .visible(false)
            .build();

        let wallpaper_btn = gtk4::Button::builder()
            .label("Choose Wallpaper…")
            .valign(gtk4::Align::Center)
            .tooltip_text("Extract a vibrant accent colour from a wallpaper image")
            .build();
        let wallpaper_row = adw::ActionRow::builder()
            .title("Match Wallpaper")
            .subtitle("Extract a vibrant accent colour from your wallpaper image (PNG, JPEG, GIF)")
            .build();
        wallpaper_row.add_suffix(&wallpaper_btn);

        let color_group = adw::PreferencesGroup::builder()
            .title("Colour Theme")
            .description("Non-destructively shift colours to match a custom hue or your desktop wallpaper.")
            .visible(false)
            .build();
        color_group.add(&color_row);
        color_group.add(&recolor_mode_combo);
        color_group.add(&wallpaper_row);

        // --- Detail sub-page: Custom Slot Import Options group ---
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
            .title("Custom Import Options")
            .description("Adjust fit/crop, scaling filter, encoding, or frame count from the preserved original media.")
            .visible(false)
            .build();
        options_group.add(&scale_combo);
        options_group.add(&filter_combo);
        options_group.add(&encoding_combo);
        options_group.add(&max_frames_spin);

        // --- Detail sub-page: Removal group ---
        let remove_slot_btn = gtk4::Button::builder()
            .label("Remove")
            .css_classes(["destructive-action"])
            .valign(gtk4::Align::Center)
            .build();
        let remove_row = adw::ActionRow::builder()
            .title("Remove Display Slot")
            .subtitle("Permanently removes this Display Slot from the local Asset Library")
            .build();
        remove_row.add_suffix(&remove_slot_btn);
        let danger_group = adw::PreferencesGroup::new();
        danger_group.add(&remove_row);

        let detail_prefs = adw::PreferencesPage::new();
        detail_prefs.add(&preview_group);
        detail_prefs.add(&playback_group);
        detail_prefs.add(&color_group);
        detail_prefs.add(&options_group);
        detail_prefs.add(&danger_group);

        let detail_header =
            adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
        let detail_toolbar = adw::ToolbarView::new();
        detail_toolbar.add_top_bar(&detail_header);
        detail_toolbar.set_content(Some(&detail_prefs));

        let detail_page =
            adw::NavigationPage::builder().tag(PAGE_TAG_DETAIL).title("Display Slot").child(&detail_toolbar).build();

        let root = adw::NavigationView::new();
        root.add(&list_page);

        let state_path = glib::user_config_dir().join("ctrl87-companion").join("state.json");
        let app_state = AppState::load(&state_path);

        let mgr = Rc::new(Self {
            root,
            detail_page,
            window,
            callbacks,
            state_path,
            app_state: RefCell::new(app_state),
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
            slot_list,
            empty_slots_label,
            spectrum_group,
            preview_area,
            preview_caption,
            playback_group,
            speed_row,
            speed_minus_btn: speed_minus_btn.clone(),
            speed_plus_btn: speed_plus_btn.clone(),
            speed_reset_btn: speed_reset_btn.clone(),
            reactive_speed_switch: reactive_speed_switch.clone(),
            color_group,
            color_row,
            color_button: color_button.clone(),
            reset_color_btn: reset_color_btn.clone(),
            recolor_mode_combo: recolor_mode_combo.clone(),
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
            &speed_minus_btn,
            &speed_plus_btn,
            &speed_reset_btn,
            &reactive_speed_switch,
            &color_button,
            &reset_color_btn,
            &recolor_mode_combo,
            &wallpaper_btn,
            &scale_combo,
            &filter_combo,
            &encoding_combo,
            &max_frames_spin,
            &remove_slot_btn,
        );
        mgr.try_restore_last_library();

        mgr
    }

    /// Attempts to silently re-open the last used **Asset Library** on startup.
    fn try_restore_last_library(self: &Rc<Self>) {
        let last_dir = self.app_state.borrow().library_dir.clone();
        if let Some(dir) = last_dir
            && let Ok(lib) = AssetLibrary::open(&dir)
        {
            *self.library.borrow_mut() = Some(lib);
            self.refresh_all();
        }
    }

    fn update_app_state(&self, update: impl FnOnce(&mut AppState)) {
        let mut state = self.app_state.borrow_mut();
        update(&mut state);
        let _ = state.save(&self.state_path);
    }

    fn apply_initial_folder(dialog: &gtk4::FileDialog, dir: Option<PathBuf>) {
        if let Some(dir) = dir {
            dialog.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
    }

    /// Loads an existing **Asset Library** directory into the Asset Manager and refreshes all UI state.
    pub fn load_library(self: &Rc<Self>, dir: &Path) {
        match AssetLibrary::open(dir) {
            Ok(lib) => {
                *self.library.borrow_mut() = Some(lib);
                self.update_app_state(|s| s.set_library_dir(dir));
                self.close_slot_detail();
                self.refresh_all();
                (self.callbacks.toast)(&format!("Opened Asset Library: {}", dir.display()));
            }
            Err(e) => (self.callbacks.show_error)(&e),
        }
    }

    /// Enables or greys out the Audio Visualizations group based on whether the connected firmware
    /// has `feat-spectrum` compiled in.
    pub fn set_spectrum_available(&self, available: bool) {
        self.spectrum_group.set_sensitive(available);
        self.spectrum_group.set_description(Some(if available {
            "Choose the colour theme or character for each live audio spectrum visualizer. \
             Changes apply live while streaming via the CLI or GNOME Quick Settings extension."
        } else {
            "Disabled in this firmware build (feat-spectrum is turned off)."
        }));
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
        speed_minus_btn: &gtk4::Button,
        speed_plus_btn: &gtk4::Button,
        speed_reset_btn: &gtk4::Button,
        reactive_speed_switch: &adw::SwitchRow,
        color_button: &gtk4::ColorDialogButton,
        reset_color_btn: &gtk4::Button,
        recolor_mode_combo: &adw::ComboRow,
        wallpaper_btn: &gtk4::Button,
        scale_combo: &adw::ComboRow,
        filter_combo: &adw::ComboRow,
        encoding_combo: &adw::ComboRow,
        max_frames_spin: &adw::SpinRow,
        remove_slot_btn: &gtk4::Button,
    ) {
        let mgr = Rc::clone(self);
        self.root.connect_popped(move |_, page| {
            if page.tag().as_deref() == Some(PAGE_TAG_DETAIL) {
                mgr.stop_preview_animation();
                *mgr.selected_slot_id.borrow_mut() = None;
            }
        });

        let mgr = Rc::clone(self);
        open_lib_btn.connect_clicked(move |_| {
            let dialog = gtk4::FileDialog::builder().title("Open Asset Library Folder").build();
            Self::apply_initial_folder(&dialog, mgr.app_state.borrow().library_initial_folder());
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
            Self::apply_initial_folder(&dialog, mgr.app_state.borrow().library_initial_folder());
            let mgr2 = Rc::clone(&mgr);
            dialog.select_folder(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    match AssetLibrary::init_custom_only(&dir) {
                        Ok(lib) => {
                            *mgr2.library.borrow_mut() = Some(lib);
                            mgr2.update_app_state(|s| s.set_library_dir(&dir));
                            mgr2.close_slot_detail();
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
            Self::apply_initial_folder(&dialog, mgr.app_state.borrow().library_initial_folder());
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
            Self::apply_initial_folder(&dialog, mgr.app_state.borrow().media_initial_folder());
            let mgr2 = Rc::clone(&mgr);
            dialog.open(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    mgr2.update_app_state(|s| s.record_media_file(&path));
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
        speed_minus_btn.connect_clicked(move |_| mgr.adjust_speed_steps(-1));
        let mgr = Rc::clone(self);
        speed_plus_btn.connect_clicked(move |_| mgr.adjust_speed_steps(1));
        let mgr = Rc::clone(self);
        speed_reset_btn.connect_clicked(move |_| mgr.reset_speed());

        let mgr = Rc::clone(self);
        reactive_speed_switch.connect_active_notify(move |_| mgr.apply_reactive_speed_from_ui());

        let mgr = Rc::clone(self);
        color_button.connect_rgba_notify(move |_| mgr.apply_color_override_from_ui());
        let mgr = Rc::clone(self);
        recolor_mode_combo.connect_selected_notify(move |_| mgr.apply_color_override_from_ui());
        let mgr = Rc::clone(self);
        reset_color_btn.connect_clicked(move |_| mgr.reset_color_override());
        let mgr = Rc::clone(self);
        wallpaper_btn.connect_clicked(move |_| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Wallpaper Images (PNG, JPEG, GIF)"));
            for mime in ["image/png", "image/jpeg", "image/gif"] {
                filter.add_mime_type(mime);
            }
            for pat in ["*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.gif", "*.GIF"] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title("Choose Wallpaper Image")
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let pics_dir = glib::user_special_dir(glib::UserDirectory::Pictures);
            let user_bg_dir = glib::user_data_dir().join("backgrounds");
            let initial = mgr.app_state.borrow().wallpaper_initial_folder(
                &[Path::new("/usr/share/backgrounds"), Path::new("/usr/share/wallpapers")],
                pics_dir.as_deref(),
                Some(user_bg_dir.as_path()),
            );
            Self::apply_initial_folder(&dialog, initial);
            let mgr2 = Rc::clone(&mgr);
            dialog.open(Some(&mgr.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    mgr2.update_app_state(|s| s.record_wallpaper_file(&path));
                    mgr2.apply_wallpaper_accent_from_path(&path);
                }
            });
        });

        let mgr = Rc::clone(self);
        scale_combo.connect_selected_notify(move |_| mgr.apply_import_options_from_ui());
        let mgr = Rc::clone(self);
        filter_combo.connect_selected_notify(move |_| mgr.apply_import_options_from_ui());
        let mgr = Rc::clone(self);
        encoding_combo.connect_selected_notify(move |_| mgr.apply_import_options_from_ui());
        let mgr = Rc::clone(self);
        max_frames_spin.connect_value_notify(move |_| mgr.apply_import_options_from_ui());

        let mgr = Rc::clone(self);
        remove_slot_btn.connect_clicked(move |_| mgr.remove_selected_slot());
    }

    fn open_slot_detail(self: &Rc<Self>, slot_id: String) {
        *self.selected_slot_id.borrow_mut() = Some(slot_id);
        self.refresh_selected_slot();
        if self.root.visible_page().as_ref() != Some(&self.detail_page) {
            self.root.push(&self.detail_page);
        }
    }

    fn close_slot_detail(self: &Rc<Self>) {
        self.stop_preview_animation();
        *self.selected_slot_id.borrow_mut() = None;
        if self.root.visible_page().as_ref() == Some(&self.detail_page) {
            self.root.pop_to_tag(PAGE_TAG_LIST);
        }
    }

    fn stop_preview_animation(&self) {
        let generation = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(generation);
        *self.animation.borrow_mut() = None;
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
            Self::apply_initial_folder(&dialog, self.app_state.borrow().library_initial_folder());
            let mgr = Rc::clone(self);
            dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(dir) = file.path()
                {
                    match AssetLibrary::extract_from_file(&dir, &source_owned, &registry) {
                        Ok(ExtractResult::Extracted { library, .. }) => {
                            *mgr.library.borrow_mut() = Some(library);
                            mgr.update_app_state(|s| s.set_library_dir(&dir));
                            mgr.close_slot_detail();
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
                self.refresh_all();
                (self.callbacks.toast)(&format!("Imported \"{}\" ({} frame(s))", entry.name, entry.frame_count));
                self.open_slot_detail(entry.id);
            }
            Err(e) => (self.callbacks.show_error)(&e),
        }
    }

    fn adjust_speed_steps(self: &Rc<Self>, delta_steps: i32) {
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().and_then(|lib| {
                let current = lib.manifest().slots.iter().find(|s| s.id == slot_id)?.effective_speed_percent();
                let next = logic::step_speed_percent(current, delta_steps);
                if next == current {
                    return None;
                }
                Some(lib.set_slot_speed_percent(&slot_id, Some(next)))
            })
        };
        match res {
            Some(Ok(_)) => self.refresh_selected_slot(),
            Some(Err(e)) => {
                (self.callbacks.show_error)(&e);
                self.refresh_selected_slot();
            }
            None => {}
        }
    }

    fn reset_speed(self: &Rc<Self>) {
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().map(|lib| lib.set_slot_speed_percent(&slot_id, None))
        };
        match res {
            Some(Ok(_)) => {
                self.refresh_selected_slot();
                (self.callbacks.toast)("Reset to base speed (× 1.0)");
            }
            Some(Err(e)) => (self.callbacks.show_error)(&e),
            None => {}
        }
    }

    fn apply_reactive_speed_from_ui(self: &Rc<Self>) {
        if self.updating_controls.get() {
            return;
        }
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let active = self.reactive_speed_switch.is_active();
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().map(|lib| lib.set_slot_reactive_speed(&slot_id, active))
        };
        match res {
            Some(Ok(_)) => {
                self.refresh_slot_list();
            }
            Some(Err(e)) => {
                (self.callbacks.show_error)(&e);
                self.refresh_selected_slot();
            }
            None => {}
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
            self.reactive_speed_switch.is_active(),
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

    fn apply_color_override_from_ui(self: &Rc<Self>) {
        if self.updating_controls.get() {
            return;
        }
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let rgba = self.color_button.rgba();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let target_rgb = [
            (rgba.red() * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgba.green() * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgba.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
        let mode = if self.recolor_mode_combo.selected() == 1 { RecolorMode::Tint } else { RecolorMode::HueShift };
        let cfg = ColorOverride { target_rgb, mode };
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().map(|lib| lib.set_slot_color_override(&slot_id, Some(cfg)))
        };
        match res {
            Some(Ok(_)) => self.refresh_selected_slot(),
            Some(Err(e)) => {
                (self.callbacks.show_error)(&e);
                self.refresh_selected_slot();
            }
            None => {}
        }
    }

    fn reset_color_override(self: &Rc<Self>) {
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().map(|lib| lib.set_slot_color_override(&slot_id, None))
        };
        match res {
            Some(Ok(_)) => {
                self.refresh_selected_slot();
                (self.callbacks.toast)("Reset to default colours");
            }
            Some(Err(e)) => (self.callbacks.show_error)(&e),
            None => {}
        }
    }

    fn apply_wallpaper_accent_from_path(self: &Rc<Self>, path: &Path) {
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let accent = match extract_wallpaper_accent_file(path) {
            Ok(rgb) => rgb,
            Err(e) => {
                (self.callbacks.show_error)(&e);
                return;
            }
        };
        let mode = if self.recolor_mode_combo.selected() == 1 { RecolorMode::Tint } else { RecolorMode::HueShift };
        let cfg = ColorOverride { target_rgb: accent, mode };
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().map(|lib| lib.set_slot_color_override(&slot_id, Some(cfg)))
        };
        match res {
            Some(Ok(_)) => {
                self.refresh_selected_slot();
                (self.callbacks.toast)(&format!("Matched wallpaper accent {}", cfg.hex()));
            }
            Some(Err(e)) => (self.callbacks.show_error)(&e),
            None => {}
        }
    }

    fn remove_selected_slot(self: &Rc<Self>) {
        let Some(slot_id) = self.selected_slot_id.borrow().clone() else {
            return;
        };
        let res = {
            let mut guard = self.library.borrow_mut();
            guard.as_mut().map(|lib| lib.remove_slot(&slot_id))
        };
        match res {
            Some(Ok(removed)) => {
                self.close_slot_detail();
                self.refresh_all();
                (self.callbacks.toast)(&format!("Removed \"{}\"", removed.name));
            }
            Some(Err(e)) => (self.callbacks.show_error)(&e),
            None => {}
        }
    }

    fn refresh_all(self: &Rc<Self>) {
        self.refresh_header();
        self.refresh_slot_list();
        self.refresh_budget();
        let names = self
            .library
            .borrow()
            .as_ref()
            .map(|lib| lib.manifest().slots.iter().filter(|s| s.enabled).map(|s| s.name.clone()).collect())
            .unwrap_or_default();
        (self.callbacks.on_slots_changed)(names);
        if self.selected_slot_id.borrow().is_some() {
            self.refresh_selected_slot();
        }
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

        for (idx, entry) in slots.iter().enumerate() {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&entry.name))
                .subtitle(glib::markup_escape_text(&logic::format_slot_subtitle(entry)))
                .activatable(true)
                .build();

            // Left prefix: drag handle for click-and-drag reordering.
            let drag_handle = gtk4::Image::builder()
                .icon_name("list-drag-handle-symbolic")
                .css_classes(["dim-label"])
                .valign(gtk4::Align::Center)
                .tooltip_text("Drag to reorder")
                .build();
            drag_handle.set_cursor_from_name(Some("grab"));

            let drag_source = gtk4::DragSource::builder().actions(gdk::DragAction::MOVE).build();
            let id_drag = entry.id.clone();
            drag_source.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&id_drag.to_value())));
            let row_for_icon = row.clone();
            drag_source.connect_drag_begin(move |src, _| {
                let paintable = gtk4::WidgetPaintable::new(Some(&row_for_icon));
                src.set_icon(Some(&paintable), 0, 0);
            });
            drag_handle.add_controller(drag_source);
            row.add_prefix(&drag_handle);

            // Drop target on the row to receive reordered slots.
            let drop_target = gtk4::DropTarget::new(String::static_type(), gdk::DragAction::MOVE);
            let mgr_drop = Rc::clone(self);
            let target_id = entry.id.clone();
            drop_target.connect_drop(move |_, value, _, _| {
                let Ok(dragged_id) = value.get::<String>() else {
                    return false;
                };
                if dragged_id == target_id {
                    return false;
                }
                let res = {
                    let mut guard = mgr_drop.library.borrow_mut();
                    guard.as_mut().map(|lib| lib.move_slot(&dragged_id, idx))
                };
                match res {
                    Some(Ok(())) => {
                        mgr_drop.refresh_all();
                        true
                    }
                    Some(Err(e)) => {
                        (mgr_drop.callbacks.show_error)(&e);
                        false
                    }
                    None => false,
                }
            });
            row.add_controller(drop_target);

            // Right suffix: enable switch + sub-page navigation chevron.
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

            let chevron = gtk4::Image::builder()
                .icon_name("go-next-symbolic")
                .css_classes(["dim-label"])
                .valign(gtk4::Align::Center)
                .build();

            let suffix = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            suffix.append(&enable_switch);
            suffix.append(&chevron);
            row.add_suffix(&suffix);

            let mgr_open = Rc::clone(self);
            let id_open = entry.id.clone();
            row.connect_activated(move |_| {
                mgr_open.open_slot_detail(id_open.clone());
            });

            self.slot_list.append(&row);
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
                let default_rgb = lib.slot_default_color(&entry);
                Some((entry, slot, default_rgb))
            })
        };

        let Some((entry, slot, default_rgb)) = loaded else {
            *self.animation.borrow_mut() = None;
            self.detail_page.set_title("Display Slot");
            self.preview_caption.set_label("No preview");
            self.preview_area.queue_draw();
            self.playback_group.set_visible(false);
            self.color_group.set_visible(false);
            self.options_group.set_visible(false);
            return;
        };

        self.detail_page.set_title(&entry.name);

        // Populate controls without firing change handlers.
        self.updating_controls.set(true);
        let is_animated = entry.is_animated();
        let speed_pct = entry.effective_speed_percent();
        self.speed_row.set_subtitle(&logic::format_speed_label(speed_pct));
        self.speed_minus_btn.set_sensitive(speed_pct > MIN_SPEED_PERCENT);
        self.speed_plus_btn.set_sensitive(speed_pct < MAX_SPEED_PERCENT);
        self.speed_reset_btn.set_sensitive(speed_pct != DEFAULT_SPEED_PERCENT);
        self.reactive_speed_switch.set_active(entry.is_reactive_speed());
        self.playback_group.set_visible(is_animated);

        let supports_color = entry.encoding != SlotEncoding::Mono;
        self.color_group.set_visible(supports_color);
        if supports_color {
            let display_rgb = entry.color_override.map(|c| c.target_rgb).or(default_rgb).unwrap_or([220, 40, 40]);
            self.color_button.set_rgba(&gdk::RGBA::new(
                f32::from(display_rgb[0]) / 255.0,
                f32::from(display_rgb[1]) / 255.0,
                f32::from(display_rgb[2]) / 255.0,
                1.0,
            ));
            if let Some(cfg) = entry.color_override {
                self.color_row.set_subtitle(&format!("Custom base colour ({})", cfg.hex()));
                self.reset_color_btn.set_sensitive(true);
                self.recolor_mode_combo.set_selected(u32::from(cfg.mode == RecolorMode::Tint));
                self.recolor_mode_combo.set_visible(true);
            } else {
                self.color_row.set_subtitle("Default colours");
                self.reset_color_btn.set_sensitive(false);
                self.recolor_mode_combo.set_selected(0);
                self.recolor_mode_combo.set_visible(false);
            }
        }

        if let Some(import_meta) = &entry.import {
            self.scale_combo.set_selected(logic::scale_mode_to_index(import_meta.options.scale_mode));
            self.filter_combo.set_selected(logic::filter_to_index(import_meta.options.filter));
            self.encoding_combo.set_selected(logic::encoding_to_index(import_meta.options.encoding));
            self.max_frames_spin.set_value(logic::max_frames_to_spin(import_meta.options.max_frames));
            self.options_group.set_visible(true);
        } else {
            self.options_group.set_visible(false);
        }
        self.updating_controls.set(false);

        let anim = PreviewAnimation::from_slot(&slot);
        let anim_plays = anim.is_animated();
        let initial_delay = anim.current_delay_ms();
        self.preview_caption.set_label(&anim.caption());
        *self.animation.borrow_mut() = Some(anim);
        self.preview_area.queue_draw();

        if anim_plays && initial_delay > 0 {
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

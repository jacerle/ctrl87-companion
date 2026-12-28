//! Live **Configuration** page for reading and updating Ctrl87 keyboard settings over CDC-ACM.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use ctrl87_core::Error;
use ctrl87_core::config::{
    BACKLIGHT_MAX_LEVEL, BacklightConfig, BatteryStatus, CrashLogStatus, DEEP_SLEEP_DEFAULT_SECS, DEEP_SLEEP_MAX_SECS,
    DEEP_SLEEP_MIN_SECS, DISPLAY_MAX_LEVEL, DeepSleep, DisplayConfig, IDLE_DIM_DEFAULT_SECS, IDLE_DIM_PCT_DEFAULT,
    IDLE_DIM_PCT_MAX, IDLE_DIM_PCT_MIN, IDLE_OFF_DEFAULT_SECS, KeyboardConfig, LOGO_MAX_LEVEL, LightingIdleConfig,
    LogoConfig, LogoMode, SlowSleepMode, WirelessStatus, ZoneColour,
};
use ctrl87_core::device::DeviceState;
use ctrl87_core::key_layout::PRESET_COLOURS;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::{
    ConfigControlsState, ConfigRememberedValues, ConfigViewState, DEEP_SLEEP_SUBTITLE, DISPLAY_LABELS_SUBTITLE,
    SPEED_LABELS, WIRELESS_OUTPUT_LABELS, combo_to_wireless_output, format_brightness_level, ui_speed_to_firmware,
};
use crate::worker::{self, UiEvent};

const SPIN_DEBOUNCE: Duration = Duration::from_millis(250);
const SPIN_COUNT: usize = 7;

#[derive(Clone, Copy)]
enum SpinKind {
    DisplayLevel = 0,
    LogoLevel = 1,
    BacklightLevel = 2,
    DeepSleepTimeout = 3,
    LightingDimSecs = 4,
    LightingDimPct = 5,
    LightingOffSecs = 6,
}

/// Builds an Adwaita `ActionRow` containing a stepped horizontal `GtkScale` (`0..=max_level`) with bottom tick marks
/// and a fixed-width numeric readout (`"Off"`, `"1"`..`"10"`).
fn build_brightness_slider_row(
    title: &str,
    subtitle: &str,
    initial: u8,
    max_level: u8,
) -> (adw::ActionRow, gtk4::Scale, gtk4::Label) {
    let adj = gtk4::Adjustment::new(f64::from(initial), 0.0, f64::from(max_level), 1.0, 2.0, 0.0);
    let scale = gtk4::Scale::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .adjustment(&adj)
        .digits(0)
        .round_digits(0)
        .draw_value(false)
        .width_request(180)
        .valign(gtk4::Align::Center)
        .build();
    for step in 0..=max_level {
        scale.add_mark(f64::from(step), gtk4::PositionType::Bottom, None);
    }
    let value_label = gtk4::Label::builder()
        .label(format_brightness_level(initial))
        .width_chars(3)
        .xalign(1.0)
        .css_classes(["dim-label", "numeric"])
        .valign(gtk4::Align::Center)
        .build();
    let suffix =
        gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).valign(gtk4::Align::Center).build();
    suffix.append(&scale);
    suffix.append(&value_label);

    let row = adw::ActionRow::builder().title(title).subtitle(subtitle).sensitive(false).build();
    row.add_suffix(&suffix);
    (row, scale, value_label)
}

/// Controller and widget handles for the **Configuration** tab.
pub struct ConfigView {
    /// Root preferences page added to the main `adw::ViewStack`.
    pub root: adw::PreferencesPage,
    parent: adw::ApplicationWindow,
    tx: Sender<UiEvent>,
    on_toast: Rc<dyn Fn(&str)>,
    on_open_per_key: RefCell<Option<Rc<dyn Fn()>>>,
    state: RefCell<ConfigViewState>,
    confirmed: RefCell<Option<KeyboardConfig>>,
    pending_writes: Cell<u32>,
    remembered: Cell<ConfigRememberedValues>,
    slot_names: RefCell<Vec<String>>,
    last_slot_count: Cell<Option<u8>>,
    global_busy: Cell<bool>,
    updating_controls: Cell<bool>,
    spin_gens: Cell<[u64; SPIN_COUNT]>,
    spin_active: Cell<[bool; SPIN_COUNT]>,
    pending_debounces: Cell<u32>,

    // Loading indicator shown while reading live keyboard configuration
    loading_group: adw::PreferencesGroup,
    loading_spinner: gtk4::Spinner,

    // Battery & Wireless (Issue #6)
    battery_row: adw::ActionRow,
    battery_icon: gtk4::Image,
    battery_refresh_btn: gtk4::Button,
    wireless_output_combo: adw::ComboRow,
    pair_radio_btn: gtk4::Button,
    pair_bt_btns: [gtk4::Button; 3],

    // Display (Issue #2)
    display_on_row: adw::SwitchRow,
    display_slot_combo: adw::ComboRow,
    display_level_row: adw::ActionRow,
    display_level_scale: gtk4::Scale,
    display_level_label: gtk4::Label,
    display_speed_combo: adw::ComboRow,
    display_rainbow_row: adw::SwitchRow,
    display_colour_combo: adw::ComboRow,
    display_labels_row: adw::SwitchRow,

    // Esc Logo LEDs (Issue #3)
    logo_on_row: adw::SwitchRow,
    logo_mode_combo: adw::ComboRow,
    logo_level_row: adw::ActionRow,
    logo_level_scale: gtk4::Scale,
    logo_level_label: gtk4::Label,
    logo_speed_combo: adw::ComboRow,
    logo_rainbow_row: adw::SwitchRow,
    logo_colour_combo: adw::ComboRow,

    // Key Backlight (Issue #5)
    backlight_on_row: adw::SwitchRow,
    backlight_level_row: adw::ActionRow,
    backlight_level_scale: gtk4::Scale,
    backlight_level_label: gtk4::Label,
    per_key_row: adw::ActionRow,

    // Power & Sleep (Issue #4)
    deep_sleep_switch: adw::SwitchRow,
    deep_sleep_timeout_spin: adw::SpinRow,
    lighting_dim_switch: adw::SwitchRow,
    lighting_dim_spin: adw::SpinRow,
    lighting_dim_pct_spin: adw::SpinRow,
    lighting_off_switch: adw::SwitchRow,
    lighting_off_spin: adw::SpinRow,
    slow_sleep_combo: adw::ComboRow,

    // Maintenance & Diagnostics (Issue #7)
    crash_row: adw::ActionRow,
    crash_icon: gtk4::Image,
    crash_view_btn: gtk4::Button,
    keymap_reset_btn: gtk4::Button,
}

fn preset_colour_model() -> gtk4::StringList {
    let names: Vec<&str> = PRESET_COLOURS.iter().map(|c| c.name).collect();
    gtk4::StringList::new(&names)
}

fn logo_mode_model() -> gtk4::StringList {
    let names: Vec<&str> = LogoMode::ALL.iter().map(|m| m.label()).collect();
    gtk4::StringList::new(&names)
}

fn slow_sleep_model() -> gtk4::StringList {
    let names: Vec<&str> = SlowSleepMode::ALL.iter().map(|m| m.label()).collect();
    gtk4::StringList::new(&names)
}

impl ConfigView {
    /// Builds the **Configuration** page and wires its interactive controls.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new(parent: &adw::ApplicationWindow, tx: Sender<UiEvent>, on_toast: Rc<dyn Fn(&str)>) -> Rc<Self> {
        // --- Loading status group ---
        let loading_spinner = gtk4::Spinner::builder().spinning(true).valign(gtk4::Align::Center).build();
        let loading_row = adw::ActionRow::builder()
            .title("Reading keyboard settings…")
            .subtitle("Waiting for keyboard console response")
            .build();
        loading_row.add_prefix(&loading_spinner);
        let loading_group = adw::PreferencesGroup::new();
        loading_group.add(&loading_row);

        // --- Battery & Wireless group (Issue #6) ---
        let battery_icon =
            gtk4::Image::builder().icon_name("battery-missing-symbolic").valign(gtk4::Align::Center).build();
        let battery_refresh_btn = gtk4::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Refresh battery status")
            .css_classes(["flat"])
            .valign(gtk4::Align::Center)
            .sensitive(false)
            .build();
        let battery_row = adw::ActionRow::builder().title("Battery").subtitle("Unavailable").build();
        battery_row.add_prefix(&battery_icon);
        battery_row.add_suffix(&battery_refresh_btn);

        let wireless_output_combo = adw::ComboRow::builder()
            .title("Active Output")
            .subtitle("Choose where keystrokes are sent")
            .model(&gtk4::StringList::new(&WIRELESS_OUTPUT_LABELS))
            .sensitive(false)
            .build();

        let pair_radio_btn =
            gtk4::Button::builder().label("Pair…").valign(gtk4::Align::Center).sensitive(false).build();
        let pair_radio_row =
            adw::ActionRow::builder().title("2.4 GHz Dongle").subtitle("Start wireless dongle pairing mode").build();
        pair_radio_row.add_suffix(&pair_radio_btn);

        let bt_expander = adw::ExpanderRow::builder()
            .title("Bluetooth Pairing")
            .subtitle("Clear an existing bond and enter pairing mode for a slot")
            .build();
        let pair_bt_btns: [gtk4::Button; 3] = std::array::from_fn(|i| {
            let slot = i + 1;
            let btn = gtk4::Button::builder().label("Re-pair…").valign(gtk4::Align::Center).sensitive(false).build();
            let row = adw::ActionRow::builder()
                .title(format!("Bluetooth {slot}"))
                .subtitle(format!("Clear bond and advertise on BT slot {slot}"))
                .build();
            row.add_suffix(&btn);
            bt_expander.add_row(&row);
            btn
        });

        let wireless_group = adw::PreferencesGroup::builder().title("Battery &amp; Wireless").build();
        wireless_group.add(&battery_row);
        wireless_group.add(&wireless_output_combo);
        wireless_group.add(&pair_radio_row);
        wireless_group.add(&bt_expander);

        // --- Display group (Issue #2) ---
        let display_on_row = adw::SwitchRow::builder()
            .title("Display")
            .subtitle("Turn the 16 × 12 dot-matrix display on or off")
            .sensitive(false)
            .build();
        let display_slot_combo = adw::ComboRow::builder()
            .title("Animation")
            .subtitle("Active slot from the Bank B Asset Partition")
            .model(&gtk4::StringList::new(&["Off (Blank)"]))
            .sensitive(false)
            .build();
        let (display_level_row, display_level_scale, display_level_label) = build_brightness_slider_row(
            "Brightness",
            "Perceptual display brightness (Off, 1–10); also dims status popups",
            8,
            DISPLAY_MAX_LEVEL,
        );
        let display_speed_combo = adw::ComboRow::builder()
            .title("Animation Speed")
            .subtitle("Global playback speed multiplier (ignored by typing-reactive animations)")
            .model(&gtk4::StringList::new(&SPEED_LABELS))
            .sensitive(false)
            .build();
        let display_rainbow_row = adw::SwitchRow::builder()
            .title("Rainbow Colour")
            .subtitle("Cycle hues on Key Labels and monochrome animations (such as Blinking Eyes)")
            .sensitive(false)
            .build();
        let display_colour_combo = adw::ComboRow::builder()
            .title("Colour")
            .subtitle("Fixed colour for Key Labels and monochrome animations when Rainbow Colour is off")
            .model(&preset_colour_model())
            .sensitive(false)
            .build();
        let display_labels_row = adw::SwitchRow::builder()
            .title("Show Key Labels on Display")
            .subtitle(DISPLAY_LABELS_SUBTITLE)
            .sensitive(false)
            .build();

        let display_group = adw::PreferencesGroup::builder().title("Display").build();
        display_group.add(&display_on_row);
        display_group.add(&display_slot_combo);
        display_group.add(&display_level_row);
        display_group.add(&display_speed_combo);
        display_group.add(&display_rainbow_row);
        display_group.add(&display_colour_combo);
        display_group.add(&display_labels_row);

        // --- Esc Logo LEDs group (Issue #3) ---
        let logo_on_row = adw::SwitchRow::builder()
            .title("Esc Logo Lights")
            .subtitle("Control the five LEDs beside the Esc key")
            .sensitive(false)
            .build();
        let logo_mode_combo =
            adw::ComboRow::builder().title("Effect").model(&logo_mode_model()).sensitive(false).build();
        let (logo_level_row, logo_level_scale, logo_level_label) =
            build_brightness_slider_row("Brightness", "Perceptual Esc logo brightness (Off, 1–10)", 7, LOGO_MAX_LEVEL);
        let logo_speed_combo = adw::ComboRow::builder()
            .title("Speed")
            .model(&gtk4::StringList::new(&SPEED_LABELS))
            .sensitive(false)
            .build();
        let logo_rainbow_row = adw::SwitchRow::builder().title("Rainbow Colour").sensitive(false).build();
        let logo_colour_combo =
            adw::ComboRow::builder().title("Colour").model(&preset_colour_model()).sensitive(false).build();

        let logo_group = adw::PreferencesGroup::builder().title("Esc Logo LEDs").build();
        logo_group.add(&logo_on_row);
        logo_group.add(&logo_mode_combo);
        logo_group.add(&logo_level_row);
        logo_group.add(&logo_speed_combo);
        logo_group.add(&logo_rainbow_row);
        logo_group.add(&logo_colour_combo);

        // --- Backlight group (Issue #5) ---
        let backlight_on_row = adw::SwitchRow::builder()
            .title("Key Backlight")
            .subtitle("Turn per-key RGB backlighting on or off")
            .sensitive(false)
            .build();
        let (backlight_level_row, backlight_level_scale, backlight_level_label) = build_brightness_slider_row(
            "Brightness",
            "Perceptual key backlight brightness (Off, 1–10)",
            7,
            BACKLIGHT_MAX_LEVEL,
        );
        let per_key_row = adw::ActionRow::builder()
            .title("Per-Key Static Colours")
            .subtitle("Edit and save custom per-key RGB colours")
            .activatable(true)
            .sensitive(false)
            .build();
        per_key_row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
        let backlight_group = adw::PreferencesGroup::builder().title("Backlight").build();
        backlight_group.add(&backlight_on_row);
        backlight_group.add(&backlight_level_row);
        backlight_group.add(&per_key_row);

        // --- Power & Sleep group (Issue #4) ---
        let deep_sleep_switch = adw::SwitchRow::builder()
            .title("Automatic Deep Sleep")
            .subtitle(DEEP_SLEEP_SUBTITLE)
            .sensitive(false)
            .build();
        let timeout_adj = gtk4::Adjustment::new(
            f64::from(DEEP_SLEEP_DEFAULT_SECS),
            f64::from(DEEP_SLEEP_MIN_SECS),
            f64::from(DEEP_SLEEP_MAX_SECS),
            10.0,
            60.0,
            0.0,
        );
        let deep_sleep_timeout_spin = adw::SpinRow::builder()
            .title("Idle Timeout (seconds)")
            .subtitle("Time without a key press before entering deep sleep (10–3600 s)")
            .adjustment(&timeout_adj)
            .climb_rate(1.0)
            .snap_to_ticks(true)
            .numeric(true)
            .sensitive(false)
            .build();

        let lighting_dim_switch = adw::SwitchRow::builder()
            .title("Dim Lighting When Idle")
            .subtitle("Fade backlight and display after inactivity")
            .sensitive(false)
            .build();
        let dim_adj = gtk4::Adjustment::new(
            f64::from(IDLE_DIM_DEFAULT_SECS),
            f64::from(DEEP_SLEEP_MIN_SECS),
            f64::from(DEEP_SLEEP_MAX_SECS),
            10.0,
            60.0,
            0.0,
        );
        let lighting_dim_spin = adw::SpinRow::builder()
            .title("Dim After (seconds)")
            .adjustment(&dim_adj)
            .snap_to_ticks(true)
            .numeric(true)
            .sensitive(false)
            .build();
        let dim_pct_adj = gtk4::Adjustment::new(
            f64::from(IDLE_DIM_PCT_DEFAULT),
            f64::from(IDLE_DIM_PCT_MIN),
            f64::from(IDLE_DIM_PCT_MAX),
            5.0,
            10.0,
            0.0,
        );
        let lighting_dim_pct_spin = adw::SpinRow::builder()
            .title("Dimmed Brightness (%)")
            .adjustment(&dim_pct_adj)
            .snap_to_ticks(true)
            .numeric(true)
            .sensitive(false)
            .build();
        let lighting_off_switch = adw::SwitchRow::builder()
            .title("Turn Off Lighting When Idle")
            .subtitle("Switch off backlight and display after extended inactivity")
            .sensitive(false)
            .build();
        let off_adj = gtk4::Adjustment::new(
            f64::from(IDLE_OFF_DEFAULT_SECS),
            f64::from(DEEP_SLEEP_MIN_SECS),
            f64::from(DEEP_SLEEP_MAX_SECS),
            10.0,
            60.0,
            0.0,
        );
        let lighting_off_spin = adw::SpinRow::builder()
            .title("Turn Off After (seconds)")
            .adjustment(&off_adj)
            .snap_to_ticks(true)
            .numeric(true)
            .sensitive(false)
            .build();

        let slow_sleep_combo = adw::ComboRow::builder()
            .title("Idle Clock Scaling")
            .subtitle("Low-level SoC clock reduction while idle")
            .model(&slow_sleep_model())
            .sensitive(false)
            .build();
        let adv_power_expander = adw::ExpanderRow::builder()
            .title("Advanced Power Saving")
            .subtitle("Low-level SoC idle clock scaling")
            .build();
        adv_power_expander.add_row(&slow_sleep_combo);

        let power_group = adw::PreferencesGroup::builder().title("Power &amp; Sleep").build();
        power_group.add(&deep_sleep_switch);
        power_group.add(&deep_sleep_timeout_spin);
        power_group.add(&lighting_dim_switch);
        power_group.add(&lighting_dim_spin);
        power_group.add(&lighting_dim_pct_spin);
        power_group.add(&lighting_off_switch);
        power_group.add(&lighting_off_spin);
        power_group.add(&adv_power_expander);

        // --- Maintenance & Diagnostics group (Issue #7) ---
        let crash_icon =
            gtk4::Image::builder().icon_name("dialog-information-symbolic").valign(gtk4::Align::Center).build();
        let crash_view_btn =
            gtk4::Button::builder().label("View…").valign(gtk4::Align::Center).sensitive(false).build();
        let crash_row = adw::ActionRow::builder().title("Crash Log").subtitle("Unavailable").build();
        crash_row.add_prefix(&crash_icon);
        crash_row.add_suffix(&crash_view_btn);

        let keymap_reset_btn = gtk4::Button::builder()
            .label("Reset…")
            .css_classes(["destructive-action"])
            .valign(gtk4::Align::Center)
            .sensitive(false)
            .build();
        let keymap_reset_row = adw::ActionRow::builder()
            .title("Reset Keymap &amp; Vial Settings")
            .subtitle("Erase stored layers, macros, combos, tap-dance, and Vial settings")
            .build();
        keymap_reset_row.add_suffix(&keymap_reset_btn);

        let maint_group = adw::PreferencesGroup::builder().title("Maintenance &amp; Diagnostics").build();
        maint_group.add(&crash_row);
        maint_group.add(&keymap_reset_row);

        let root = adw::PreferencesPage::new();
        root.add(&loading_group);
        root.add(&wireless_group);
        root.add(&display_group);
        root.add(&logo_group);
        root.add(&backlight_group);
        root.add(&power_group);
        root.add(&maint_group);

        let view = Rc::new(Self {
            root,
            parent: parent.clone(),
            tx,
            on_toast,
            on_open_per_key: RefCell::new(None),
            state: RefCell::new(ConfigViewState::Loading),
            confirmed: RefCell::new(None),
            pending_writes: Cell::new(0),
            remembered: Cell::new(ConfigRememberedValues::default()),
            slot_names: RefCell::new(Vec::new()),
            last_slot_count: Cell::new(None),
            global_busy: Cell::new(false),
            updating_controls: Cell::new(false),
            spin_gens: Cell::new([0; SPIN_COUNT]),
            spin_active: Cell::new([false; SPIN_COUNT]),
            pending_debounces: Cell::new(0),
            loading_group,
            loading_spinner,
            battery_row,
            battery_icon,
            battery_refresh_btn,
            wireless_output_combo,
            pair_radio_btn,
            pair_bt_btns,
            display_on_row,
            display_slot_combo,
            display_level_row,
            display_level_scale,
            display_level_label,
            display_speed_combo,
            display_rainbow_row,
            display_colour_combo,
            display_labels_row,
            logo_on_row,
            logo_mode_combo,
            logo_level_row,
            logo_level_scale,
            logo_level_label,
            logo_speed_combo,
            logo_rainbow_row,
            logo_colour_combo,
            backlight_on_row,
            backlight_level_row,
            backlight_level_scale,
            backlight_level_label,
            per_key_row,
            deep_sleep_switch,
            deep_sleep_timeout_spin,
            lighting_dim_switch,
            lighting_dim_spin,
            lighting_dim_pct_spin,
            lighting_off_switch,
            lighting_off_spin,
            slow_sleep_combo,
            crash_row,
            crash_icon,
            crash_view_btn,
            keymap_reset_btn,
        });

        view.connect_controls();
        view.sync_ui();
        view
    }

    /// Connects a callback invoked when the user clicks **Per-Key Static Colours**.
    pub fn connect_open_per_key(&self, f: impl Fn() + 'static) {
        *self.on_open_per_key.borrow_mut() = Some(Rc::new(f));
    }

    /// Updates friendly Asset Library slot names used to label Bank B animation slots (`Slot 1`, `Slot 2`, …).
    pub fn set_library_slot_names(&self, names: Vec<String>) {
        *self.slot_names.borrow_mut() = names;
        self.last_slot_count.set(None); // force combo model rebuild
        self.sync_ui();
    }

    /// Transitions the view into the `Loading` state while detection or config read runs.
    pub fn set_loading(&self) {
        self.cancel_all_debounces();
        self.pending_writes.set(0);
        *self.confirmed.borrow_mut() = None;
        *self.state.borrow_mut() = ConfigViewState::Loading;
        self.sync_ui();
    }

    /// Updates global busy state (e.g. during flash or backup operations) and re-syncs control sensitivity.
    pub fn set_global_busy(&self, busy: bool) {
        self.global_busy.set(busy);
        self.sync_ui();
    }

    /// Updates the view state from a `device::detect()` result.
    pub fn on_detection(&self, result: &Result<DeviceState, Error>) {
        self.cancel_all_debounces();
        self.pending_writes.set(0);
        *self.confirmed.borrow_mut() = None;
        *self.state.borrow_mut() = ConfigViewState::from_detection(result);
        self.sync_ui();
    }

    /// Applies the result of `config::read_config()`.
    pub fn on_config_loaded(&self, result: Result<KeyboardConfig, Error>) {
        self.cancel_all_debounces();
        self.pending_writes.set(0);
        match result {
            Ok(config) => {
                self.update_remembered_from_config(&config);
                *self.confirmed.borrow_mut() = Some(config.clone());
                *self.state.borrow_mut() = ConfigViewState::Ready { config, applying: false };
            }
            Err(e) => {
                *self.confirmed.borrow_mut() = None;
                *self.state.borrow_mut() =
                    ConfigViewState::Unavailable { reason: format!("Failed to read keyboard configuration: {e}") };
            }
        }
        self.sync_ui();
    }

    /// Applies the result of `config::set_display_key_labels()`.
    pub fn on_display_labels_saved(&self, result: Result<bool, Error>) -> Result<bool, Error> {
        self.finish_live_write(|config| {
            if let Ok(enabled) = &result {
                config.display_key_labels = Some(*enabled);
                if let Some(d) = &mut config.display {
                    d.key_labels = *enabled;
                }
            }
        });
        result
    }

    /// Applies the result of any `display` mutation.
    pub fn on_display_saved(&self, result: Result<DisplayConfig, Error>) -> Result<DisplayConfig, Error> {
        self.finish_live_write(|config| {
            if let Ok(d) = &result {
                config.display = Some(*d);
                config.display_key_labels = Some(d.key_labels);
                if let ZoneColour::Fixed(c) = d.colour {
                    let mut rem = self.remembered.get();
                    rem.display_colour = c;
                    self.remembered.set(rem);
                }
            }
        });
        result
    }

    /// Applies the result of any `logo` mutation.
    pub fn on_logo_saved(&self, result: Result<LogoConfig, Error>) -> Result<LogoConfig, Error> {
        self.finish_live_write(|config| {
            if let Ok(l) = &result {
                config.logo = Some(*l);
                if let ZoneColour::Fixed(c) = l.colour {
                    let mut rem = self.remembered.get();
                    rem.logo_colour = c;
                    self.remembered.set(rem);
                }
            }
        });
        result
    }

    /// Applies the result of any key `backlight` power or brightness mutation.
    pub fn on_backlight_saved(&self, result: Result<BacklightConfig, Error>) -> Result<BacklightConfig, Error> {
        self.finish_live_write(|config| {
            if let Ok(bl) = &result {
                config.backlight = Some(*bl);
            }
        });
        result
    }

    /// Applies the result of `config::set_deep_sleep()`.
    pub fn on_deep_sleep_saved(&self, result: Result<DeepSleep, Error>) -> Result<DeepSleep, Error> {
        self.finish_live_write(|config| {
            if let Ok(setting) = &result {
                config.deep_sleep = Some(*setting);
                if let DeepSleep::AfterSeconds(secs) = setting {
                    let mut rem = self.remembered.get();
                    rem.deep_sleep_secs = (*secs).clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
                    self.remembered.set(rem);
                }
            }
        });
        result
    }

    /// Applies the result of `config::set_slow_sleep()`.
    pub fn on_slow_sleep_saved(&self, result: Result<SlowSleepMode, Error>) -> Result<SlowSleepMode, Error> {
        self.finish_live_write(|config| {
            if let Ok(mode) = &result {
                config.slow_sleep = Some(*mode);
            }
        });
        result
    }

    /// Applies the result of any `backlight idle` mutation.
    pub fn on_lighting_idle_saved(
        &self,
        result: Result<LightingIdleConfig, Error>,
    ) -> Result<LightingIdleConfig, Error> {
        self.finish_live_write(|config| {
            if let Ok(idle) = &result {
                config.lighting_idle = Some(*idle);
                let mut rem = self.remembered.get();
                if idle.dim_after_secs > 0 {
                    rem.dim_after_secs = idle.dim_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
                }
                if idle.off_after_secs > 0 {
                    rem.off_after_secs = idle.off_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
                }
                self.remembered.set(rem);
            }
        });
        result
    }

    /// Applies the result of `config::read_battery()`.
    pub fn on_battery_loaded(&self, result: Result<BatteryStatus, Error>) -> Result<BatteryStatus, Error> {
        if let Ok(bat) = &result {
            if let Some(conf) = self.confirmed.borrow_mut().as_mut() {
                conf.battery = Some(*bat);
            }
            if let ConfigViewState::Ready { config, .. } = &mut *self.state.borrow_mut() {
                config.battery = Some(*bat);
            }
        }
        self.sync_ui();
        result
    }

    /// Applies the result of `config::set_wireless_output()`.
    pub fn on_wireless_saved(&self, result: Result<WirelessStatus, Error>) -> Result<WirelessStatus, Error> {
        self.finish_live_write(|config| {
            if let Ok(wl) = &result {
                config.wireless = Some(*wl);
            }
        });
        result
    }

    /// Applies the result of `pair_radio` / `pair_ble`.
    pub fn on_wireless_pair_done(&self, result: Result<String, Error>) -> Result<String, Error> {
        if let ConfigViewState::Ready { applying, .. } = &mut *self.state.borrow_mut() {
            *applying = false;
        }
        self.sync_ui();
        result
    }

    /// Applies the result of `clear_crash_log`.
    pub fn on_crash_log_updated(&self, result: Result<CrashLogStatus, Error>) -> Result<CrashLogStatus, Error> {
        if let Ok(status) = &result
            && let Some(conf) = self.confirmed.borrow_mut().as_mut()
        {
            conf.crash_log = Some(status.clone());
        }
        if let ConfigViewState::Ready { config, applying } = &mut *self.state.borrow_mut() {
            if let Ok(status) = &result {
                config.crash_log = Some(status.clone());
            }
            *applying = false;
        }
        self.sync_ui();
        result
    }

    /// Applies the result of `reset_keymap`.
    pub fn on_keymap_reset_done(&self, result: Result<(), Error>) -> Result<(), Error> {
        if result.is_ok() {
            self.cancel_all_debounces();
            self.pending_writes.set(0);
            *self.confirmed.borrow_mut() = None;
            *self.state.borrow_mut() = ConfigViewState::Loading;
        } else if let ConfigViewState::Ready { applying, .. } = &mut *self.state.borrow_mut() {
            *applying = false;
        }
        self.sync_ui();
        result
    }

    fn update_remembered_from_config(&self, config: &KeyboardConfig) {
        let mut rem = self.remembered.get();
        if let Some(DeepSleep::AfterSeconds(secs)) = config.deep_sleep {
            rem.deep_sleep_secs = secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
        }
        if let Some(idle) = config.lighting_idle {
            if idle.dim_after_secs > 0 {
                rem.dim_after_secs = idle.dim_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
            }
            if idle.off_after_secs > 0 {
                rem.off_after_secs = idle.off_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
            }
        }
        if let Some(d) = config.display
            && let ZoneColour::Fixed(c) = d.colour
        {
            rem.display_colour = c;
        }
        if let Some(l) = config.logo
            && let ZoneColour::Fixed(c) = l.colour
        {
            rem.logo_colour = c;
        }
        self.remembered.set(rem);
    }

    fn cancel_all_debounces(&self) {
        let mut gens = self.spin_gens.get();
        for g in &mut gens {
            *g = g.wrapping_add(1);
        }
        self.spin_gens.set(gens);
        self.spin_active.set([false; SPIN_COUNT]);
        self.pending_debounces.set(0);
    }

    /// Starts a blocking action (such as keymap reset or wireless pairing) that disables controls until completion.
    fn begin_apply(&self) -> bool {
        if self.updating_controls.get() || self.global_busy.get() {
            return false;
        }
        let started = {
            let mut state = self.state.borrow_mut();
            if let ConfigViewState::Ready { applying, .. } = &mut *state
                && !*applying
            {
                *applying = true;
                true
            } else {
                false
            }
        };
        if started {
            self.cancel_all_debounces();
            self.sync_ui();
        }
        started
    }

    /// Starts a non-blocking live setting write: updates local UI state optimistically without dimming controls.
    fn begin_live_write(&self, sync: bool, optimistic: impl FnOnce(&mut KeyboardConfig)) -> bool {
        if self.updating_controls.get() || self.global_busy.get() {
            return false;
        }
        let started = {
            let mut state = self.state.borrow_mut();
            if let ConfigViewState::Ready { config, applying } = &mut *state
                && !*applying
            {
                optimistic(config);
                true
            } else {
                false
            }
        };
        if started {
            self.pending_writes.set(self.pending_writes.get().saturating_add(1));
            if sync {
                self.sync_ui();
            }
        }
        started
    }

    /// Records the confirmed result of a live setting write and reconciles widgets once all queued edits settle.
    fn finish_live_write(&self, update: impl FnOnce(&mut KeyboardConfig)) {
        self.pending_writes.set(self.pending_writes.get().saturating_sub(1));
        if let Some(conf) = self.confirmed.borrow_mut().as_mut() {
            update(conf);
        }
        self.reconcile_if_idle();
    }

    fn reconcile_if_idle(&self) {
        if self.pending_writes.get() != 0 || self.pending_debounces.get() != 0 {
            return;
        }
        if let Some(conf) = self.confirmed.borrow().as_ref()
            && let ConfigViewState::Ready { config, .. } = &mut *self.state.borrow_mut()
        {
            *config = conf.clone();
        }
        self.sync_ui();
    }

    fn schedule_debounced(self: &Rc<Self>, kind: SpinKind, action: impl FnOnce(Rc<Self>) + 'static) {
        let idx = kind as usize;
        let mut gens = self.spin_gens.get();
        let generation = gens[idx].wrapping_add(1);
        gens[idx] = generation;
        self.spin_gens.set(gens);

        let mut active = self.spin_active.get();
        if !active[idx] {
            active[idx] = true;
            self.spin_active.set(active);
            self.pending_debounces.set(self.pending_debounces.get().saturating_add(1));
        }

        let this = Rc::clone(self);
        glib::timeout_add_local_once(SPIN_DEBOUNCE, move || {
            if this.spin_gens.get()[idx] != generation {
                return;
            }
            let mut active = this.spin_active.get();
            if active[idx] {
                active[idx] = false;
                this.spin_active.set(active);
                this.pending_debounces.set(this.pending_debounces.get().saturating_sub(1));
            }
            if !this.global_busy.get() {
                action(Rc::clone(&this));
            }
            this.reconcile_if_idle();
        });
    }

    fn show_crash_log_dialog(self: &Rc<Self>) {
        let crash_state = match &*self.state.borrow() {
            ConfigViewState::Ready { config: KeyboardConfig { crash_log: Some(st), .. }, .. } => st.clone(),
            _ => return,
        };
        let CrashLogStatus::Available { has_crash, raw, .. } = crash_state else {
            return;
        };

        let copy_btn =
            gtk4::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy crash log to clipboard").build();
        let clear_btn =
            gtk4::Button::builder().label("Clear").css_classes(["destructive-action"]).sensitive(has_crash).build();

        let header = adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Crash Log", "")).build();
        header.pack_start(&copy_btn);
        header.pack_end(&clear_btn);

        let content: gtk4::Widget = if has_crash {
            let tv = gtk4::TextView::builder()
                .editable(false)
                .cursor_visible(false)
                .monospace(true)
                .wrap_mode(gtk4::WrapMode::WordChar)
                .top_margin(12)
                .bottom_margin(12)
                .left_margin(14)
                .right_margin(14)
                .build();
            tv.buffer().set_text(&raw);
            gtk4::ScrolledWindow::builder().hexpand(true).vexpand(true).child(&tv).build().upcast()
        } else {
            adw::StatusPage::builder()
                .icon_name("object-select-symbolic")
                .title("No Crash Recorded")
                .description(&raw)
                .build()
                .upcast()
        };

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header);
        toolbar_view.set_content(Some(&content));

        let dialog = adw::Dialog::builder()
            .title("Crash Log")
            .content_width(540)
            .content_height(360)
            .child(&toolbar_view)
            .build();

        let parent = self.parent.clone();
        let on_toast = Rc::clone(&self.on_toast);
        let raw_copy = raw.clone();
        copy_btn.connect_clicked(move |_| {
            parent.clipboard().set_text(&raw_copy);
            on_toast("Copied crash log to clipboard");
        });

        let this = Rc::clone(self);
        let dlg_c = dialog.clone();
        clear_btn.connect_clicked(move |_| {
            let alert = adw::AlertDialog::builder()
                .heading("Clear Crash Log?")
                .body("Dismiss the stored crash alert on the keyboard.")
                .default_response("cancel")
                .close_response("cancel")
                .build();
            alert.add_response("cancel", "Cancel");
            alert.add_response("clear", "Clear");
            alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
            let this_c = Rc::clone(&this);
            let dlg_c2 = dlg_c.clone();
            alert.connect_response(None, move |_, resp| {
                if resp == "clear" && this_c.begin_apply() {
                    dlg_c2.force_close();
                    worker::spawn_clear_crash_log(this_c.tx.clone());
                }
            });
            alert.present(Some(&this.parent));
        });

        dialog.present(Some(&self.parent));
    }

    #[allow(clippy::too_many_lines)]
    fn connect_controls(self: &Rc<Self>) {
        // --- Battery refresh ---
        let this = Rc::clone(self);
        self.battery_refresh_btn.connect_clicked(move |_| {
            if !this.global_busy.get() {
                worker::spawn_read_battery(this.tx.clone());
            }
        });

        // --- Active Output ---
        let this = Rc::clone(self);
        self.wireless_output_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let target = combo_to_wireless_output(combo.selected());
            let disabled_reason = match &*this.state.borrow() {
                ConfigViewState::Ready { config, .. } => match target {
                    ctrl87_core::config::WirelessOutput::Radio24G if !config.features.radio => {
                        Some("2.4 GHz radio is disabled in this firmware build")
                    }
                    ctrl87_core::config::WirelessOutput::Ble(_) if !config.features.ble => {
                        Some("Bluetooth LE is disabled in this firmware build")
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(reason) = disabled_reason {
                this.sync_ui();
                (this.on_toast)(reason);
                return;
            }
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { wireless: Some(wl), .. }, .. } if wl.output == target
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    if let Some(wl) = &mut cfg.wireless {
                        wl.output = target;
                    }
                })
            {
                worker::spawn_set_wireless_output(this.tx.clone(), target);
            }
        });

        // --- 2.4 GHz Pair ---
        let this = Rc::clone(self);
        self.pair_radio_btn.connect_clicked(move |_| {
            let alert = adw::AlertDialog::builder()
                .heading("Start 2.4 GHz Dongle Pairing?")
                .body("Make sure the 2.4 GHz dongle is unplugged and ready to replug in pairing mode.")
                .default_response("cancel")
                .close_response("cancel")
                .build();
            alert.add_response("cancel", "Cancel");
            alert.add_response("pair", "Start Pairing");
            alert.set_response_appearance("pair", adw::ResponseAppearance::Suggested);
            let this_c = Rc::clone(&this);
            alert.connect_response(None, move |_, resp| {
                if resp == "pair" && this_c.begin_apply() {
                    worker::spawn_pair_radio(this_c.tx.clone());
                }
            });
            alert.present(Some(&this.parent));
        });

        // --- Bluetooth 1–3 Re-pair ---
        for (i, btn) in self.pair_bt_btns.iter().enumerate() {
            let slot = u8::try_from(i + 1).unwrap_or(1);
            let this = Rc::clone(self);
            btn.connect_clicked(move |_| {
                let alert = adw::AlertDialog::builder()
                    .heading(format!("Clear Bond & Pair Bluetooth {slot}?"))
                    .body(format!(
                        "This clears the existing Bluetooth bond on slot {slot} and puts the keyboard into pairing mode."
                    ))
                    .default_response("cancel")
                    .close_response("cancel")
                    .build();
                alert.add_response("cancel", "Cancel");
                alert.add_response("pair", "Clear Bond & Pair");
                alert.set_response_appearance("pair", adw::ResponseAppearance::Destructive);
                let this_c = Rc::clone(&this);
                alert.connect_response(None, move |_, resp| {
                    if resp == "pair" && this_c.begin_apply() {
                        worker::spawn_pair_ble(this_c.tx.clone(), slot);
                    }
                });
                alert.present(Some(&this.parent));
            });
        }

        // --- Display On/Off ---
        let this = Rc::clone(self);
        self.display_on_row.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let on = row.is_active();
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { display: Some(d), .. }, .. } if d.on == on
            );
            if !same
                && this.begin_live_write(true, |cfg| {
                    if let Some(d) = &mut cfg.display {
                        d.on = on;
                    }
                })
            {
                worker::spawn_set_display_on(this.tx.clone(), on);
            }
        });

        // --- Display Animation Slot ---
        let this = Rc::clone(self);
        self.display_slot_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let Ok(slot) = u8::try_from(combo.selected()) else {
                return;
            };
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { display: Some(d), .. }, .. } if d.slot == slot
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    if let Some(d) = &mut cfg.display {
                        d.slot = slot;
                    }
                })
            {
                worker::spawn_set_display_slot(this.tx.clone(), slot);
            }
        });

        // --- Display Brightness (debounced) ---
        let this = Rc::clone(self);
        self.display_level_scale.connect_value_changed(move |scale| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let level = (scale.value().round() as u8).min(DISPLAY_MAX_LEVEL);
            this.display_level_label.set_label(&format_brightness_level(level));
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            this.schedule_debounced(SpinKind::DisplayLevel, move |v| {
                let same = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready { config: KeyboardConfig { display: Some(d), .. }, .. } if d.level == level
                );
                if !same
                    && v.begin_live_write(false, |cfg| {
                        if let Some(d) = &mut cfg.display {
                            d.level = level;
                        }
                    })
                {
                    worker::spawn_set_display_level(v.tx.clone(), level);
                }
            });
        });

        // --- Display Speed ---
        let this = Rc::clone(self);
        self.display_speed_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let fw_speed = ui_speed_to_firmware(combo.selected());
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { display: Some(d), .. }, .. } if d.speed == fw_speed
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    if let Some(d) = &mut cfg.display {
                        d.speed = fw_speed;
                    }
                })
            {
                worker::spawn_set_display_speed(this.tx.clone(), fw_speed);
            }
        });

        // --- Display Rainbow ---
        let this = Rc::clone(self);
        self.display_rainbow_row.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let target = if row.is_active() {
                ZoneColour::Rainbow
            } else {
                ZoneColour::Fixed(this.remembered.get().display_colour.min(7))
            };
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { display: Some(d), .. }, .. } if d.colour == target
            );
            if !same
                && this.begin_live_write(true, |cfg| {
                    if let Some(d) = &mut cfg.display {
                        d.colour = target;
                    }
                })
            {
                worker::spawn_set_display_colour(this.tx.clone(), target);
            }
        });

        // --- Display Colour ---
        let this = Rc::clone(self);
        self.display_colour_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let idx = u8::try_from(combo.selected()).unwrap_or(0).min(7);
            let mut rem = this.remembered.get();
            rem.display_colour = idx;
            this.remembered.set(rem);
            let target = ZoneColour::Fixed(idx);
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { display: Some(d), .. }, .. } if d.colour == target
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    if let Some(d) = &mut cfg.display {
                        d.colour = target;
                    }
                })
            {
                worker::spawn_set_display_colour(this.tx.clone(), target);
            }
        });

        // --- Display Key Labels ---
        let this = Rc::clone(self);
        self.display_labels_row.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let enabled = row.is_active();
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { display_key_labels: Some(cur), .. }, .. } if *cur == enabled
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    cfg.display_key_labels = Some(enabled);
                    if let Some(d) = &mut cfg.display {
                        d.key_labels = enabled;
                    }
                })
            {
                worker::spawn_set_display_labels(this.tx.clone(), enabled);
            }
        });

        // --- Esc Logo On/Off ---
        let this = Rc::clone(self);
        self.logo_on_row.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let on = row.is_active();
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { logo: Some(l), .. }, .. } if l.on == on
            );
            if !same
                && this.begin_live_write(true, |cfg| {
                    if let Some(l) = &mut cfg.logo {
                        l.on = on;
                    }
                })
            {
                worker::spawn_set_logo_on(this.tx.clone(), on);
            }
        });

        // --- Esc Logo Effect ---
        let this = Rc::clone(self);
        self.logo_mode_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let Some(mode) = u8::try_from(combo.selected()).ok().and_then(LogoMode::from_u8) else {
                return;
            };
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { logo: Some(l), .. }, .. } if l.mode == mode
            );
            if !same
                && this.begin_live_write(true, |cfg| {
                    if let Some(l) = &mut cfg.logo {
                        l.mode = mode;
                    }
                })
            {
                worker::spawn_set_logo_mode(this.tx.clone(), mode);
            }
        });

        // --- Esc Logo Brightness (debounced) ---
        let this = Rc::clone(self);
        self.logo_level_scale.connect_value_changed(move |scale| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let level = (scale.value().round() as u8).min(LOGO_MAX_LEVEL);
            this.logo_level_label.set_label(&format_brightness_level(level));
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            this.schedule_debounced(SpinKind::LogoLevel, move |v| {
                let same = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready { config: KeyboardConfig { logo: Some(l), .. }, .. } if l.level == level
                );
                if !same
                    && v.begin_live_write(false, |cfg| {
                        if let Some(l) = &mut cfg.logo {
                            l.level = level;
                        }
                    })
                {
                    worker::spawn_set_logo_level(v.tx.clone(), level);
                }
            });
        });

        // --- Esc Logo Speed ---
        let this = Rc::clone(self);
        self.logo_speed_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let fw_speed = ui_speed_to_firmware(combo.selected());
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { logo: Some(l), .. }, .. } if l.speed == fw_speed
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    if let Some(l) = &mut cfg.logo {
                        l.speed = fw_speed;
                    }
                })
            {
                worker::spawn_set_logo_speed(this.tx.clone(), fw_speed);
            }
        });

        // --- Esc Logo Rainbow ---
        let this = Rc::clone(self);
        self.logo_rainbow_row.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let target = if row.is_active() {
                ZoneColour::Rainbow
            } else {
                ZoneColour::Fixed(this.remembered.get().logo_colour.min(7))
            };
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { logo: Some(l), .. }, .. } if l.colour == target
            );
            if !same
                && this.begin_live_write(true, |cfg| {
                    if let Some(l) = &mut cfg.logo {
                        l.colour = target;
                    }
                })
            {
                worker::spawn_set_logo_colour(this.tx.clone(), target);
            }
        });

        // --- Esc Logo Colour ---
        let this = Rc::clone(self);
        self.logo_colour_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let idx = u8::try_from(combo.selected()).unwrap_or(0).min(7);
            let mut rem = this.remembered.get();
            rem.logo_colour = idx;
            this.remembered.set(rem);
            let target = ZoneColour::Fixed(idx);
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { logo: Some(l), .. }, .. } if l.colour == target
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    if let Some(l) = &mut cfg.logo {
                        l.colour = target;
                    }
                })
            {
                worker::spawn_set_logo_colour(this.tx.clone(), target);
            }
        });

        // --- Per-Key Static Colours entry ---
        let this = Rc::clone(self);
        // --- Key Backlight On/Off ---
        let this_bl_on = Rc::clone(self);
        self.backlight_on_row.connect_active_notify(move |row| {
            if this_bl_on.updating_controls.get() {
                return;
            }
            let on = row.is_active();
            let same = matches!(
                &*this_bl_on.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { backlight: Some(bl), .. }, .. } if bl.on == on
            );
            if !same
                && this_bl_on.begin_live_write(true, |cfg| {
                    if let Some(bl) = &mut cfg.backlight {
                        bl.on = on;
                    }
                })
            {
                worker::spawn_set_backlight_on(this_bl_on.tx.clone(), on);
            }
        });

        // --- Key Backlight Brightness (debounced) ---
        let this_bl_lvl = Rc::clone(self);
        self.backlight_level_scale.connect_value_changed(move |scale| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let level = (scale.value().round() as u8).min(BACKLIGHT_MAX_LEVEL);
            this_bl_lvl.backlight_level_label.set_label(&format_brightness_level(level));
            if this_bl_lvl.updating_controls.get() || this_bl_lvl.global_busy.get() {
                return;
            }
            this_bl_lvl.schedule_debounced(SpinKind::BacklightLevel, move |v| {
                let same = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready { config: KeyboardConfig { backlight: Some(bl), .. }, .. } if bl.level == level
                );
                if !same
                    && v.begin_live_write(false, |cfg| {
                        if let Some(bl) = &mut cfg.backlight {
                            bl.level = level;
                        }
                    })
                {
                    worker::spawn_set_backlight_level(v.tx.clone(), level);
                }
            });
        });

        self.per_key_row.connect_activated(move |_| {
            if let Some(cb) = this.on_open_per_key.borrow().as_ref() {
                cb();
            }
        });

        // --- Automatic Deep Sleep ---
        let this = Rc::clone(self);
        self.deep_sleep_switch.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let setting = if row.is_active() {
                DeepSleep::AfterSeconds(
                    this.remembered.get().deep_sleep_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS),
                )
            } else {
                DeepSleep::Off
            };
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { deep_sleep: Some(cur), .. }, .. } if *cur == setting
            );
            if !same
                && this.begin_live_write(true, |cfg| {
                    cfg.deep_sleep = Some(setting);
                })
            {
                worker::spawn_set_deep_sleep(this.tx.clone(), setting);
            }
        });

        let this = Rc::clone(self);
        self.deep_sleep_timeout_spin.connect_value_notify(move |spin| {
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let secs = (spin.value().round() as u16).clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
            let mut rem = this.remembered.get();
            rem.deep_sleep_secs = secs;
            this.remembered.set(rem);
            this.schedule_debounced(SpinKind::DeepSleepTimeout, move |v| {
                let should = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready {
                        config: KeyboardConfig { deep_sleep: Some(DeepSleep::AfterSeconds(cur)), .. },
                        ..
                    } if *cur != secs
                );
                if should
                    && v.begin_live_write(false, |cfg| {
                        cfg.deep_sleep = Some(DeepSleep::AfterSeconds(secs));
                    })
                {
                    worker::spawn_set_deep_sleep(v.tx.clone(), DeepSleep::AfterSeconds(secs));
                }
            });
        });

        // --- Lighting Idle Dim / Off / Percent ---
        let this = Rc::clone(self);
        self.lighting_dim_switch.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let target = if row.is_active() {
                Some(this.remembered.get().dim_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS))
            } else {
                None
            };
            if this.begin_live_write(true, |cfg| {
                if let Some(idle) = &mut cfg.lighting_idle {
                    idle.dim_after_secs = target.unwrap_or(0);
                }
            }) {
                worker::spawn_set_lighting_idle_dim(this.tx.clone(), target);
            }
        });

        let this = Rc::clone(self);
        self.lighting_dim_spin.connect_value_notify(move |spin| {
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let secs = (spin.value().round() as u16).clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
            let mut rem = this.remembered.get();
            rem.dim_after_secs = secs;
            this.remembered.set(rem);
            this.schedule_debounced(SpinKind::LightingDimSecs, move |v| {
                let should = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready {
                        config: KeyboardConfig { lighting_idle: Some(idle), .. },
                        ..
                    } if idle.dim_after_secs > 0 && idle.dim_after_secs != secs
                );
                if should
                    && v.begin_live_write(false, |cfg| {
                        if let Some(idle) = &mut cfg.lighting_idle {
                            idle.dim_after_secs = secs;
                        }
                    })
                {
                    worker::spawn_set_lighting_idle_dim(v.tx.clone(), Some(secs));
                }
            });
        });

        let this = Rc::clone(self);
        self.lighting_dim_pct_spin.connect_value_notify(move |spin| {
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pct = (spin.value().round() as u8).clamp(IDLE_DIM_PCT_MIN, IDLE_DIM_PCT_MAX);
            this.schedule_debounced(SpinKind::LightingDimPct, move |v| {
                let should = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready {
                        config: KeyboardConfig { lighting_idle: Some(idle), .. },
                        ..
                    } if idle.dim_percent != pct
                );
                if should
                    && v.begin_live_write(false, |cfg| {
                        if let Some(idle) = &mut cfg.lighting_idle {
                            idle.dim_percent = pct;
                        }
                    })
                {
                    worker::spawn_set_lighting_idle_percent(v.tx.clone(), pct);
                }
            });
        });

        let this = Rc::clone(self);
        self.lighting_off_switch.connect_active_notify(move |row| {
            if this.updating_controls.get() {
                return;
            }
            let target = if row.is_active() {
                Some(this.remembered.get().off_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS))
            } else {
                None
            };
            if this.begin_live_write(true, |cfg| {
                if let Some(idle) = &mut cfg.lighting_idle {
                    idle.off_after_secs = target.unwrap_or(0);
                }
            }) {
                worker::spawn_set_lighting_idle_off(this.tx.clone(), target);
            }
        });

        let this = Rc::clone(self);
        self.lighting_off_spin.connect_value_notify(move |spin| {
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let secs = (spin.value().round() as u16).clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
            let mut rem = this.remembered.get();
            rem.off_after_secs = secs;
            this.remembered.set(rem);
            this.schedule_debounced(SpinKind::LightingOffSecs, move |v| {
                let should = matches!(
                    &*v.state.borrow(),
                    ConfigViewState::Ready {
                        config: KeyboardConfig { lighting_idle: Some(idle), .. },
                        ..
                    } if idle.off_after_secs > 0 && idle.off_after_secs != secs
                );
                if should
                    && v.begin_live_write(false, |cfg| {
                        if let Some(idle) = &mut cfg.lighting_idle {
                            idle.off_after_secs = secs;
                        }
                    })
                {
                    worker::spawn_set_lighting_idle_off(v.tx.clone(), Some(secs));
                }
            });
        });

        // --- Idle Clock Scaling ---
        let this = Rc::clone(self);
        self.slow_sleep_combo.connect_selected_notify(move |combo| {
            if this.updating_controls.get() {
                return;
            }
            let Some(&mode) = SlowSleepMode::ALL.get(combo.selected() as usize) else {
                return;
            };
            let same = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready { config: KeyboardConfig { slow_sleep: Some(cur), .. }, .. } if *cur == mode
            );
            if !same
                && this.begin_live_write(false, |cfg| {
                    cfg.slow_sleep = Some(mode);
                })
            {
                worker::spawn_set_slow_sleep(this.tx.clone(), mode);
            }
        });

        // --- Crash Log View ---
        let this = Rc::clone(self);
        self.crash_view_btn.connect_clicked(move |_| {
            this.show_crash_log_dialog();
        });

        // --- Keymap Reset ---
        let this = Rc::clone(self);
        self.keymap_reset_btn.connect_clicked(move |_| {
            let alert = adw::AlertDialog::builder()
                .heading("Reset Keymap & Vial Settings?")
                .body(
                    "This erases all Vial changes (layers, macros, combos, tap-dance, and tap-hold settings) \
                     and reboots the keyboard to the default keymap. Your firmware and display animations are not affected.",
                )
                .default_response("cancel")
                .close_response("cancel")
                .build();
            alert.add_response("cancel", "Cancel");
            alert.add_response("reset", "Reset Keymap");
            alert.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
            let this_c = Rc::clone(&this);
            alert.connect_response(None, move |_, resp| {
                if resp == "reset" && this_c.begin_apply() {
                    worker::spawn_reset_keymap(this_c.tx.clone());
                }
            });
            alert.present(Some(&this.parent));
        });
    }

    fn rebuild_display_slot_model_if_needed(&self, slot_count: u8) {
        if self.last_slot_count.get() == Some(slot_count) {
            return;
        }
        self.last_slot_count.set(Some(slot_count));
        let names = self.slot_names.borrow();
        let mut labels = Vec::with_capacity(usize::from(slot_count) + 1);
        labels.push(String::from("Off (Blank)"));
        for idx in 1..=slot_count {
            let i = usize::from(idx - 1);
            if let Some(name) = names.get(i) {
                labels.push(format!("Slot {idx} — {name}"));
            } else {
                labels.push(format!("Slot {idx}"));
            }
        }
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.display_slot_combo.set_model(Some(&gtk4::StringList::new(&refs)));
    }

    #[allow(clippy::too_many_lines)]
    fn sync_ui(&self) {
        let state = self.state.borrow();
        let is_loading = matches!(&*state, ConfigViewState::Loading);
        let controls = ConfigControlsState::from_state(&state, self.remembered.get(), self.global_busy.get());
        drop(state);
        let spin_active = self.spin_active.get();

        self.updating_controls.set(true);

        self.loading_group.set_visible(is_loading);
        self.loading_spinner.set_spinning(is_loading);

        // Battery & Wireless
        self.battery_icon.set_icon_name(Some(controls.battery.icon_name));
        self.battery_row.set_title(&glib::markup_escape_text(&controls.battery.title));
        self.battery_row.set_subtitle(&glib::markup_escape_text(&controls.battery.subtitle));
        self.battery_refresh_btn.set_sensitive(controls.battery_refresh_sensitive);
        self.wireless_output_combo.set_sensitive(controls.wireless_output_sensitive);
        if self.wireless_output_combo.selected() != controls.wireless_output_index {
            self.wireless_output_combo.set_selected(controls.wireless_output_index);
        }
        self.pair_radio_btn.set_sensitive(controls.wireless_radio_pairing_sensitive);
        for btn in &self.pair_bt_btns {
            btn.set_sensitive(controls.wireless_ble_pairing_sensitive);
        }

        // Display
        self.display_on_row.set_subtitle(controls.display_on_subtitle);
        self.display_on_row.set_sensitive(controls.display_on_sensitive);
        if self.display_on_row.is_active() != controls.display_on_active {
            self.display_on_row.set_active(controls.display_on_active);
        }
        self.rebuild_display_slot_model_if_needed(controls.display_slot_count);
        self.display_slot_combo.set_sensitive(controls.display_details_sensitive);
        let slot_sel = u32::from(controls.display_slot.min(controls.display_slot_count));
        if self.display_slot_combo.selected() != slot_sel {
            self.display_slot_combo.set_selected(slot_sel);
        }
        self.display_level_row.set_sensitive(controls.display_details_sensitive);
        if !spin_active[SpinKind::DisplayLevel as usize] {
            if (self.display_level_scale.value() - f64::from(controls.display_level)).abs() > f64::EPSILON {
                self.display_level_scale.set_value(f64::from(controls.display_level));
            }
            self.display_level_label.set_label(&format_brightness_level(controls.display_level));
        }
        self.display_speed_combo.set_sensitive(controls.display_details_sensitive);
        if self.display_speed_combo.selected() != controls.display_speed_ui {
            self.display_speed_combo.set_selected(controls.display_speed_ui);
        }
        self.display_rainbow_row.set_sensitive(controls.display_details_sensitive);
        if self.display_rainbow_row.is_active() != controls.display_rainbow_active {
            self.display_rainbow_row.set_active(controls.display_rainbow_active);
        }
        self.display_colour_combo.set_sensitive(controls.display_colour_sensitive);
        if self.display_colour_combo.selected() != controls.display_colour_index {
            self.display_colour_combo.set_selected(controls.display_colour_index);
        }
        self.display_labels_row.set_subtitle(controls.display_labels_subtitle);
        self.display_labels_row.set_sensitive(controls.display_labels_sensitive);
        if self.display_labels_row.is_active() != controls.display_labels_active {
            self.display_labels_row.set_active(controls.display_labels_active);
        }

        // Esc Logo LEDs
        self.logo_on_row.set_subtitle(controls.logo_on_subtitle);
        self.logo_on_row.set_sensitive(controls.logo_on_sensitive);
        if self.logo_on_row.is_active() != controls.logo_on_active {
            self.logo_on_row.set_active(controls.logo_on_active);
        }
        self.logo_mode_combo.set_sensitive(controls.logo_mode_sensitive);
        if self.logo_mode_combo.selected() != controls.logo_mode_index {
            self.logo_mode_combo.set_selected(controls.logo_mode_index);
        }
        self.logo_level_row.set_sensitive(controls.logo_mode_sensitive);
        if !spin_active[SpinKind::LogoLevel as usize] {
            if (self.logo_level_scale.value() - f64::from(controls.logo_level)).abs() > f64::EPSILON {
                self.logo_level_scale.set_value(f64::from(controls.logo_level));
            }
            self.logo_level_label.set_label(&format_brightness_level(controls.logo_level));
        }
        self.logo_speed_combo.set_sensitive(controls.logo_speed_sensitive);
        if self.logo_speed_combo.selected() != controls.logo_speed_ui {
            self.logo_speed_combo.set_selected(controls.logo_speed_ui);
        }
        self.logo_rainbow_row.set_sensitive(controls.logo_rainbow_sensitive);
        if self.logo_rainbow_row.is_active() != controls.logo_rainbow_active {
            self.logo_rainbow_row.set_active(controls.logo_rainbow_active);
        }
        self.logo_colour_combo.set_sensitive(controls.logo_colour_sensitive);
        if self.logo_colour_combo.selected() != controls.logo_colour_index {
            self.logo_colour_combo.set_selected(controls.logo_colour_index);
        }

        // Key Backlight
        self.backlight_on_row.set_subtitle(controls.backlight_on_subtitle);
        self.backlight_on_row.set_sensitive(controls.backlight_on_sensitive);
        if self.backlight_on_row.is_active() != controls.backlight_on_active {
            self.backlight_on_row.set_active(controls.backlight_on_active);
        }
        self.backlight_level_row.set_sensitive(controls.backlight_level_sensitive);
        if !spin_active[SpinKind::BacklightLevel as usize] {
            if (self.backlight_level_scale.value() - f64::from(controls.backlight_level)).abs() > f64::EPSILON {
                self.backlight_level_scale.set_value(f64::from(controls.backlight_level));
            }
            self.backlight_level_label.set_label(&format_brightness_level(controls.backlight_level));
        }
        self.per_key_row.set_sensitive(controls.per_key_sensitive);

        // Power & Sleep
        self.deep_sleep_switch.set_subtitle(controls.deep_sleep_subtitle);
        self.deep_sleep_switch.set_sensitive(controls.deep_sleep_switch_sensitive);
        if self.deep_sleep_switch.is_active() != controls.deep_sleep_switch_active {
            self.deep_sleep_switch.set_active(controls.deep_sleep_switch_active);
        }
        self.deep_sleep_timeout_spin.set_sensitive(controls.deep_sleep_timeout_sensitive);
        if !spin_active[SpinKind::DeepSleepTimeout as usize]
            && (self.deep_sleep_timeout_spin.value() - f64::from(controls.deep_sleep_timeout_secs)).abs() > f64::EPSILON
        {
            self.deep_sleep_timeout_spin.set_value(f64::from(controls.deep_sleep_timeout_secs));
        }
        self.lighting_dim_switch.set_subtitle(controls.lighting_dim_subtitle);
        self.lighting_dim_switch.set_sensitive(controls.lighting_idle_sensitive);
        if self.lighting_dim_switch.is_active() != controls.lighting_dim_active {
            self.lighting_dim_switch.set_active(controls.lighting_dim_active);
        }
        self.lighting_dim_spin.set_sensitive(controls.lighting_dim_params_sensitive);
        if !spin_active[SpinKind::LightingDimSecs as usize]
            && (self.lighting_dim_spin.value() - f64::from(controls.lighting_dim_secs)).abs() > f64::EPSILON
        {
            self.lighting_dim_spin.set_value(f64::from(controls.lighting_dim_secs));
        }
        self.lighting_dim_pct_spin.set_sensitive(controls.lighting_dim_params_sensitive);
        if !spin_active[SpinKind::LightingDimPct as usize]
            && (self.lighting_dim_pct_spin.value() - f64::from(controls.lighting_dim_percent)).abs() > f64::EPSILON
        {
            self.lighting_dim_pct_spin.set_value(f64::from(controls.lighting_dim_percent));
        }
        self.lighting_off_switch.set_sensitive(controls.lighting_idle_sensitive);
        if self.lighting_off_switch.is_active() != controls.lighting_off_active {
            self.lighting_off_switch.set_active(controls.lighting_off_active);
        }
        self.lighting_off_spin.set_sensitive(controls.lighting_off_param_sensitive);
        if !spin_active[SpinKind::LightingOffSecs as usize]
            && (self.lighting_off_spin.value() - f64::from(controls.lighting_off_secs)).abs() > f64::EPSILON
        {
            self.lighting_off_spin.set_value(f64::from(controls.lighting_off_secs));
        }
        self.slow_sleep_combo.set_sensitive(controls.slow_sleep_sensitive);
        if self.slow_sleep_combo.selected() != controls.slow_sleep_index {
            self.slow_sleep_combo.set_selected(controls.slow_sleep_index);
        }

        // Maintenance & Diagnostics
        self.crash_icon.set_icon_name(Some(controls.crash_icon));
        self.crash_icon.remove_css_class("warning");
        if let Some(cls) = controls.crash_css_class {
            self.crash_icon.add_css_class(cls);
        }
        self.crash_row.set_subtitle(&glib::markup_escape_text(&controls.crash_subtitle));
        self.crash_view_btn.set_sensitive(controls.crash_view_sensitive);
        self.keymap_reset_btn.set_sensitive(controls.keymap_reset_sensitive);

        self.updating_controls.set(false);
    }
}

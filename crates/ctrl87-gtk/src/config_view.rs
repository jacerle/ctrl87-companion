//! Live **Configuration** page for reading and updating Ctrl87 keyboard settings over CDC-ACM.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use ctrl87_core::Error;
use ctrl87_core::config::{
    DEEP_SLEEP_DEFAULT_SECS, DEEP_SLEEP_MAX_SECS, DEEP_SLEEP_MIN_SECS, DeepSleep, KeyboardConfig,
};
use ctrl87_core::device::DeviceState;
use gtk4::glib;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::{ConfigControlsState, ConfigViewState, DEEP_SLEEP_SUBTITLE, DISPLAY_LABELS_SUBTITLE};
use crate::worker::{self, UiEvent};

const TIMEOUT_DEBOUNCE: Duration = Duration::from_millis(400);

/// Controller and widget handles for the **Configuration** tab.
pub struct ConfigView {
    /// Root preferences page added to the main `adw::ViewStack`.
    pub root: adw::PreferencesPage,
    tx: Sender<UiEvent>,
    state: RefCell<ConfigViewState>,
    global_busy: Cell<bool>,
    last_deep_sleep_secs: Cell<u16>,
    updating_controls: Cell<bool>,
    timeout_debounce_gen: Cell<u64>,

    status_row: adw::ActionRow,
    status_icon: gtk4::Image,
    refresh_btn: gtk4::Button,
    display_labels_row: adw::SwitchRow,
    deep_sleep_switch: adw::SwitchRow,
    deep_sleep_timeout_spin: adw::SpinRow,
}

impl ConfigView {
    /// Builds the **Configuration** page and wires its interactive controls.
    #[must_use]
    pub fn new(tx: Sender<UiEvent>) -> Rc<Self> {
        let status_icon =
            gtk4::Image::builder().icon_name("input-keyboard-symbolic").valign(gtk4::Align::Center).build();
        let refresh_btn = gtk4::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Re-read settings from keyboard")
            .css_classes(["flat"])
            .valign(gtk4::Align::Center)
            .build();
        let status_row = adw::ActionRow::builder()
            .title("Keyboard Configuration")
            .subtitle("Reading settings from keyboard…")
            .build();
        status_row.add_prefix(&status_icon);
        status_row.add_suffix(&refresh_btn);

        let header_group = adw::PreferencesGroup::builder().title("Keyboard Configuration").build();
        header_group.add(&status_row);

        // --- Display group ---
        let display_labels_row = adw::SwitchRow::builder()
            .title("Show Key Labels on Display")
            .subtitle(DISPLAY_LABELS_SUBTITLE)
            .sensitive(false)
            .build();
        let display_group = adw::PreferencesGroup::builder().title("Display").build();
        display_group.add(&display_labels_row);

        // --- Power & Sleep group ---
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

        let power_group = adw::PreferencesGroup::builder().title("Power &amp; Sleep").build();
        power_group.add(&deep_sleep_switch);
        power_group.add(&deep_sleep_timeout_spin);

        let root = adw::PreferencesPage::new();
        root.add(&header_group);
        root.add(&display_group);
        root.add(&power_group);

        let view = Rc::new(Self {
            root,
            tx,
            state: RefCell::new(ConfigViewState::Loading),
            global_busy: Cell::new(false),
            last_deep_sleep_secs: Cell::new(DEEP_SLEEP_DEFAULT_SECS),
            updating_controls: Cell::new(false),
            timeout_debounce_gen: Cell::new(0),
            status_row,
            status_icon,
            refresh_btn,
            display_labels_row,
            deep_sleep_switch,
            deep_sleep_timeout_spin,
        });

        view.connect_controls();
        view.sync_ui();
        view
    }

    /// Connects a callback invoked when the user clicks the Refresh button.
    pub fn connect_refresh(&self, f: impl Fn() + 'static) {
        self.refresh_btn.connect_clicked(move |_| f());
    }

    /// Transitions the view into the `Loading` state while detection or config read runs.
    pub fn set_loading(&self) {
        self.cancel_timeout_debounce();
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
        self.cancel_timeout_debounce();
        *self.state.borrow_mut() = ConfigViewState::from_detection(result);
        self.sync_ui();
    }

    /// Applies the result of `config::read_config()`.
    pub fn on_config_loaded(&self, result: Result<KeyboardConfig, Error>) {
        self.cancel_timeout_debounce();
        match result {
            Ok(config) => {
                if let Some(DeepSleep::AfterSeconds(secs)) = config.deep_sleep {
                    self.last_deep_sleep_secs.set(secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS));
                }
                *self.state.borrow_mut() = ConfigViewState::Ready { config, applying: false };
            }
            Err(e) => {
                *self.state.borrow_mut() =
                    ConfigViewState::Unavailable { reason: format!("Failed to read keyboard configuration: {e}") };
            }
        }
        self.sync_ui();
    }

    /// Applies the result of `config::set_display_key_labels()` and reverts controls on failure.
    pub fn on_display_labels_saved(&self, result: Result<bool, Error>) -> Result<bool, Error> {
        if let ConfigViewState::Ready { config, applying } = &mut *self.state.borrow_mut() {
            if let Ok(enabled) = &result {
                config.display_key_labels = Some(*enabled);
            }
            *applying = false;
        }
        self.sync_ui();
        result
    }

    /// Applies the result of `config::set_deep_sleep()` and reverts controls on failure.
    pub fn on_deep_sleep_saved(&self, result: Result<DeepSleep, Error>) -> Result<DeepSleep, Error> {
        if let ConfigViewState::Ready { config, applying } = &mut *self.state.borrow_mut() {
            if let Ok(setting) = &result {
                config.deep_sleep = Some(*setting);
                if let DeepSleep::AfterSeconds(secs) = setting {
                    self.last_deep_sleep_secs.set((*secs).clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS));
                }
            }
            *applying = false;
        }
        self.sync_ui();
        result
    }

    fn cancel_timeout_debounce(&self) {
        self.timeout_debounce_gen.set(self.timeout_debounce_gen.get().wrapping_add(1));
    }

    fn connect_controls(self: &Rc<Self>) {
        let this = Rc::clone(self);
        self.display_labels_row.connect_active_notify(move |row| {
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            let enabled = row.is_active();
            let should_send = {
                let mut state = this.state.borrow_mut();
                if let ConfigViewState::Ready { config, applying } = &mut *state
                    && !*applying
                    && config.display_key_labels != Some(enabled)
                {
                    *applying = true;
                    true
                } else {
                    false
                }
            };
            if should_send {
                this.cancel_timeout_debounce();
                this.sync_ui();
                worker::spawn_set_display_labels(this.tx.clone(), enabled);
            }
        });

        let this = Rc::clone(self);
        self.deep_sleep_switch.connect_active_notify(move |row| {
            if this.updating_controls.get() || this.global_busy.get() {
                return;
            }
            let setting = if row.is_active() {
                DeepSleep::AfterSeconds(this.last_deep_sleep_secs.get().clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS))
            } else {
                DeepSleep::Off
            };
            let should_send = {
                let mut state = this.state.borrow_mut();
                if let ConfigViewState::Ready { config, applying } = &mut *state
                    && !*applying
                    && config.deep_sleep != Some(setting)
                {
                    *applying = true;
                    true
                } else {
                    false
                }
            };
            if should_send {
                this.cancel_timeout_debounce();
                this.sync_ui();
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
            this.last_deep_sleep_secs.set(secs);

            let can_schedule = matches!(
                &*this.state.borrow(),
                ConfigViewState::Ready {
                    config: KeyboardConfig { deep_sleep: Some(DeepSleep::AfterSeconds(cur)), .. },
                    applying: false,
                } if *cur != secs
            );
            if !can_schedule {
                return;
            }

            let generation = this.timeout_debounce_gen.get().wrapping_add(1);
            this.timeout_debounce_gen.set(generation);
            let deferred = Rc::clone(&this);
            glib::timeout_add_local_once(TIMEOUT_DEBOUNCE, move || {
                if deferred.timeout_debounce_gen.get() != generation || deferred.global_busy.get() {
                    return;
                }
                let should_send = {
                    let mut state = deferred.state.borrow_mut();
                    if let ConfigViewState::Ready { config, applying } = &mut *state
                        && !*applying
                        && matches!(config.deep_sleep, Some(DeepSleep::AfterSeconds(cur)) if cur != secs)
                    {
                        *applying = true;
                        true
                    } else {
                        false
                    }
                };
                if should_send {
                    deferred.sync_ui();
                    worker::spawn_set_deep_sleep(deferred.tx.clone(), DeepSleep::AfterSeconds(secs));
                }
            });
        });
    }

    fn sync_ui(&self) {
        let controls = ConfigControlsState::from_state(
            &self.state.borrow(),
            self.last_deep_sleep_secs.get(),
            self.global_busy.get(),
        );

        self.updating_controls.set(true);

        self.status_row.set_subtitle(&glib::markup_escape_text(&controls.status_subtitle));
        self.status_icon.set_icon_name(Some(controls.status_icon));
        for cls in ["success", "warning", "error"] {
            self.status_icon.remove_css_class(cls);
        }
        if let Some(cls) = controls.status_css_class {
            self.status_icon.add_css_class(cls);
        }
        self.refresh_btn.set_sensitive(controls.refresh_sensitive);

        self.display_labels_row.set_subtitle(controls.display_labels_subtitle);
        self.display_labels_row.set_sensitive(controls.display_labels_sensitive);
        if self.display_labels_row.is_active() != controls.display_labels_active {
            self.display_labels_row.set_active(controls.display_labels_active);
        }

        self.deep_sleep_switch.set_subtitle(controls.deep_sleep_subtitle);
        self.deep_sleep_switch.set_sensitive(controls.deep_sleep_switch_sensitive);
        if self.deep_sleep_switch.is_active() != controls.deep_sleep_switch_active {
            self.deep_sleep_switch.set_active(controls.deep_sleep_switch_active);
        }

        self.deep_sleep_timeout_spin.set_sensitive(controls.deep_sleep_timeout_sensitive);
        let target_secs = f64::from(controls.deep_sleep_timeout_secs);
        if (self.deep_sleep_timeout_spin.value() - target_secs).abs() > f64::EPSILON {
            self.deep_sleep_timeout_spin.set_value(target_secs);
        }

        self.updating_controls.set(false);
    }
}

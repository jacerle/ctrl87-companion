//! Visual 84-key **Per-Key Static RGB** colour editor dialog (Issue #5).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Sender;

use ctrl87_core::Error;
use ctrl87_core::config::PerKeyColors;
use ctrl87_core::key_layout::{CTRL87_KEYS, CTRL87_LAYOUT_HEIGHT, CTRL87_LAYOUT_WIDTH};
use gtk4::{gdk, gio};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::logic::{NavDir, PER_KEY_SWATCHES, PerKeyEditorState};
use crate::worker::{self, UiEvent};

const CANVAS_PAD: f64 = 16.0;
const KEY_GAP: f64 = 3.0;

/// Controller for the Per-Key Static RGB Editor `adw::Dialog`.
pub struct PerKeyDialog {
    dialog: adw::Dialog,
    parent: adw::ApplicationWindow,
    tx: Sender<UiEvent>,
    on_toast: Rc<dyn Fn(&str)>,
    state: RefCell<PerKeyEditorState>,
    busy: Cell<bool>,
    drag_start: Cell<(f64, f64)>,
    last_drag_key: Cell<Option<usize>>,
    canvas: gtk4::DrawingArea,
    color_btn: gtk4::ColorDialogButton,
    save_btn: gtk4::Button,
    status_label: gtk4::Label,
    spinner: gtk4::Spinner,
}

fn rgb_to_rgba(rgb: [u8; 3]) -> gdk::RGBA {
    gdk::RGBA::new(f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0, 1.0)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rgba_to_rgb(c: &gdk::RGBA) -> [u8; 3] {
    [
        (c.red().clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.green().clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.blue().clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn compute_scale(width: f64, height: f64) -> (f64, f64, f64) {
    let avail_w = (width - CANVAS_PAD * 2.0).max(1.0);
    let avail_h = (height - CANVAS_PAD * 2.0).max(1.0);
    let unit = (avail_w / f64::from(CTRL87_LAYOUT_WIDTH)).min(avail_h / f64::from(CTRL87_LAYOUT_HEIGHT));
    let ox = (width - unit * f64::from(CTRL87_LAYOUT_WIDTH)) * 0.5;
    let oy = (height - unit * f64::from(CTRL87_LAYOUT_HEIGHT)) * 0.5;
    (unit, ox, oy)
}

fn rounded_rect(cr: &gtk4::cairo::Context, left: f64, top: f64, width: f64, height: f64, radius: f64) {
    let r = radius.min(width * 0.5).min(height * 0.5);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(left + width - r, top + r, r, -pi * 0.5, 0.0);
    cr.arc(left + width - r, top + height - r, r, 0.0, pi * 0.5);
    cr.arc(left + r, top + height - r, r, pi * 0.5, pi);
    cr.arc(left + r, top + r, r, pi, pi * 1.5);
    cr.close_path();
}

impl PerKeyDialog {
    /// Creates, presents, and initiates loading the keyboard's stored 84-key static RGB colour map.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn present(parent: &adw::ApplicationWindow, tx: Sender<UiEvent>, on_toast: Rc<dyn Fn(&str)>) -> Rc<Self> {
        let cancel_btn = gtk4::Button::builder().label("Cancel").build();
        let save_btn = gtk4::Button::builder().label("Save").css_classes(["suggested-action"]).sensitive(false).build();

        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .title_widget(&adw::WindowTitle::new(
                "Per-Key Static Colours",
                "Click or drag to paint · Right-click to pick",
            ))
            .build();
        header.pack_start(&cancel_btn);
        header.pack_end(&save_btn);

        // --- Compact palette toolbar ---
        let color_dialog = gtk4::ColorDialog::builder().with_alpha(false).title("Pick Key Colour").build();
        let color_btn = gtk4::ColorDialogButton::builder()
            .dialog(&color_dialog)
            .rgba(&rgb_to_rgba([0x00, 0xD8, 0xFF]))
            .tooltip_text("Active paint colour")
            .build();

        let swatch_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let fill_btn = gtk4::Button::builder().label("Fill All").build();
        let clear_btn = gtk4::Button::builder().label("Clear All").build();
        let import_btn = gtk4::Button::builder().label("Import…").build();
        let export_btn = gtk4::Button::builder().label("Export…").build();
        let live_toggle = gtk4::ToggleButton::builder()
            .label("Live Preview")
            .active(true)
            .tooltip_text("Mirror colour changes onto the keyboard as you paint")
            .build();

        let toolbar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .margin_start(14)
            .margin_end(14)
            .margin_top(10)
            .margin_bottom(6)
            .build();
        toolbar.append(&color_btn);
        toolbar.append(&swatch_box);
        let spacer = gtk4::Box::builder().hexpand(true).build();
        toolbar.append(&spacer);
        toolbar.append(&fill_btn);
        toolbar.append(&clear_btn);
        toolbar.append(&import_btn);
        toolbar.append(&export_btn);
        toolbar.append(&live_toggle);

        // --- 84-key TKL Canvas ---
        let canvas = gtk4::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .content_width(820)
            .content_height(310)
            .focusable(true)
            .can_focus(true)
            .build();

        // --- Status footer ---
        let spinner = gtk4::Spinner::builder().spinning(true).visible(true).build();
        let status_label = gtk4::Label::builder()
            .label("Loading per-key colours from keyboard…")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["dim-label", "caption"])
            .build();
        let footer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .margin_start(16)
            .margin_end(16)
            .margin_top(4)
            .margin_bottom(12)
            .build();
        footer.append(&spinner);
        footer.append(&status_label);

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content.append(&toolbar);
        content.append(&canvas);
        content.append(&footer);

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header);
        toolbar_view.set_content(Some(&content));

        let dialog = adw::Dialog::builder()
            .title("Per-Key Static Colours")
            .content_width(880)
            .content_height(460)
            .can_close(false)
            .child(&toolbar_view)
            .build();

        let this = Rc::new(Self {
            dialog,
            parent: parent.clone(),
            tx: tx.clone(),
            on_toast,
            state: RefCell::new(PerKeyEditorState::new(PerKeyColors::default())),
            busy: Cell::new(true),
            drag_start: Cell::new((0.0, 0.0)),
            last_drag_key: Cell::new(None),
            canvas,
            color_btn,
            save_btn,
            status_label,
            spinner,
        });

        // Quick swatches
        for (name, rgb) in PER_KEY_SWATCHES {
            let dot = gtk4::DrawingArea::builder().content_width(18).content_height(18).build();
            dot.set_draw_func(move |_, cr, w, h| {
                rounded_rect(cr, 1.0, 1.0, f64::from(w) - 2.0, f64::from(h) - 2.0, 4.0);
                cr.set_source_rgb(f64::from(rgb[0]) / 255.0, f64::from(rgb[1]) / 255.0, f64::from(rgb[2]) / 255.0);
                let _ = cr.fill_preserve();
                cr.set_source_rgba(0.5, 0.5, 0.5, 0.7);
                cr.set_line_width(1.0);
                let _ = cr.stroke();
            });
            let btn = gtk4::Button::builder().child(&dot).css_classes(["flat"]).tooltip_text(name).build();
            let weak = Rc::downgrade(&this);
            btn.connect_clicked(move |_| {
                if let Some(ed) = weak.upgrade() {
                    ed.set_active_color(rgb);
                }
            });
            swatch_box.append(&btn);
        }

        this.connect_signals(&cancel_btn, &fill_btn, &clear_btn, &import_btn, &export_btn, &live_toggle);
        this.dialog.present(Some(parent));
        worker::spawn_read_per_key_colors(tx);
        this
    }

    /// Connects a callback invoked when the dialog closes.
    pub fn connect_closed(&self, f: impl Fn() + 'static) {
        self.dialog.connect_closed(move |_| f());
    }

    /// Handles the result of `config::read_per_key_colors()`.
    pub fn on_loaded(&self, result: Result<PerKeyColors, Error>) {
        self.busy.set(false);
        self.spinner.set_spinning(false);
        self.spinner.set_visible(false);
        match result {
            Ok(colors) => {
                let mut st = self.state.borrow_mut();
                st.saved = colors.clone();
                st.current = colors;
                self.status_label
                    .set_label("Loaded stored per-key colours · Arrow keys + Space/Enter to paint with keyboard");
            }
            Err(e) => {
                self.status_label.set_label(&format!("Could not read current colours ({e}); starting blank"));
            }
        }
        self.sync_buttons();
        self.canvas.queue_draw();
    }

    /// Handles the result of `config::write_per_key_colors()`.
    pub fn on_saved(&self, result: Result<(), Error>) {
        self.busy.set(false);
        self.spinner.set_spinning(false);
        self.spinner.set_visible(false);
        match result {
            Ok(()) => {
                self.state.borrow_mut().mark_saved();
                (self.on_toast)("Saved per-key backlight colours");
                self.dialog.force_close();
            }
            Err(e) => {
                self.status_label.set_label(&format!("Save failed: {e}"));
                (self.on_toast)(&format!("Failed to save per-key colours: {e}"));
                self.sync_buttons();
            }
        }
    }

    fn set_active_color(&self, rgb: [u8; 3]) {
        self.state.borrow_mut().active_color = rgb;
        self.color_btn.set_rgba(&rgb_to_rgba(rgb));
    }

    fn sync_buttons(&self) {
        let dirty = self.state.borrow().is_dirty();
        self.save_btn.set_sensitive(!self.busy.get() && dirty);
    }

    fn paint_key_at_idx(&self, idx: usize) {
        if self.busy.get() {
            return;
        }
        let (changed, rgb, live) = {
            let mut st = self.state.borrow_mut();
            st.focused_key = idx;
            let changed = st.paint(idx);
            (changed, st.active_color, st.live_preview)
        };
        if changed {
            if live && let Ok(idx_u8) = u8::try_from(idx) {
                worker::spawn_preview_per_key(idx_u8, rgb);
            }
            self.sync_buttons();
        }
        self.canvas.queue_draw();
    }

    fn hit_test_px(&self, x: f64, y: f64) -> Option<usize> {
        let (unit, ox, oy) = compute_scale(f64::from(self.canvas.width()), f64::from(self.canvas.height()));
        #[allow(clippy::cast_possible_truncation)]
        let ux = ((x - ox) / unit) as f32;
        #[allow(clippy::cast_possible_truncation)]
        let uy = ((y - oy) / unit) as f32;
        PerKeyEditorState::hit_test(ux, uy)
    }

    #[allow(clippy::too_many_lines)]
    fn connect_signals(
        self: &Rc<Self>,
        cancel_btn: &gtk4::Button,
        fill_btn: &gtk4::Button,
        clear_btn: &gtk4::Button,
        import_btn: &gtk4::Button,
        export_btn: &gtk4::Button,
        live_toggle: &gtk4::ToggleButton,
    ) {
        // Draw canvas
        let weak = Rc::downgrade(self);
        self.canvas.set_draw_func(move |area, cr, w, h| {
            let Some(ed) = weak.upgrade() else {
                return;
            };
            let dark = adw::StyleManager::default().is_dark();
            let (unit, ox, oy) = compute_scale(f64::from(w), f64::from(h));
            let st = ed.state.borrow();

            // Subtle keyboard deck plate
            let deck_pad = 8.0;
            rounded_rect(
                cr,
                ox - deck_pad,
                oy - deck_pad,
                unit * f64::from(CTRL87_LAYOUT_WIDTH) + deck_pad * 2.0,
                unit * f64::from(CTRL87_LAYOUT_HEIGHT) + deck_pad * 2.0,
                10.0,
            );
            if dark {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.06);
            } else {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.06);
            }
            let _ = cr.fill();

            // 16×12 display placeholder cutout (x=15.5..18.5, y=2.25..4.25)
            let dx = ox + 15.5 * unit + KEY_GAP * 0.5;
            let dy = oy + 2.25 * unit + KEY_GAP * 0.5;
            let dw = 3.0 * unit - KEY_GAP;
            let dh = 2.0 * unit - KEY_GAP;
            rounded_rect(cr, dx, dy, dw, dh, 6.0);
            if dark {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
            } else {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.12);
            }
            let _ = cr.fill_preserve();
            cr.set_source_rgba(0.5, 0.5, 0.5, 0.35);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            cr.set_source_rgba(0.55, 0.55, 0.55, 0.8);
            cr.set_font_size((unit * 0.28).clamp(8.0, 12.0));
            if let Ok(ext) = cr.text_extents("16×12 Display") {
                cr.move_to(dx + (dw - ext.width()) * 0.5, dy + f64::midpoint(dh, ext.height()));
                let _ = cr.show_text("16×12 Display");
            }

            let has_focus = area.has_focus();
            for key in &CTRL87_KEYS {
                let idx = usize::from(key.index);
                let rgb = st.current.keys[idx];
                let kx = ox + f64::from(key.x) * unit + KEY_GAP * 0.5;
                let ky = oy + f64::from(key.y) * unit + KEY_GAP * 0.5;
                let kw = f64::from(key.w) * unit - KEY_GAP;
                let kh = unit - KEY_GAP;

                rounded_rect(cr, kx, ky, kw, kh, 5.0);
                if rgb == [0, 0, 0] {
                    if dark {
                        cr.set_source_rgb(0.16, 0.16, 0.18);
                    } else {
                        cr.set_source_rgb(0.24, 0.24, 0.27);
                    }
                } else {
                    cr.set_source_rgb(f64::from(rgb[0]) / 255.0, f64::from(rgb[1]) / 255.0, f64::from(rgb[2]) / 255.0);
                }
                let _ = cr.fill_preserve();

                if has_focus && st.focused_key == idx {
                    cr.set_source_rgb(0.21, 0.52, 0.89);
                    cr.set_line_width(2.5);
                } else if dark {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
                    cr.set_line_width(1.0);
                } else {
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();

                // Contrast-adaptive keycap legend
                let legend_dark = rgb != [0, 0, 0] && PerKeyEditorState::legend_should_be_dark(rgb);
                if legend_dark {
                    cr.set_source_rgb(0.08, 0.08, 0.10);
                } else {
                    cr.set_source_rgb(0.95, 0.95, 0.97);
                }
                let font_sz = if key.label.len() > 2 { unit * 0.26 } else { unit * 0.32 };
                cr.set_font_size(font_sz.clamp(7.5, 13.0));
                if let Ok(ext) = cr.text_extents(key.label) {
                    cr.move_to(kx + (kw - ext.width()) * 0.5 - ext.x_bearing(), ky + f64::midpoint(kh, ext.height()));
                    let _ = cr.show_text(key.label);
                }
            }
        });

        // Left-click (paint or Shift+click eyedropper) & Right-click (eyedropper)
        let click = gtk4::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(ed) = weak.upgrade() else {
                return;
            };
            ed.canvas.grab_focus();
            let Some(idx) = ed.hit_test_px(x, y) else {
                return;
            };
            let btn = gesture.current_button();
            let shift = gesture.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
            if btn == 3 || (btn == 1 && shift) {
                if let Some(rgb) = ed.state.borrow_mut().eyedrop(idx) {
                    ed.color_btn.set_rgba(&rgb_to_rgba(rgb));
                    ed.status_label.set_label(&format!(
                        "Picked #{:02X}{:02X}{:02X} from {}",
                        rgb[0], rgb[1], rgb[2], CTRL87_KEYS[idx].label
                    ));
                }
            } else if btn == 1 {
                ed.paint_key_at_idx(idx);
            }
        });
        self.canvas.add_controller(click);

        // Drag-paint with left button
        let drag = gtk4::GestureDrag::builder().button(1).build();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, sx, sy| {
            if let Some(ed) = weak.upgrade() {
                if gesture.current_event_state().contains(gdk::ModifierType::SHIFT_MASK) {
                    ed.last_drag_key.set(None);
                    return;
                }
                ed.drag_start.set((sx, sy));
                let hit = ed.hit_test_px(sx, sy);
                ed.last_drag_key.set(hit);
                if let Some(idx) = hit {
                    ed.paint_key_at_idx(idx);
                }
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |gesture, ox, oy| {
            if let Some(ed) = weak.upgrade() {
                if gesture.current_event_state().contains(gdk::ModifierType::SHIFT_MASK) {
                    return;
                }
                let (sx, sy) = ed.drag_start.get();
                if let Some(idx) = ed.hit_test_px(sx + ox, sy + oy)
                    && ed.last_drag_key.get() != Some(idx)
                {
                    ed.last_drag_key.set(Some(idx));
                    ed.paint_key_at_idx(idx);
                }
            }
        });
        self.canvas.add_controller(drag);

        // Keyboard navigation (arrows + Space/Enter)
        let key_ctrl = gtk4::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            let Some(ed) = weak.upgrade() else {
                return gtk4::glib::Propagation::Proceed;
            };
            let nav = match key {
                gdk::Key::Left => Some(NavDir::Left),
                gdk::Key::Right => Some(NavDir::Right),
                gdk::Key::Up => Some(NavDir::Up),
                gdk::Key::Down => Some(NavDir::Down),
                _ => None,
            };
            if let Some(dir) = nav {
                ed.state.borrow_mut().navigate(dir);
                ed.canvas.queue_draw();
                return gtk4::glib::Propagation::Stop;
            }
            if matches!(key, gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter) {
                let idx = ed.state.borrow().focused_key;
                ed.paint_key_at_idx(idx);
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        self.canvas.add_controller(key_ctrl);

        // ColorDialogButton change
        let weak = Rc::downgrade(self);
        self.color_btn.connect_rgba_notify(move |btn| {
            if let Some(ed) = weak.upgrade() {
                ed.state.borrow_mut().active_color = rgba_to_rgb(&btn.rgba());
            }
        });

        // Fill All
        let weak = Rc::downgrade(self);
        fill_btn.connect_clicked(move |_| {
            if let Some(ed) = weak.upgrade()
                && !ed.busy.get()
            {
                let (rgb, live) = {
                    let mut st = ed.state.borrow_mut();
                    st.fill_all();
                    (st.active_color, st.live_preview)
                };
                if live {
                    worker::spawn_preview_fill(rgb);
                }
                ed.sync_buttons();
                ed.canvas.queue_draw();
            }
        });

        // Clear All
        let weak = Rc::downgrade(self);
        clear_btn.connect_clicked(move |_| {
            if let Some(ed) = weak.upgrade()
                && !ed.busy.get()
            {
                let live = {
                    let mut st = ed.state.borrow_mut();
                    st.clear_all();
                    st.live_preview
                };
                if live {
                    worker::spawn_preview_fill([0, 0, 0]);
                }
                ed.sync_buttons();
                ed.canvas.queue_draw();
            }
        });

        // Live Preview toggle
        let weak = Rc::downgrade(self);
        live_toggle.connect_toggled(move |btn| {
            if let Some(ed) = weak.upgrade() {
                ed.state.borrow_mut().live_preview = btn.is_active();
            }
        });

        // Import JSON
        let weak = Rc::downgrade(self);
        import_btn.connect_clicked(move |_| {
            let Some(ed) = weak.upgrade() else {
                return;
            };
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("JSON Colour Maps"));
            filter.add_pattern("*.json");
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            let fd = gtk4::FileDialog::builder().title("Import Per-Key Colours JSON").filters(&filters).build();
            let ed_c = Rc::clone(&ed);
            fd.open(Some(&ed.parent), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    match std::fs::read_to_string(&path)
                        .map_err(|e| Error::Io { context: format!("reading {}", path.display()), source: e })
                        .and_then(|t| PerKeyColors::from_json_str(&t))
                    {
                        Ok(colors) => {
                            ed_c.state.borrow_mut().current = colors;
                            ed_c.status_label.set_label(&format!("Imported {}", path.display()));
                            ed_c.sync_buttons();
                            ed_c.canvas.queue_draw();
                        }
                        Err(e) => (ed_c.on_toast)(&format!("Import failed: {e}")),
                    }
                }
            });
        });

        // Export JSON
        let weak = Rc::downgrade(self);
        export_btn.connect_clicked(move |_| {
            let Some(ed) = weak.upgrade() else {
                return;
            };
            let fd = gtk4::FileDialog::builder()
                .title("Export Per-Key Colours JSON")
                .initial_name("ctrl87-per-key-colors.json")
                .build();
            let ed_c = Rc::clone(&ed);
            fd.save(Some(&ed.parent), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    match ed_c.state.borrow().current.to_json_string().and_then(|json| {
                        std::fs::write(&path, json)
                            .map_err(|e| Error::Io { context: format!("writing {}", path.display()), source: e })
                    }) {
                        Ok(()) => (ed_c.on_toast)("Exported per-key colours to JSON"),
                        Err(e) => (ed_c.on_toast)(&format!("Export failed: {e}")),
                    }
                }
            });
        });

        // Save button
        let weak = Rc::downgrade(self);
        self.save_btn.connect_clicked(move |_| {
            if let Some(ed) = weak.upgrade()
                && !ed.busy.get()
            {
                ed.busy.set(true);
                ed.save_btn.set_sensitive(false);
                ed.spinner.set_visible(true);
                ed.spinner.set_spinning(true);
                ed.status_label.set_label("Saving per-key colours to keyboard…");
                let colors = ed.state.borrow().current.clone();
                worker::spawn_write_per_key_colors(ed.tx.clone(), colors);
            }
        });

        // Cancel button (prompt if unsaved changes)
        let weak = Rc::downgrade(self);
        cancel_btn.connect_clicked(move |_| {
            let Some(ed) = weak.upgrade() else {
                return;
            };
            if !ed.state.borrow().is_dirty() {
                ed.dialog.force_close();
                return;
            }
            let alert = adw::AlertDialog::builder()
                .heading("Discard Unsaved Colour Changes?")
                .body("Your edits to the per-key static colour map have not been saved.")
                .default_response("keep")
                .close_response("keep")
                .build();
            alert.add_response("keep", "Keep Editing");
            alert.add_response("discard", "Discard");
            alert.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
            let ed_c = Rc::clone(&ed);
            alert.connect_response(None, move |_, resp| {
                if resp == "discard" {
                    ed_c.dialog.force_close();
                }
            });
            alert.present(Some(&ed.parent));
        });
    }
}

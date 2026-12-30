//! Keyboard traversal for custom-painted controls and real egui widgets.
//! Tab still flips the rack during a performance. Ctrl+K hands it to egui,
//! including its native reverse traversal, text fields and popup handling.
//! Navigation belongs to this window, never to a saved rack or MIDI map.

use super::*;
use egui::accesskit::{Action, ActionData, ActionRequest, TreeId};
use egui::{Id, Response, Role, WidgetInfo};

fn mode_id() -> Id {
    Id::unique("keyboard-navigation")
}

pub(super) fn enabled(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(mode_id()).unwrap_or_default())
}

pub(super) fn toggle(ctx: &egui::Context) {
    let next = !enabled(ctx);
    ctx.data_mut(|d| d.insert_temp(mode_id(), next));
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
        if next {
            m.move_focus(egui::FocusDirection::Next);
        }
    });
    ctx.request_repaint();
}

/// Ask the widget itself to scroll while its enclosing scroll area is open.
/// Doing this after painting the whole frame misses nested scroll areas.
pub(super) fn prepare(ctx: &egui::Context, input: &mut egui::RawInput) -> bool {
    if !enabled(ctx) {
        // A screen reader can focus controls before Ctrl+K. Keep that
        // focus visible and let Tab continue from the requested control.
        if !input.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Focus,
                    target_tree: TreeId::ROOT,
                    ..
                })
            )
        }) {
            return false;
        }
        ctx.data_mut(|d| d.insert_temp(mode_id(), true));
    }
    if let Some(id) = ctx.memory(|m| m.focused()) {
        if let Some(response) = ctx.read_response(id) {
            if !response.interact_rect.expand(1.0).contains_rect(response.rect) {
                input.events.push(egui::Event::AccessKitActionRequest(ActionRequest {
                    target_node: id.accesskit_id(),
                    target_tree: TreeId::ROOT,
                    action: Action::ScrollIntoView,
                    data: None,
                }));
            }
        }
    }
    true
}

pub(super) fn paint_focus(ctx: &egui::Context) {
    if !enabled(ctx) || !ctx.input(|i| i.focused) {
        return;
    }
    // On Shift+Tab the preceding widget has already been painted. egui
    // schedules its focus for the following pass; run that pass immediately
    // so the scroll request targets the same widget in both directions.
    if ctx.current_pass_index() == 0 && ctx.input(|i| i.modifiers.shift_only() && i.key_pressed(Key::Tab)) {
        ctx.request_discard("apply reverse Tab focus");
    }
    let Some(id) = ctx.memory(|m| m.focused()) else { return };
    let Some(r) = ctx.read_response(id) else { return };
    let rect = r.interact_rect.intersect(ctx.content_rect());
    if !rect.is_positive() {
        // A scroll area applies its new offset after laying out its content.
        // Re-run that layout before presenting an entirely clipped focus ring.
        if r.gained_focus() {
            ctx.request_repaint();
        }
        if ctx.current_pass_index() == 0 {
            ctx.request_discard("reveal keyboard focus");
        }
        return;
    }
    // A dark outer edge keeps the light ring legible even on a selected chip.
    let p = ctx.layer_painter(r.layer_id);
    p.rect_stroke(rect.expand(3.0), 4.0, Stroke::new(4.0, theme::DARK_PANEL), egui::StrokeKind::Inside);
    p.rect_stroke(rect.expand(2.0), 3.0, Stroke::new(2.0, theme::CREAM), egui::StrokeKind::Inside);
}

pub(super) fn button(r: &Response, label: impl AsRef<str>) {
    r.widget_info(|| WidgetInfo::labeled(Role::Button, r.enabled(), label.as_ref()));
}

/// Give a freshly opened modal its text field without pulling focus back
/// from the dialog buttons on the next frame after a Tab.
pub(super) fn focus_on_open(edit: &Response) {
    if edit.has_focus() || edit.lost_focus() {
        return;
    }
    let ctx = &edit.ctx;
    if enabled(ctx)
        && ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.layer_id == edit.layer_id)
    {
        return;
    }
    edit.request_focus();
}

/// Keep the strict pointer hit test for adjacent stage buttons, including
/// their clipped edges. A keyboard or AccessKit activation has no pointer.
pub(super) fn activated(r: &Response) -> bool {
    r.clicked() && (r.contains_pointer() || !r.clicked_by(egui::PointerButton::Primary))
}

pub(super) fn key_click(r: &Response) -> bool {
    r.clicked() && !r.clicked_by(egui::PointerButton::Primary)
}

pub(super) fn reorder_step(r: &Response) -> Option<isize> {
    if !r.has_focus() || !enabled(&r.ctx) {
        return None;
    }
    r.ctx.input_mut(|i| {
        if i.consume_key(Modifiers::ALT, Key::ArrowUp) || i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
            Some(-1)
        } else if i.consume_key(Modifiers::ALT, Key::ArrowDown) || i.consume_key(Modifiers::ALT, Key::ArrowRight) {
            Some(1)
        } else {
            None
        }
    })
}

pub(super) fn xy_pad(r: &Response, x_label: &str, y_label: &str, x: &mut f32, y: &mut f32) {
    // Both individual dials preceding this pad expose full numeric AT actions.
    r.widget_info(|| WidgetInfo::labeled(Role::Group, true, format!("Horizontal {x_label}, vertical {y_label}")));
    if !r.has_focus() || !enabled(&r.ctx) {
        return;
    }
    r.ctx.memory_mut(|m| {
        m.set_focus_lock_filter(
            r.id,
            egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() },
        )
    });
    r.ctx.input_mut(|i| {
        let mut delta = |up, down| {
            (i.count_and_consume_key(Modifiers::NONE, up) as f32
                - i.count_and_consume_key(Modifiers::NONE, down) as f32)
                * 0.01
        };
        *x = (*x + delta(Key::ArrowRight, Key::ArrowLeft)).clamp(0.0, 1.0);
        *y = (*y + delta(Key::ArrowUp, Key::ArrowDown)).clamp(0.0, 1.0);
    });
}

pub(super) fn toggle_info(r: &Response, label: &str, checked: bool) {
    r.widget_info(|| WidgetInfo::selected(Role::Switch, r.enabled(), checked, label));
}

/// One keyboard and screen-reader path for custom sliders, dials and faders.
/// All callers still commit through the same range checks and undo path as a drag.
pub(super) fn adjust(r: &Response, label: &str, value: f32, min: f32, max: f32, step: f32) -> Option<f32> {
    r.widget_info(|| WidgetInfo::slider(r.enabled(), value as f64, label));
    let ctx = &r.ctx;
    ctx.accesskit_node_builder(r.id, |node| {
        node.set_min_numeric_value(min as f64);
        node.set_max_numeric_value(max as f64);
        node.set_numeric_value_step(step as f64);
        if r.enabled() {
            if value > min {
                node.add_action(Action::Decrement);
            }
            if value < max {
                node.add_action(Action::Increment);
            }
            node.add_action(Action::SetValue);
        }
    });
    if !r.enabled() {
        return None;
    }
    let focused = r.has_focus() && enabled(ctx);
    if focused {
        ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                r.id,
                egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() },
            )
        });
    }
    let next = ctx
        .input_mut(|i| {
            let set = i.accesskit_action_requests(r.id, Action::SetValue).find_map(|request| match request.data {
                Some(ActionData::NumericValue(n)) if n.is_finite() => Some(n as f32),
                _ => None,
            });
            if let Some(v) = set {
                return v;
            }
            let mut delta = i.num_accesskit_action_requests(r.id, Action::Increment) as f32
                - i.num_accesskit_action_requests(r.id, Action::Decrement) as f32;
            if focused {
                if i.consume_key(Modifiers::NONE, Key::Home) {
                    return min;
                }
                if i.consume_key(Modifiers::NONE, Key::End) {
                    return max;
                }
                for (key, direction) in
                    [(Key::ArrowRight, 1.0), (Key::ArrowUp, 1.0), (Key::ArrowLeft, -1.0), (Key::ArrowDown, -1.0)]
                {
                    delta += i.count_and_consume_key(Modifiers::NONE, key) as f32 * direction;
                }
            }
            value + delta * step
        })
        .clamp(min, max);
    (next != value).then_some(next)
}

impl DemoApp {
    /// A fast jump reaches each workspace even if a nested list is very long.
    /// The locked stage and modal dialogs retain their own input boundaries.
    pub(super) fn navigation_keys(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            toggle(ctx);
        }
        if self.show_mode.is_some()
            || self.edit_dialog_open()
            || self.typing_at_start
            || self.popup_open_at_start
            || self.show_help
        {
            return;
        }
        if self.stage_view == StageView::Rack && !self.flipping {
            let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
            let save = ctx.input_mut(|i| i.consume_key(modifiers, Key::S));
            let load = ctx.input_mut(|i| i.consume_key(modifiers, Key::O));
            if save || load {
                self.open_rack_file_dialog(self.active_rig.min(self.rig_count().saturating_sub(1)), save);
                return;
            }
        }
        if !enabled(ctx) {
            return;
        }
        if self.stage_view.is_rack() && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
            self.open_quick_add(None);
            return;
        }
        let views = [
            (Key::Num1, StageView::Songs),
            (Key::Num2, StageView::Setlist),
            (Key::Num3, StageView::Instruments),
            (Key::Num4, StageView::Mixer),
            (Key::Num5, StageView::Matrix),
            (Key::Num6, StageView::Plugins),
            (Key::Num7, StageView::Settings),
            (Key::Num8, StageView::Sessions),
            (Key::Num9, StageView::Rack),
        ];
        let view = ctx.input_mut(|i| views.into_iter().find(|&(key, _)| i.consume_key(Modifiers::COMMAND, key)));
        if let Some((_, view)) = view {
            if self.stage_view != view {
                self.toggle_stage(view);
            }
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
                m.move_focus(egui::FocusDirection::Next);
            });
        }
    }

    pub(super) fn navigation_hint(&self, root: &mut egui::Ui) {
        if !enabled(root.ctx()) {
            return;
        }
        egui::Panel::top("keyboard-navigation-help")
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::DARK_PANEL_HI).inner_margin(egui::Margin::symmetric(10, 4)))
            .show(root, |ui| {
                let narrow = ui.available_width() < 770.0;
                let hint = if narrow {
                    "Tab move   ↑↓ adjust   Enter use   Ctrl+1–9 views   Ctrl+Tab flip   Ctrl+K exit"
                } else if ui.available_width() < 985.0 {
                    "Tab / Shift+Tab move    ↑↓ adjust    Enter use    Shift+F10 menu    Ctrl+1–9 views    Ctrl+Tab flip    Ctrl+K exit"
                } else {
                    "Tab / Shift+Tab move    ↑↓ adjust    Enter use    Shift+F10 menu    Alt+arrows reorder    Ctrl+1–9 views    Ctrl+Tab flip    Ctrl+Enter add    Ctrl+K exit"
                };
                ui.label(egui::RichText::new(hint).font(theme::medium_font(12.0)).color(theme::CREAM));
            });
    }
}

pub(super) fn context_menu(r: &Response) -> bool {
    r.has_focus() && enabled(&r.ctx) && r.ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10))
}

pub(super) fn knob_step(k: &Knob) -> f32 {
    if k.steps >= 2 {
        1.0 / (k.steps - 1) as f32
    } else {
        0.01
    }
}

fn rack_id(node: u32) -> Id {
    Id::unique(("rack-control", node))
}

fn cable_id(id: u32) -> Id {
    Id::unique(("rack-cable", id))
}

/// These virtual widgets must not capture pointer gestures from the rack's
/// own hit testing, particularly drags to patch and rearrange units.
fn invoke(r: &Response) -> bool {
    let focused = r.has_focus() && enabled(&r.ctx);
    r.ctx.accesskit_node_builder(r.id, |node| node.add_action(Action::Click));
    r.ctx.input_mut(|i| {
        i.has_accesskit_action_request(r.id, Action::Click)
            || (focused && (i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Space)))
    })
}

fn focus_menu(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
        m.move_focus(egui::FocusDirection::Next);
    });
}

/// A real keyboard-only interaction can originate at any jack, not just
/// the first free one. Enter at a second endpoint goes through try_connect,
/// preserving every matrix, routing, lock and undo check.
impl DemoApp {
    fn rack_control(&mut self, ui: &egui::Ui, unit: usize, local: Rect, id: Id) -> Response {
        let rect = self.xf.screen_rect(local);
        let r = ui.interact(rect, id, egui::Sense::focusable_noninteractive());
        if r.has_focus() {
            if r.gained_focus() {
                self.selected = None;
                self.selected_unit = Some(self.units[unit].node_id);
            }
            if !self.rack_view.shrink(4.0).contains_rect(rect) {
                let delta = self.rack_view.center() - rect.center();
                self.rack_pan = self.clamp_rack_pan(self.rack_pan + delta, self.rack_zoom);
            }
        }
        r
    }

    pub(super) fn rack_accessibility(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if (!enabled(&ctx) && !ctx.has_accesskit_node(egui::accesskit_root_id()))
            || self.flipping
            || self.show_help
            || self.edit_dialog_open()
            || self.popup_open_at_start
            || self.unit_menu.is_some()
            || self.knob_menu.is_some()
            || self.cable_menu.is_some()
            || self.scale_menu.is_some()
            || self.engine_info_open
            || self.session_popover_open
        {
            return;
        }
        for unit in 0..self.units.len() {
            let Some(rect) = self.unit_rects.get(unit).copied() else { continue };
            if !self.visible(unit) || !rect.is_positive() {
                continue;
            }
            let node = self.units[unit].node_id;
            let name = self.unit_display_name(node);
            let id = rack_id(node);
            let title = rect.shrink(6.0).with_max_y(rect.top() + 30.0);
            let r = self.rack_control(ui, unit, title, id.with("unit"));
            button(&r, format!("{name}, unit menu"));
            if self.stage_view == StageView::Rack && r.has_focus() && enabled(&ctx) {
                if let Some(step) = reorder_step(&r) {
                    if self.rack_locked {
                        self.notify_rack_locked();
                    } else {
                        let across = ctx.input(|i| i.key_down(Key::ArrowLeft) || i.key_down(Key::ArrowRight));
                        self.move_unit_by_key(unit, step, across);
                    }
                }
            }
            if invoke(&r) || context_menu(&r) {
                if self.rack_locked {
                    self.notify_rack_locked();
                } else {
                    self.unit_menu = Some(UnitMenu { node, pos: r.rect.left_bottom(), side: self.side });
                    focus_menu(&ctx);
                }
                return;
            }
            if self.side == Side::Back {
                if self.accessible_jacks(ui, unit, id, &name) {
                    return;
                }
            } else {
                if self.accessible_face(ui, unit, id, &name) {
                    return;
                }
                if self.accessible_knobs(ui, unit, id, &name) {
                    return;
                }
            }
        }
        if self.side == Side::Back {
            self.accessible_cables(ui);
        }
    }

    fn move_unit_by_key(&mut self, unit: usize, step: isize, across: bool) {
        if self.keys_unit == Some(unit) || self.master_unit == Some(unit) {
            return;
        }
        let target = if let Some(i) = self.joint_units.iter().position(|&u| u == unit) {
            DropAt::Joint(i.saturating_add_signed(step))
        } else if let Some((col, row)) =
            self.stack_cols.iter().enumerate().find_map(|(i, c)| c.iter().position(|&u| u == unit).map(|j| (i, j)))
        {
            if across && !self.rack_flat {
                match col.checked_add_signed(step) {
                    Some(index) if index < self.stack_cols.len() => DropAt::Col(index, row),
                    Some(index) => DropAt::NewCol(index),
                    None => DropAt::NewCol(0),
                }
            } else {
                DropAt::Col(col, row.saturating_add_signed(step))
            }
        } else {
            return;
        };
        self.place_unit(unit, target);
    }

    /// A jack may fan out to several destinations. Give each cable its own
    /// focus stop so Delete and the color menu affect just that connection.
    fn accessible_cables(&mut self, ui: &egui::Ui) {
        for i in 0..self.cables.len() {
            let c = &self.cables[i];
            if c.dying >= 0.0 || c.n < 2 || !self.visible(c.src) || !self.visible(c.dst) {
                continue;
            }
            let (id, src, dst) = (c.id, &self.units[c.src], &self.units[c.dst]);
            let family = if c.kind == PortKind::Midi { "MIDI" } else { "Audio" };
            let label = format!(
                "{family} cable from {} output {} to {} input {}",
                self.unit_display_name(src.node_id),
                c.src_port + 1,
                self.unit_display_name(dst.node_id),
                c.dst_port + 1
            );
            let local = Rect::from_center_size(c.point_at_arc(0.5), Vec2::splat(28.0));
            let r = self.rack_control(ui, c.src, local, cable_id(id));
            button(&r, label);
            if r.gained_focus() {
                self.selected_unit = None;
                self.selected = Some(id);
            }
            if invoke(&r) || context_menu(&r) {
                if self.rack_locked {
                    self.notify_rack_locked();
                } else {
                    self.cable_menu = Some(CableMenu { target: CableMenuTarget::Cable(id), pos: r.rect.right_top() });
                    focus_menu(&r.ctx);
                    return;
                }
            }
        }
    }

    fn accessible_knobs(&mut self, ui: &egui::Ui, unit: usize, id: Id, name: &str) -> bool {
        for idx in 0..self.units[unit].knobs.len() {
            let k = &self.units[unit].knobs[idx];
            if k.hidden {
                continue;
            }
            let center = self.knob_center(unit, idx);
            let rect = if k.is_switch() {
                switch_button_rect(center)
            } else {
                Rect::from_center_size(center.to_pos2(), Vec2::splat(46.0))
            };
            let r = self.rack_control(ui, unit, rect, id.with(("knob", idx)));
            let k = &self.units[unit].knobs[idx];
            let label = format!("{name} {}", k.label);
            let next = if k.is_switch() {
                toggle_info(&r, &label, k.value >= 0.5);
                None
            } else {
                let next = adjust(&r, &label, k.value, 0.0, 1.0, knob_step(k));
                if r.ctx.has_accesskit_node(r.id) {
                    let display = self.knob_value_text(unit, idx);
                    r.ctx.accesskit_node_builder(r.id, |node| node.set_value(display));
                }
                next
            };
            let menu = context_menu(&r);
            let clicked = invoke(&r);
            if clicked || menu || next.is_some() {
                if self.rack_locked {
                    self.notify_rack_locked();
                } else if let Some(value) = next {
                    self.edit_knob_once(unit, idx, value);
                } else if k.is_switch() && !menu {
                    self.toggle_unit_switch(unit, idx);
                } else if let Some((param, target)) = k.cc_target() {
                    let node = self.units[unit].node_id;
                    if menu {
                        self.cc_right_click((node, param, target), r.rect.right_top());
                    } else {
                        self.knob_menu = Some(KnobMenu {
                            node,
                            param,
                            target,
                            pos: r.rect.right_top(),
                            stage: self.stage_view,
                            from_dock: false,
                        });
                    }
                    if self.knob_menu.is_some() {
                        focus_menu(&r.ctx);
                    }
                } else {
                    self.edit_knob_once(unit, idx, k.default);
                }
                if self.knob_menu.is_some() {
                    return true;
                }
            }
        }
        false
    }

    fn accessible_jacks(&mut self, ui: &egui::Ui, unit: usize, id: Id, name: &str) -> bool {
        for jack in 0..self.units[unit].jacks.len() {
            let local = self.jack_pos(unit, jack);
            // Keep the focus outline between the socket and its label.
            let rect = Rect::from_center_size(local.to_pos2(), Vec2::splat(28.0));
            let r = self.rack_control(ui, unit, rect, id.with(("jack", jack)));
            let j = &self.units[unit].jacks[jack];
            let (port, dir, kind) = (j.port, j.dir, self.units[unit].kind(j.dir, j.port));
            let direction = if dir == Dir::In { "input" } else { "output" };
            let connections = self.cables_on_jack(unit, dir, port);
            let family = if kind == PortKind::Midi { "MIDI" } else { "audio" };
            button(&r, format!("{name} {} {family} {direction}, {} connected", j.label, connections.len()));
            if r.has_focus() {
                if let Some(p) = &mut self.pending {
                    p.cursor = local;
                }
            }
            let menu = context_menu(&r);
            if !menu && !invoke(&r) {
                continue;
            }
            if self.rack_locked {
                self.notify_rack_locked();
            } else if menu {
                if !connections.is_empty() {
                    self.cable_menu =
                        Some(CableMenu { target: CableMenuTarget::Jack { unit, jack }, pos: r.rect.right_top() });
                    focus_menu(&r.ctx);
                    return true;
                }
            } else if let Some(p) = &self.pending {
                let from = (p.unit, self.units[p.unit].jacks[p.jack].port, p.dir, p.kind);
                if (unit == p.unit && jack == p.jack) || self.try_connect(from, (unit, port, dir, kind)) {
                    self.pending = None;
                } else {
                    self.notify_patch("Choose the matching input or output on another unit");
                }
            } else {
                self.start_pending(unit, jack, local);
                self.notify_patch("Tab to the other jack and press Enter to connect · Esc cancels");
            }
        }
        false
    }

    fn accessible_face(&mut self, ui: &egui::Ui, unit: usize, id: Id, name: &str) -> bool {
        let node = self.units[unit].node_id;
        if let Some((tabs, model)) = self.model_tabs(unit) {
            for (i, label) in ["Frequency", "Model"].into_iter().enumerate() {
                let r = self.rack_control(ui, unit, tabs[i], id.with(("display", i)));
                r.widget_info(|| WidgetInfo::selected(Role::RadioButton, r.enabled(), model == (i == 1), format!("{name}, {label}")));
                if invoke(&r) {
                    self.select_model_tab(unit, tabs[i].center());
                    return true;
                }
            }
        }
        let split = self.split_rects(unit);
        let metro = self.metro_action_rects(unit);
        let buttons = [
            ("Split keyboard", split.map(|s| s.0), false),
            ("Choose scale", self.scale_rects(unit).map(|s| s.1), false),
            ("Tap tempo", metro.map(|m| m.tap), true),
            ("Count in", metro.map(|m| m.count_in), false),
            ("Time signature", metro.and_then(|m| m.sig), false),
            ("Play or stop", self.transport_chip_rect(unit), true),
            ("Tuner", self.audio_in_tuner_rect(unit), true),
            ("Monitor input", self.audio_in_monitor_rect(unit), false),
            ("Change channel", self.audio_in_channel_rect(unit), false),
            ("Change input device", self.audio_in_device_rect(unit), false),
            ("Dismiss notice", self.notice_badge_rect(unit).map(|b| b.0), true),
            ("Enable bypassed unit", self.bypass_badge_rect(unit), false),
        ];
        for (label, rect, live) in buttons {
            let Some(rect) = rect.filter(Rect::is_positive) else { continue };
            let r = self.rack_control(ui, unit, rect, id.with(label));
            button(&r, format!("{name}, {label}"));
            if invoke(&r) {
                if !live && self.rack_locked {
                    self.notify_rack_locked();
                } else {
                    self.activate_face_control(unit, rect.center().to_vec2());
                    if self.scale_menu.is_some() {
                        focus_menu(&r.ctx);
                        return true;
                    }
                }
            }
        }
        if let Some((_, field)) = split {
            if let Some(point) = self.shown_split(unit) {
                let r = self.rack_control(ui, unit, field, id.with("split point"));
                if let Some(value) = adjust(&r, "Split note", point as f32, 0.0, 127.0, 1.0) {
                    if self.rack_locked {
                        self.notify_rack_locked();
                    } else {
                        self.ui_node_grace.insert(node, self.ui_time + 0.6);
                        self.set_keys_split(unit, Some(value.round() as u8));
                    }
                }
            }
        }
        if let Some(zones) = self.zone_rects(unit) {
            let max = crate::control::ZONE_OCTAVE_MAX as f32;
            for (index, rect) in zones.iter().enumerate() {
                let label = if index == 0 { "Low octave" } else { "High octave" };
                let octave = self.zone_octaves(unit)[index];
                let r = self.rack_control(ui, unit, rect.all(), id.with(label));
                if let Some(value) = adjust(&r, label, octave as f32, -max, max, 1.0) {
                    if self.rack_locked {
                        self.notify_rack_locked();
                    } else {
                        self.ui_node_grace.insert(node, self.ui_time + 0.6);
                        self.set_zone_octave(unit, index as u8, value.round() as i8);
                    }
                }
            }
        }
        if let Some(tempo) = self.bpm_rects(unit) {
            let r = self.rack_control(ui, unit, tempo.value, id.with("tempo"));
            if let Some(value) = adjust(&r, "Beats per minute", self.bpm, 20.0, 300.0, 1.0) {
                if self.rack_locked {
                    self.notify_rack_locked();
                } else {
                    self.ui_transport_grace = self.ui_time + 0.6;
                    self.set_bpm(value);
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests;

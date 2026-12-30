use super::*;
use egui::{vec2, Align, Layout, Sense, Ui, UiBuilder};

/// Keep names and routes aligned even as the active sound changes width.
/// Lay out under egui's font lock, paint only after it has been released.
fn cell(ui: &mut Ui, value: &str, width: f32, size: f32, color: Color32, clickable: bool) -> egui::Response {
    let width = width.max(1.0);
    let sense = if clickable { Sense::click() } else { Sense::hover() };
    let (r, response) = ui.allocate_exact_size(vec2(width, size + 8.0), sense);
    let role = if clickable { egui::Role::Button } else { egui::Role::Label };
    response.widget_info(|| egui::WidgetInfo::labeled(role, response.enabled(), value));
    if ui.is_rect_visible(r) {
        let color = if clickable && response.hovered() { theme::CREAM } else { color };
        let mut job = egui::text::LayoutJob::simple_singleline(value.into(), theme::medium_font(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let pos = r.left_center() - vec2(0.0, galley.size().y * 0.5);
        let overflow = galley.elided;
        ui.painter().galley(pos, galley, color);
        if overflow && !clickable {
            return response.on_hover_text(value);
        }
    }
    response
}

fn text(ui: &mut Ui, value: &str, width: f32, size: f32, color: Color32) -> egui::Response {
    cell(ui, value, width, size, color, false)
}

fn more(ui: &mut Ui, tip: &str, menu: impl FnOnce(&mut theme::DropdownMenu<'_>)) {
    let (r, response) = ui.allocate_exact_size(vec2(26.0, 24.0), Sense::click());
    accessibility::button(&response, tip);
    let open = egui::Popup::is_id_open(ui.ctx(), response.id.with("button_menu"));
    paint_nav_more(ui, r, open, response.hovered());
    theme::Dropdown::new(response.id, "").popup_min_width(224.0).show_button_menu(&response, menu);
    response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip);
}

fn fold(ui: &mut Ui, folded: bool, label: &str) -> bool {
    let (r, response) = ui.allocate_exact_size(vec2(21.0, 24.0), Sense::click());
    accessibility::button(&response, format!("{} {label}", if folded { "Expand" } else { "Collapse" }));
    let color = if response.hovered() { theme::CREAM } else { theme::CREAM_META };
    let p = r.center();
    let (a, b) = if folded { (vec2(-2.0, -4.0), vec2(2.0, 0.0)) } else { (vec2(-4.0, -2.0), vec2(0.0, 2.0)) };
    ui.painter().add(Shape::line(vec![p + a, p + b, p - a - b * 2.0], Stroke::new(1.6, color)));
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(format!("{} {label}", if folded { "Expand" } else { "Collapse" }))
        .clicked()
}

fn keys(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(27.0, 16.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 2.0, theme::CABLE_CYAN);
    for k in 1..7 {
        let x = r.left() + r.width() * k as f32 / 7.0;
        p.vline(x, r.y_range(), Stroke::new(1.0, theme::DARK_PANEL));
        if k != 3 {
            p.rect_filled(Rect::from_min_size(egui::pos2(x - 1.2, r.top()), vec2(2.4, 9.0)), 0.5, theme::DARK_PANEL);
        }
    }
}

fn meter(ui: &mut Ui, width: f32, level: f32, tip: &str) {
    let (r, response) = ui.allocate_exact_size(vec2(width, 10.0), Sense::hover());
    let n = (width / 5.0).floor().max(4.0) as usize;
    let lit = lit_segments(level, n);
    for i in 0..n {
        let x = r.left() + i as f32 * width / n as f32;
        let seg = Rect::from_min_size(egui::pos2(x, r.top()), vec2(width / n as f32 - 1.5, r.height()));
        let col = if i < lit { theme::meter_color((i + 1) as f32 / n as f32) } else { theme::KNOB_RIM };
        ui.painter().rect_filled(seg, 0.6, col);
    }
    response.on_hover_text(tip);
}

// These are labels on the chassis. Keep all module faces and their
// controls in the native rack painter, including the rear patch points.
fn strip(ui: &mut Ui, rect: Rect, id: impl std::hash::Hash + std::fmt::Debug, draw: impl FnOnce(&mut Ui)) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.scope_builder(UiBuilder::new().id_salt(id).max_rect(rect).layout(Layout::left_to_right(Align::Center)), |ui| {
        ui.shrink_clip_rect(rect);
        ui.spacing_mut().item_spacing.x = 5.0;
        draw(ui);
    });
}

fn plate(ui: &Ui, r: Rect) {
    ui.painter().rect_filled(r, 3.0, theme::UNIT_FACE);
    ui.painter().rect_stroke(r, 3.0, Stroke::new(1.0, theme::UNIT_TOP_EDGE), egui::StrokeKind::Inside);
}

impl DemoApp {
    pub(super) fn workspace_rig_title(&self, inst: &Instrument, rig: u8) -> String {
        inst.units
            .iter()
            .copied()
            .find(|&i| self.units[i].rig == rig && inst.layout.sources.contains(&self.units[i].node_id))
            .map_or_else(|| self.rig_name(rig as usize), |i| self.sound_name(i))
    }

    fn unit_route(&self, i: usize) -> String {
        let unit = &self.units[i];
        let mut next = Vec::new();
        for c in self.cables.iter().filter(|c| c.dying < 0.0 && c.src == i) {
            let target = &self.units[c.dst];
            let name = if matches!(target.node_kind, UnitKind::Master) { "Master" } else { &target.name };
            next.push(name.to_owned());
        }
        for (&(src, dest), rule) in &self.rule_edits {
            if src == SourceId::MidiFx(unit.node_id) && rule.enabled {
                if let Some(target) = self.units.iter().find(|u| u.node_id == dest) {
                    if !next.contains(&target.name) {
                        next.push(target.name.clone());
                    }
                }
            }
        }
        let mut route = if next.is_empty() { "No output".into() } else { format!("→ {}", next.join(" + ")) };
        for send in &self.sends {
            let present = match send.from {
                SendSource::Node(node) => node == unit.node_id,
                SendSource::Rig(r) => {
                    unit.rig == r && (self.is_instrument_unit(unit) || matches!(unit.node_kind, UnitKind::AudioIn))
                }
            };
            if present {
                if let Some(bus) = self.units.iter().find(|u| u.node_id == send.bus) {
                    route.push_str(&format!("   ·   Send {}  {:.0}%", bus.name, send.level * 100.0));
                }
            }
        }
        route
    }

    fn workspace_head(&self, ui: &mut Ui, act: &mut Option<Action>) {
        let w = ui.available_width();
        let song = self.setlist.current();
        let mut title = song.map_or_else(|| "Free play".to_owned(), |(s, p, _)| format!("{}   /   {}", s.name, p.name));
        if self.rack_locked {
            title = format!("Locked   ·   {title}");
        }
        let compact = w < 790.0;
        text(ui, &title, (w - if compact { 315.0 } else { 565.0 }).clamp(70.0, 480.0), 16.0, theme::CREAM);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let back = self.side == Side::Back;
            if theme::chip_button(ui, if back { "Front  ·  Tab" } else { "Cables  ·  Tab" }, back)
                .on_hover_text("Flip the rack")
                .clicked()
            {
                *act = Some(Action::Flip);
            }
            let edit = !self.rack_locked;
            let add = ui.add_enabled_ui(edit, |ui| theme::primary_button(ui, "+ Add")).inner;
            theme::Dropdown::new("workspace_add", "").popup_min_width(230.0).show_button_menu(&add, |menu| {
                if menu.item(false, "Add unit…") {
                    *act = Some(Action::QuickAdd);
                }
                if menu.item(false, "New sound") {
                    *act = Some(Action::AddSound(None));
                }
                if menu.item(false, "Browse plugins…") {
                    *act = Some(Action::View(StageView::Plugins));
                }
                let names = crate::session::list_rig_presets(&self.rig_presets_dir);
                if !names.is_empty() {
                    menu.separator();
                }
                for name in names {
                    if menu.item(false, &name) {
                        *act = Some(Action::AddSound(Some(name)));
                    }
                }
            });
            let presets = ui
                .add_enabled_ui(edit, |ui| {
                    theme::chip_button(ui, if compact { "Presets" } else { "Group presets" }, false)
                })
                .inner;
            theme::Dropdown::new("group_presets", "").popup_min_width(242.0).show_button_menu(&presets, |menu| {
                let names = crate::session::list_groups(&self.rig_presets_dir);
                if names.is_empty() {
                    menu.item_enabled(false, false, "Save a group from its ••• menu");
                }
                for name in names {
                    if menu.item(false, &name) {
                        *act = Some(Action::LoadGroup(name));
                    }
                }
            });
            if compact {
                more(ui, "Rack options", |menu| {
                    if menu.item_enabled(
                        self.workspace_ui.inputs,
                        !back && self.workspace_ui.layout.multiple_keys,
                        "Input panels",
                    ) {
                        *act = Some(Action::ToggleInputs);
                    }
                    if menu.item_enabled(false, song.is_some(), "Free play") {
                        *act = Some(Action::FreePlay);
                    }
                    if menu.item_enabled(false, self.focus_rig().is_some(), "Play all inputs") {
                        *act = Some(Action::AllInputs);
                    }
                });
            } else {
                if self.workspace_ui.layout.multiple_keys
                    && !back
                    && theme::chip_button(ui, "Inputs", self.workspace_ui.inputs)
                        .on_hover_text("Show the Keys panels above their sounds")
                        .clicked()
                {
                    *act = Some(Action::ToggleInputs);
                }
                if song.is_some()
                    && theme::quiet_filter_chip(ui, "Free play", false)
                        .on_hover_text("Leave this song and play the session’s free rack")
                        .clicked()
                {
                    *act = Some(Action::FreePlay);
                }
                if self.focus_rig().is_some()
                    && theme::chip_button(ui, "Play all inputs", false)
                        .on_hover_text("Release single-sound focus for this session")
                        .clicked()
                {
                    *act = Some(Action::AllInputs);
                }
            }
        });
    }

    fn instrument_menu(&self, ui: &mut Ui, inst: &Instrument, act: &mut Option<Action>) {
        let id = inst.source();
        let edit = !self.rack_locked;
        more(ui, "Instrument options", |menu| {
            if menu.item_enabled(false, edit, "New group…") {
                *act = Some(Action::Open(id, Edit::Section(None)));
            }
            if menu.item_enabled(false, edit, "Rename instrument…") {
                *act = Some(Action::Open(id, Edit::Instrument));
            }
            if menu.item_enabled(false, edit && inst.candidates.len() > 1, "Sound choices…") {
                *act = Some(Action::Open(id, Edit::Sounds));
            }
            if menu.item(false, "Save group preset…") {
                *act = Some(Action::Open(id, Edit::Preset(None)));
            }
            menu.separator();
            if menu.item(false, "MIDI routing…") {
                *act = Some(Action::View(StageView::Matrix));
            }
        });
    }

    fn instrument_port(&self, ui: &mut Ui, inst: &Instrument, width: f32) {
        let audio = matches!(self.units[inst.units[0]].node_kind, UnitKind::AudioIn);
        let tag = match (audio, inst.offline) {
            (true, _) => "AUDIO IN",
            (false, true) => "MIDI OFFLINE",
            _ => "MIDI IN",
        };
        let color = if audio || inst.offline { theme::CABLE_AMBER } else { theme::CABLE_CYAN };
        let tag_w = theme::tracked_label(ui, tag, 10.5, 0.06, color).rect.width();
        text(ui, &inst.port, width - tag_w - 5.0, 12.5, theme::CREAM_META);
    }

    fn instrument_status(&self, ui: &mut Ui, inst: &Instrument, act: &mut Option<Action>) {
        let active = !inst.active.is_empty();
        if inst.active.len() > 1 && ui.available_width() < 280.0 {
            let (r, _) = ui.allocate_exact_size(vec2(8., 8.), Sense::hover());
            ui.painter().circle_filled(r.center(), 3., theme::CABLE_CYAN);
        } else {
            theme::tracked_label(
                ui,
                if active { "ACTIVE" } else { "IDLE" },
                10.5,
                0.06,
                if active { theme::CABLE_CYAN } else { theme::CREAM_DIM },
            );
        }
        let Some(g) = inst.choice.as_ref() else {
            text(ui, &inst.summary(), ui.available_width(), 14.0, theme::CREAM);
            return;
        };
        let w = ui.available_width();
        let tip = if inst.can_switch {
            "Switch only this instrument"
        } else {
            "This input is off in this part or single-sound focus is on"
        };
        let names: Vec<_> = g.rigs.iter().map(|&r| self.workspace_rig_title(inst, r)).collect();
        let required = names.iter().map(|s| theme::chip_button_width(ui, s) + 5.0).sum::<f32>();
        if required <= w && inst.active.len() == 1 && names.contains(&inst.active[0]) {
            for (&rig, name) in g.rigs.iter().zip(names) {
                let selected = rig == g.selected;
                let button = ui.add_enabled_ui(inst.can_switch, |ui| theme::chip_button(ui, &name, selected)).inner;
                if button.on_hover_text(tip).clicked() && !selected {
                    *act = Some(Action::Choose(g.instrument.clone(), rig));
                }
            }
        } else {
            let summary = inst.summary();
            let button = cell(ui, &format!("▾  {summary}"), w, 14.0, theme::CREAM, inst.can_switch);
            if inst.can_switch {
                theme::Dropdown::new(button.id, "").popup_min_width(212.0).show_button_menu(&button, |menu| {
                    for (&rig, name) in g.rigs.iter().zip(names) {
                        if menu.item(rig == g.selected, &name) {
                            *act = Some(Action::Choose(g.instrument.clone(), rig));
                        }
                    }
                });
            }
            button.on_hover_text(format!("{summary}\n{tip}"));
        }
    }

    fn instrument_header(&self, ui: &mut Ui, inst: &Instrument, r: Rect, act: &mut Option<Action>) {
        let id = inst.source();
        let folded = inst.layout.folded;
        let inside = r.shrink2(vec2(7.0, 0.0));
        plate(ui, r);
        let compact = (folded && r.width() >= 650.0) || r.height() < 56.0;
        let row = |a: f32, b: f32| {
            Rect::from_min_max(
                egui::pos2(inside.left(), r.top() + a * r.height()),
                egui::pos2(inside.right(), r.top() + b * r.height()),
            )
        };
        strip(ui, if compact { inside } else { row(0., 0.38) }, ("instrument", id), |ui| {
            if fold(ui, folded, &inst.name) {
                *act = Some(Action::Fold(id, None));
            }
            if inst.device.is_some() && r.width() > 275.0 {
                keys(ui);
            }
            let plus = !compact && !folded && r.width() >= 350.0;
            let meter_w = if r.width() >= 410.0 { 80.0 } else { 55.0 };
            let rest = ui.available_width() - 36.0 - meter_w - if plus { 78.0 } else { 0.0 };
            // In one row, leave the width that short names and ports don't
            // need to the actual sound names, especially simultaneous layers.
            let name_w = if compact {
                theme::segmented_item_width(ui, &inst.name, theme::medium_font(17.0), 3.0).min(rest * 0.28)
            } else {
                rest
            };
            if cell(ui, &inst.name, name_w, 17.0, theme::CREAM, true)
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(&inst.name)
                .clicked()
            {
                *act = Some(Action::Fold(id, None));
            }
            if compact {
                if rest > 480.0 {
                    let port = theme::segmented_item_width(ui, &inst.port, theme::medium_font(12.5), 3.0);
                    let tag = if inst.offline { 94.0 } else { 58.0 };
                    self.instrument_port(ui, inst, (port + tag).min(rest * 0.39));
                }
                let w = ui.available_width() - meter_w - 42.0;
                ui.allocate_ui(vec2(w.max(1.0), r.height().min(28.0)), |ui| self.instrument_status(ui, inst, act));
            }
            meter(ui, meter_w, inst.level, "Instrument level");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.instrument_menu(ui, inst, act);
                if plus
                    && ui
                        .add_enabled_ui(!self.rack_locked, |ui| theme::quiet_filter_chip(ui, "+ Group", false))
                        .inner
                        .on_hover_text("Create a named group and assign units")
                        .clicked()
                {
                    *act = Some(Action::Open(id, Edit::Section(None)));
                }
            });
        });
        if !compact {
            strip(ui, row(0.37, 0.61).shrink2(vec2(5., 0.)), ("port", id), |ui| {
                self.instrument_port(ui, inst, ui.available_width())
            });
            strip(ui, row(0.61, 1.).shrink2(vec2(5., 0.)), ("active", id), |ui| self.instrument_status(ui, inst, act));
        }
    }
    fn stack_header(&self, ui: &mut Ui, stack: &layout::Stack, inst: &Instrument, act: &mut Option<Action>) {
        let r = self.xf.screen_rect(stack.header());
        if !ui.is_rect_visible(r) {
            return;
        }
        let source = inst.source();
        let section = stack.section.map(|i| &inst.layout.groups[i]);
        let folded = section.is_some_and(|s| s.folded);
        let units: Vec<_> = stack.members.iter().copied().filter(|&i| inst.units.contains(&i)).collect();
        let sounds: Vec<_> =
            units.iter().copied().filter(|&i| inst.layout.sources.contains(&self.units[i].node_id)).collect();
        let active = sounds.iter().any(|&i| self.source_live(i));
        let variant = inst.choice.as_ref().and_then(|g| {
            let rig = self.units[*sounds.first()?].rig;
            (g.rigs.contains(&rig) && sounds.iter().all(|&i| self.units[i].rig == rig)).then_some((g, rig))
        });
        let name = match section {
            Some(s) => s.name.clone(),
            None => sounds.first().map_or_else(|| "Effects".to_owned(), |&i| self.sound_name(i)),
        };
        let selectable = variant.is_some_and(|(g, r)| inst.can_switch && r != g.selected);
        let role = if units.is_empty() {
            "EMPTY"
        } else if sounds.is_empty() {
            "FX"
        } else if selectable {
            "SELECT"
        } else if !active {
            "OFF"
        } else if variant.is_some() {
            "ON"
        } else if inst.active.len() > 1 {
            "LAYER"
        } else {
            "ON"
        };
        let color = if active { theme::CAT_INSTRUMENT } else { theme::CREAM_MID };
        plate(ui, r);
        let route = || {
            units
                .iter()
                .map(|&i| format!("{}  {}", self.units[i].name, self.unit_route(i)))
                .collect::<Vec<_>>()
                .join("\n")
        };
        strip(ui, r.shrink2(vec2(4., 0.)), ("stack", source, stack.section, units.first()), |ui| {
            if section.is_some() && !units.is_empty() && fold(ui, folded, &name) {
                *act = Some(Action::Fold(source, stack.section));
            }
            let role_w = role.len() as f32 * 6.8 + 5.0;
            let w = ui.available_width() - 42.0 - role_w;
            let title_w = if folded { (w * 0.4).min(180.0) } else { w };
            let title = cell(ui, &name, title_w, 13.5, color, section.is_some());
            if title
                .on_hover_ui(|ui| {
                    ui.label(format!("{name}\n{}", route()));
                })
                .clicked()
            {
                if units.is_empty() {
                    if !self.rack_locked {
                        *act = Some(Action::Open(source, Edit::Section(stack.section)));
                    }
                } else {
                    *act = Some(Action::Fold(source, stack.section));
                }
            }
            if folded {
                let content = if sounds.is_empty() {
                    units.iter().map(|&i| self.units[i].name.clone()).collect::<Vec<_>>()
                } else {
                    sounds.iter().map(|&i| self.sound_name(i)).collect()
                };
                text(ui, &content.join(" + "), w - title_w - 5.0, 12.5, theme::CREAM_META);
            }
            let tag_color = if selectable {
                theme::CREAM
            } else if active {
                theme::CABLE_CYAN
            } else {
                theme::CREAM_DIM
            };
            let tag = cell(ui, role, role_w, 10.5, tag_color, selectable);
            if let Some((g, rig)) = variant {
                if selectable
                    && tag.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Switch to this sound").clicked()
                {
                    *act = Some(Action::Choose(g.instrument.clone(), rig));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                more(ui, "Group options", |menu| {
                    let edit = !self.rack_locked;
                    if let Some(i) = stack.section {
                        if menu.item_enabled(false, edit, "Rename or assign units…") {
                            *act = Some(Action::Open(source, Edit::Section(Some(i))));
                        }
                        if menu.item_enabled(false, edit && i > 0, "Move earlier") {
                            *act = Some(Action::Move(source, i, i - 1));
                        }
                        if menu.item_enabled(false, edit && i + 1 < inst.layout.groups.len(), "Move later") {
                            *act = Some(Action::Move(source, i, i + 1));
                        }
                        if menu.item_enabled(false, !sounds.is_empty(), "Save group preset…") {
                            *act = Some(Action::Open(source, Edit::Preset(Some(i))));
                        }
                        menu.separator();
                        if menu.danger_item(edit, "Ungroup · keep units") {
                            *act = Some(Action::Remove(source, i));
                        }
                    } else if menu.item_enabled(false, edit, "New group…") {
                        *act = Some(Action::Open(source, Edit::Section(None)));
                    }
                    if let Some(&first) = units.first() {
                        menu.separator();
                        if menu.item(false, "Open individual patch") {
                            *act = Some(Action::Patch(first, self.side));
                        }
                    }
                });
            });
        });
    }

    pub(in crate::ui) fn draw_workspace_headers(&mut self, ui: &mut Ui, rect: Rect) {
        let mut action = None;
        self.rack_file_rect = Rect::from_min_size(rect.min, vec2(rect.width(), self.rack_chrome.top));
        let rack = &self.workspace_ui.rack;
        let layout = &self.workspace_ui.layout;
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            if self.show_help || self.flipping {
                ui.disable();
            }
            strip(ui, self.rack_file_rect.shrink2(vec2(19., 2.)), "workspace_toolbar", |ui| {
                self.workspace_head(ui, &mut action)
            });
            if self.flipping && self.xf.sy < 0.95 {
                return;
            }
            ui.shrink_clip_rect(self.rack_view);
            ui.set_opacity(self.load_fade);
            for &(i, r) in &layout.instruments {
                self.instrument_header(ui, &rack.instruments[i], self.xf.screen_rect(r), &mut action);
            }
            for &(unit, r) in &layout.overviews {
                self.paint_model_overview(ui.painter(), unit, r);
            }
            for stack in &layout.stacks {
                self.stack_header(ui, stack, &rack.instruments[stack.instrument], &mut action);
            }
            if let Some(rect) = layout.shared {
                self.shared_header(ui, self.xf.screen_rect(rect), rack);
            }
            if let Some(rect) = layout.master {
                let r = self.xf.screen_rect(rect);
                plate(ui, r);
                strip(ui, r.shrink2(vec2(10., 0.)), "output", |ui| {
                    text(
                        ui,
                        if self.side == Side::Back { "Master inputs" } else { "Main out" },
                        ui.available_width() - 62.0,
                        13.5,
                        theme::CREAM,
                    );
                    let label = if self.master_mute { "MUTED" } else { "MUTE" };
                    let color = if self.master_mute { theme::CABLE_AMBER } else { theme::CREAM_MID };
                    if cell(ui, label, ui.available_width(), 11.5, color, true)
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Toggle the master mute for all instruments")
                        .clicked()
                    {
                        action = Some(Action::MasterMute);
                    }
                });
            }
            if let Drag::Unit { unit, .. } = self.drag {
                if let Some(p) = ui.ctx().pointer_hover_pos() {
                    let pos = self.xf.inv(p).to_pos2();
                    for stack in &layout.stacks {
                        if !stack.rect.contains(pos) || !rack.instruments[stack.instrument].units.contains(&unit) {
                            continue;
                        }
                        let r = self.xf.screen_rect(stack.rect);
                        ui.painter().rect_stroke(r, 3., Stroke::new(2., theme::ACCENT), egui::StrokeKind::Inside);
                    }
                }
            }
        });
        if let Some(action) = action {
            let rack = std::mem::take(&mut self.workspace_ui.rack);
            if let Err(e) = self.workspace_action(&rack, action) {
                self.notify_patch(&e.to_string());
            }
            self.workspace_ui.rack = rack;
        }
    }
}

impl DemoApp {
    fn shared_header(&self, ui: &mut Ui, r: Rect, rack: &Workspace) {
        plate(ui, r);
        let routes: Vec<_> = self
            .sends
            .iter()
            .filter_map(|send| {
                let &bus = rack.shared.iter().find(|&&i| self.units[i].node_id == send.bus)?;
                let source = match send.from {
                    SendSource::Node(node) => {
                        let i = self.units.iter().position(|u| u.node_id == node)?;
                        let inst = rack.instruments.iter().find(|inst| inst.units.contains(&i))?;
                        inst.layout
                            .groups
                            .iter()
                            .find(|g| g.nodes.contains(&node))
                            .map_or_else(|| self.units[i].name.clone(), |g| g.name.clone())
                    }
                    SendSource::Rig(r) => {
                        if !rack.instruments.iter().any(|inst| inst.units.iter().any(|&i| self.units[i].rig == r)) {
                            return None;
                        }
                        self.rig_name(r as usize)
                    }
                };
                Some(format!("{source}  →  {}   {:.0}%", self.units[bus].name, send.level * 100.0))
            })
            .collect();
        let body = r.shrink2(vec2(10., 0.));
        let height = if r.height() > 55.0 { r.height() / 3.0 } else { r.height() };
        let row = |i: f32| Rect::from_min_size(body.min + vec2(0., height * i), vec2(body.width(), height));
        strip(ui, row(0.), "returns", |ui| {
            text(ui, "Shared effects", ui.available_width(), 13.5, theme::CREAM).on_hover_ui(|ui| {
                for route in &routes {
                    ui.label(route);
                }
                for &i in &rack.shared {
                    ui.label(format!("{}  {}", self.units[i].name, self.unit_route(i)));
                }
            });
        });
        if r.height() > 55.0 {
            for (i, s) in routes.iter().take(2).enumerate() {
                strip(ui, row(1. + i as f32), ("send", i), |ui| {
                    if i == 1 && routes.len() > 2 {
                        text(
                            ui,
                            &format!("+ {} more sends", routes.len() - 1),
                            ui.available_width(),
                            12.,
                            theme::CREAM_MID,
                        )
                        .on_hover_text(routes[1..].join("\n"));
                    } else {
                        text(ui, s, ui.available_width(), 12., theme::CABLE_SAND);
                    }
                });
            }
        }
    }

    /// The back has one real master jack bank per patch. Name its input
    /// so a player can follow an effect return independently of cable colour.
    pub(in crate::ui) fn workspace_master_label(&self, painter: &egui::Painter, i: usize) {
        let r = self.unit_rects[i];
        let name = self.rig_name(self.units[i].rig as usize);
        let mut job = egui::text::LayoutJob::simple_singleline(name, theme::medium_font(14.), theme::CREAM_META);
        job.wrap = egui::text::TextWrapping::truncate_at_width((r.width() - 46.).max(1.));
        let galley = painter.ctx().fonts_mut(|f| f.layout_job(job));
        painter.galley(self.xf.p(r.min.to_vec2() + vec2(31., 10.)), galley, theme::CREAM_META);
    }
}

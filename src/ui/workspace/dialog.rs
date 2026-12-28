use super::*;

/// A draft is private until Apply. Pedals and remote edits can still run
/// while the window is open, so a draft cannot be used on another song.
pub(in crate::ui) struct Dialog {
    source: u32,
    original: InstrumentLayout,
    position: Option<usize>,
    edit: Edit,
    name: String,
    nodes: Vec<u32>,
    variants: Vec<u8>,
    selected: Option<u8>,
    replace: bool,
    focus: bool,
    error: String,
}

impl Dialog {
    pub(super) fn new(app: &DemoApp, inst: &Instrument, edit: Edit) -> Self {
        let section = match edit {
            Edit::Section(Some(i)) | Edit::Preset(Some(i)) => Some(&inst.layout.groups[i]),
            _ => None,
        };
        let name = match edit {
            Edit::Section(None) => String::new(),
            _ => section.map_or_else(|| inst.name.clone(), |g| g.name.clone()),
        };
        Self {
            source: inst.source(),
            original: inst.layout.clone(),
            position: app.setlist.active.map(|p| p.song),
            edit,
            name,
            nodes: section.map(|g| g.nodes.clone()).unwrap_or_default(),
            variants: inst.choice.as_ref().map(|g| g.rigs.clone()).unwrap_or_default(),
            selected: inst.choice.as_ref().map(|g| g.selected),
            replace: false,
            focus: true,
            error: String::new(),
        }
    }

    fn show(&mut self, app: &DemoApp, inst: &Instrument, ui: &mut egui::Ui) -> bool {
        let (title, apply) = match self.edit {
            Edit::Instrument => ("Instrument name", "Rename"),
            Edit::Section(None) => ("New group", "Create group"),
            Edit::Section(Some(_)) => ("Edit group", "Apply"),
            Edit::Sounds => ("Sound choices", "Apply"),
            Edit::Preset(_) => ("Save group preset", "Save preset"),
        };
        ui.set_width(390.0_f32.min(ui.ctx().content_rect().width() - 70.0).max(170.0));
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(egui::RichText::new(title).font(theme::medium_font(19.0)).color(theme::INK));
        ui.label(
            egui::RichText::new(format!("{}    /    {}", inst.name, inst.port)).size(12.5).color(theme::CREAM_META),
        );
        let mut submit = false;
        if !matches!(self.edit, Edit::Sounds) {
            let input = DemoApp::recessed_input_with(
                ui,
                &mut self.name,
                ui.available_width() - 18.0,
                "Name",
                Some("group_name"),
                Some(64),
            );
            if self.focus {
                input.request_focus();
                self.focus = false;
            }
            submit = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        }
        let max_height = (ui.ctx().content_rect().height() - 300.0).clamp(72.0, 320.0);
        match self.edit {
            Edit::Section(_) => {
                theme::section_label(ui, "Units");
                egui::ScrollArea::vertical().max_height(max_height).show(ui, |ui| {
                    for &i in &inst.units {
                        let u = &app.units[i];
                        let node = u.node_id;
                        let mut checked = self.nodes.contains(&node);
                        let mut title =
                            if inst.layout.sources.contains(&node) { app.sound_name(i) } else { u.name.clone() };
                        if let Some(group) = inst.layout.groups.iter().find(|g| g.nodes.contains(&node)) {
                            title.push_str(&format!("    ·    {}", group.name));
                        }
                        if ui.checkbox(&mut checked, egui::RichText::new(title).color(theme::CREAM)).changed() {
                            if checked {
                                self.nodes.push(node);
                            } else {
                                self.nodes.retain(|n| *n != node);
                            }
                        }
                    }
                });
                ui.label(
                    egui::RichText::new("Checked units move here. MIDI and audio connections stay in place.")
                        .size(12.0)
                        .color(theme::CREAM_META),
                );
            }
            Edit::Sounds => {
                ui.label(
                    egui::RichText::new(
                        "Choose two or more sounds to switch between. Unchecked sounds follow the part as layers.",
                    )
                    .color(theme::CREAM_META),
                );
                egui::ScrollArea::vertical().max_height(max_height).show(ui, |ui| {
                    for &r in &inst.candidates {
                        ui.horizontal(|ui| {
                            let mut checked = self.variants.contains(&r);
                            let name = app.workspace_rig_title(inst, r);
                            if ui.checkbox(&mut checked, egui::RichText::new(name).color(theme::CREAM)).changed() {
                                if checked {
                                    self.variants.push(r);
                                } else {
                                    self.variants.retain(|v| *v != r);
                                }
                                if self.selected.is_none_or(|v| !self.variants.contains(&v)) {
                                    self.selected = self.variants.first().copied();
                                }
                            }
                            if checked && theme::quiet_filter_chip(ui, "Selected", self.selected == Some(r)).clicked() {
                                self.selected = Some(r);
                            }
                        });
                    }
                });
            }
            Edit::Preset(_) => {
                ui.label(
                    egui::RichText::new(
                        "Includes the sounds, input routing, effects and groups. Available in Group presets.",
                    )
                    .color(theme::CREAM_META),
                );
                if crate::session::Session::group_path(&app.rig_presets_dir, &self.name).is_ok_and(|p| p.exists()) {
                    ui.checkbox(
                        &mut self.replace,
                        egui::RichText::new("Replace the existing preset").color(theme::CREAM),
                    );
                }
            }
            Edit::Instrument => {}
        }
        if !self.error.is_empty() {
            ui.label(egui::RichText::new(&self.error).color(theme::CABLE_AMBER));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            submit |= theme::primary_button(ui, apply).clicked();
            if theme::chip_button(ui, "Cancel", false).clicked() {
                ui.close();
            }
        });
        submit
    }

    fn apply(&self, app: &mut DemoApp, inst: &Instrument) -> Result<()> {
        let mut layout = self.original.clone();
        let name = self.name.trim().to_owned();
        if let Edit::Preset(g) = self.edit {
            app.save_group(inst, g, &name, self.replace)?;
            app.notify_patch(&format!("Saved {name}"));
            return Ok(());
        }
        ensure!(!app.rack_locked, "Unlock the rack before editing.");
        let before = GroupEdit::capture(app, matches!(self.edit, Edit::Sounds));
        match self.edit {
            Edit::Instrument => {
                layout.name = name;
                app.store_layout(self.source, layout)?;
            }
            Edit::Section(index) => {
                let i = index.unwrap_or(layout.groups.len());
                if index.is_none() {
                    layout.groups.push(Subgroup::default());
                }
                layout.groups[i].name = name;
                layout.groups[i].nodes.clear();
                for &n in &self.nodes {
                    layout.assign(n, Some(i));
                }
                app.store_layout(self.source, layout)?;
            }
            Edit::Sounds => app.set_alternatives(inst, self.variants.clone(), self.selected)?,
            Edit::Preset(_) => unreachable!(),
        }
        app.record_user_undo(UndoStep::Groups(before));
        Ok(())
    }
}

impl DemoApp {
    pub(in crate::ui) fn workspace_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.workspace_ui.dialog.take() else { return };
        let rack = self.workspace();
        let Ok(inst) = rack.find(draft.source) else { return };
        if draft.position != self.setlist.active.map(|p| p.song) || inst.layout != draft.original {
            self.notify_patch("The rack changed. Open the group again.");
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("instrument_group")).show(ctx, |ui| draft.show(self, inst, ui));
        if modal.inner {
            match draft.apply(self, inst) {
                Ok(()) => return,
                Err(e) => draft.error = e.to_string(),
            }
        } else if modal.should_close() {
            return;
        }
        self.workspace_ui.dialog = Some(draft);
    }
}

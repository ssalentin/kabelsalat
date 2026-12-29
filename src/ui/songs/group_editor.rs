//! Browsing and editing song groups never edits the working set.
use super::*;
use egui::{RichText, Ui};
use std::collections::BTreeSet;

pub(in crate::ui) struct Editor {
    original: Option<String>,
    name: String,
    before: BTreeSet<String>,
    checked: BTreeSet<String>,
    search: String,
    focus: bool,
    confirming: bool,
    error: Option<String>,
}

impl Library {
    pub(super) fn group_shortcuts_enabled(&self, ui: &Ui) -> bool {
        ui.is_enabled()
            && self.editor.is_none()
            && !typing(ui.ctx())
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.ctx().memory(|m| m.top_modal_layer().is_none())
    }

    pub(super) fn group_controls(&mut self, ui: &mut Ui) {
        let shortcuts = self.group_shortcuts_enabled(ui);
        let catalog = self.catalog.get_or_insert_with(|| Catalog::read(&self.dir));
        if self.group.as_ref().is_some_and(|g| !catalog.groups.contains_key(g)) {
            self.group = None;
        }
        if let Some(message) = &catalog.warning {
            ui.label(RichText::new(message).size(12.5).color(theme::CABLE_AMBER));
            return;
        }
        if shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::G)) {
            let mut groups = catalog.groups.keys();
            if let Some(selected) = &self.group {
                groups.find(|&g| g == selected);
            }
            self.group = groups.next().cloned();
        }
        let title = |group: Option<&str>| {
            let count = group.map_or(catalog.names.len(), |g| catalog.groups[g].len());
            format!("{}  ·  {count}", group.unwrap_or(groups::ALL))
        };
        let mut next = None;
        let mut edit = None;
        ui.horizontal(|ui| {
            let action = if self.group.is_some() { "Edit group" } else { "New group" };
            let width = ui.available_width() - theme::chip_button_width(ui, action) - ui.spacing().item_spacing.x;
            let selector = theme::Dropdown::new("song_group", title(self.group.as_deref()))
                .width(width)
                .popup_min_width(224.0)
                .show_ui(ui, |menu| {
                    if menu.item(self.group.is_none(), &title(None)) {
                        next = Some(None);
                    }
                    for group in catalog.groups.keys() {
                        if menu.item(self.group.as_ref() == Some(group), &title(Some(group))) {
                            next = Some(Some(group.clone()));
                        }
                    }
                    if self.group.is_some() {
                        menu.separator();
                        if menu.item(false, "New group…") {
                            edit = Some(None);
                        }
                    }
                })
                .on_hover_text("Filter the library by song group · Ctrl+G for the next group");
            selector.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::ComboBox,
                    ui.is_enabled(),
                    format!("Song group · {}", title(self.group.as_deref())),
                )
            });
            if theme::chip_button(ui, action, false)
                .on_hover_text("Choose a group name and check the songs to include · Ctrl+E")
                .clicked()
                || (shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::E)))
            {
                edit = Some(self.group.clone());
            }
        });
        if let Some(original) = edit {
            let before = original.as_ref().and_then(|g| catalog.groups.get(g)).cloned().unwrap_or_default();
            self.editor = Some(Editor {
                name: original.clone().unwrap_or_default(),
                original,
                checked: before.clone(),
                before,
                search: String::new(),
                focus: true,
                confirming: false,
                error: None,
            });
        }
        if let Some(group) = next {
            self.group = group;
        }
    }

    pub(in crate::ui) fn group_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.editor.take() else { return };
        let Some(catalog) = &self.catalog else { return };
        let modal = egui::Modal::new(egui::Id::unique("song_group_editor"))
            .frame(theme::dropdown_popup_frame().inner_margin(18))
            .show(ctx, |ui| editor.show(ui, catalog));
        if let Some(edit) = modal.inner {
            match self.save_group(&edit, EditBy::User) {
                Ok(_) => return,
                Err(e) => editor.error = Some(format!("{e:#}")),
            }
        } else if modal.should_close() {
            return;
        }
        self.editor = Some(editor);
    }
}

// Make Tab focus visible even on the flat, borderless action buttons.
fn clicked(response: egui::Response) -> bool {
    if response.has_focus() {
        let painter = response.ctx.layer_painter(response.layer_id);
        theme::inset_keyline(&painter, response.rect, 2.0, theme::CREAM, 1.0, 2.0);
    }
    response.clicked()
}

impl Editor {
    fn show(&mut self, ui: &mut Ui, catalog: &Catalog) -> Option<groups::Edit> {
        ui.set_width((ui.ctx().content_rect().width() - 70.0).clamp(220.0, 410.0));
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.visuals_mut().selection.stroke.color = theme::INK;
        let editing = self.original.is_some();
        let title = if self.confirming {
            "Remove song group?"
        } else if editing {
            "Edit song group"
        } else {
            "New song group"
        };
        ui.label(RichText::new(title).font(theme::medium_font(19.0)).color(theme::INK));
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).size(12.5).color(theme::CABLE_AMBER));
        }
        if let Some(name) = self.original.as_ref().filter(|_| self.confirming) {
            ui.label(
                RichText::new(format!(
                    "Remove “{name}” from the library? All songs, recordings and setlists will stay in place."
                ))
                .color(theme::INK_2),
            );
            return ui
                .horizontal(|ui| {
                    if clicked(theme::danger_button(ui, "Remove group", false)) {
                        return Some(groups::Edit::Remove { name: name.clone() });
                    }
                    if clicked(theme::chip_button(ui, "Back", false)) {
                        self.confirming = false;
                        self.error = None;
                    }
                    None
                })
                .inner;
        }

        let label = theme::section_label(ui, "Group name");
        let width = ui.available_width() - RECESSED_INPUT_CHROME;
        let input = DemoApp::recessed_input_with(
            ui,
            &mut self.name,
            width,
            "Group name",
            Some("song_group_name"),
            Some(groups::MAX_NAME),
        )
        .labelled_by(label.id);
        if self.focus {
            use egui::text::{CCursor, CCursorRange};
            input.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), input.id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(self.name.chars().count()))));
            egui::TextEdit::store_state(ui.ctx(), input.id, state);
            self.focus = false;
        }
        if input.changed() {
            self.error = None;
        }
        let mut submit = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        self.members(ui, catalog, width);
        DemoApp::stage_hairline(ui);
        ui.horizontal_wrapped(|ui| {
            submit |= clicked(theme::primary_button(ui, if editing { "Save changes" } else { "Create group" }));
            if clicked(theme::wrapped_chip_button(ui, "Cancel", false)) {
                ui.close();
            }
            if editing {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if clicked(theme::danger_button(ui, "Remove group…", false)) {
                        self.confirming = true;
                        self.error = None;
                    }
                });
            }
        });
        submit.then(|| match &self.original {
            None => groups::Edit::Create { name: self.name.clone(), songs: self.checked.clone() },
            Some(name) => groups::Edit::Update {
                name: name.clone(),
                rename_to: (name != self.name.trim()).then(|| self.name.clone()),
                add: self.checked.difference(&self.before).cloned().collect(),
                remove: self.before.difference(&self.checked).cloned().collect(),
            },
        })
    }

    fn members(&mut self, ui: &mut Ui, catalog: &Catalog, width: f32) {
        ui.horizontal(|ui| {
            theme::section_label(ui, "Songs");
            ui.label(RichText::new(format!("{} selected", self.checked.len())).size(12.5).color(theme::INK_2));
        });
        let filter = DemoApp::recessed_input_with(
            ui,
            &mut self.search,
            width,
            "Find a song to include",
            Some("song_group_filter"),
            None,
        )
        .accessible_name("Find a song to include");
        // Keep the search and action buttons stationary while filtering.
        let rows_height = catalog.names.len().clamp(3, 10) as f32 * 31.0;
        let height = (ui.ctx().content_rect().height() - 310.0).clamp(56.0, rows_height);
        let mut scroll =
            egui::ScrollArea::vertical().id_salt("group_members").max_height(height).auto_shrink([false, false]);
        if filter.changed() {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            let mut rows = catalog.visible(None, &self.search).peekable();
            if rows.peek().is_none() {
                ui.label(
                    RichText::new(if catalog.names.is_empty() { "No library songs yet." } else { "No matching songs" })
                        .color(theme::INK_2),
                );
            }
            ui.spacing_mut().interact_size.y = 28.0;
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.spacing_mut().icon_width = 16.0;
            ui.spacing_mut().icon_spacing = 8.0;
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, theme::INK_2);
            ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0, theme::CREAM);
            for song in rows {
                let mut checked = self.checked.contains(song);
                let row = ui.checkbox(&mut checked, RichText::new(song).color(theme::INK));
                if row.gained_focus() {
                    row.scroll_to_me(None);
                }
                if row.has_focus() {
                    ui.painter().hline(row.rect.x_range(), row.rect.bottom(), Stroke::new(1.0, theme::CREAM));
                }
                if row.changed() {
                    if checked {
                        self.checked.insert(song.clone());
                    } else {
                        self.checked.remove(song);
                    }
                }
            }
        });
    }
}

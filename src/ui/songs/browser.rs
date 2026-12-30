//! A view over the library catalog. Folding changes only the rows we paint.
use super::*;
use egui::{vec2, Response, Role, Sense, Ui, WidgetInfo};
use std::collections::{BTreeMap, HashMap};

struct Row<'a> {
    title: &'a str,
    also_in: Vec<&'a str>,
}

#[derive(Default)]
struct Section<'a> {
    name: &'a str,
    rows: Vec<Row<'a>>,
    listed_above: usize,
}

impl Section<'_> {
    fn count(&self) -> usize {
        self.rows.len() + self.listed_above
    }
}

/// Keep catalog order within each section. In All songs the first group owns
/// the row, even when folded. A single-group filter always shows every member.
fn sections<'a>(catalog: &'a Catalog, filter: Option<&str>, query: &str) -> Vec<Section<'a>> {
    let mut memberships: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut named = BTreeMap::new();
    for (name, members) in &catalog.groups {
        if filter.is_none() {
            named.insert(name.as_str(), Section { name, ..Default::default() });
        }
        for title in members {
            memberships.entry(title).or_default().push(name);
        }
    }

    // One flat list for a specific group or a library without groups.
    // In a grouped library this last section holds the unassigned songs.
    let mut rest = Section::default();
    for title in catalog.visible(filter, query) {
        let mut groups = memberships.remove(title.as_str()).unwrap_or_default();
        let section = if let Some(group) = filter {
            groups.retain(|&g| g != group);
            &mut rest
        } else if !groups.is_empty() {
            let first = groups.remove(0);
            for group in &groups {
                named.get_mut(*group).unwrap().listed_above += 1;
            }
            named.get_mut(first).unwrap()
        } else {
            &mut rest
        };
        section.rows.push(Row { title, also_in: groups });
    }
    let searching = !query.trim().is_empty();
    named
        .into_values()
        .filter(|s| !searching || !s.rows.is_empty())
        .chain((!rest.rows.is_empty()).then_some(rest))
        .collect()
}

impl Library {
    /// Walk in list order even when the next row is clipped by the scroll area.
    /// Tab and Space retain their usual rack and transport shortcuts.
    pub(super) fn navigate_browser(&mut self, ui: &Ui) {
        let Some(id) = self.browser_focus.take() else { return };
        if !ui.is_enabled()
            || self.editor.is_some()
            || !ui.memory(|m| m.has_focus(id))
            || egui::Popup::is_any_open(ui.ctx())
        {
            return;
        }
        for (key, direction) in
            [(Key::ArrowDown, egui::FocusDirection::Next), (Key::ArrowUp, egui::FocusDirection::Previous)]
        {
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                ui.memory_mut(|m| m.move_focus(direction));
            }
        }
    }

    /// Return true only for an explicit double click on a song. Filtering can
    /// end a preview, but closing its section keeps the chart and target intact.
    pub(super) fn browser_rows(&mut self, ui: &mut Ui, height: f32, empty_set: bool, reset_scroll: bool) -> bool {
        let Some(catalog) = &self.catalog else {
            return false;
        };
        let filter = self.group.as_deref();
        let grouped = filter.is_none() && !catalog.groups.is_empty();
        let searching = !self.query.trim().is_empty();
        let sections = sections(catalog, filter, &self.query);
        let selected =
            self.selected.as_ref().filter(|p| p.parent() == Some(&self.dir)).and_then(|p| p.file_stem()?.to_str());
        let stale = match selected {
            Some(name) => !sections.iter().any(|s| s.rows.iter().any(|r| r.title == name)),
            None => self.selected.is_some() && (filter.is_some() || searching),
        };
        let mut choose = None;
        let mut open = false;
        let mut view_group = None;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("song_names", &self.dir, filter))
            .max_height(height)
            .auto_shrink([false, true]);
        if reset_scroll {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            let width = (ui.available_width() - 9.0).max(60.0);
            if sections.is_empty() {
                let message = if searching {
                    "No matching songs"
                } else if filter.is_some() {
                    "No songs here. Choose Edit group to add songs."
                } else {
                    "No songs in this folder."
                };
                ui.label(egui::RichText::new(message).size(12.5).color(theme::INK_2));
            }
            if grouped {
                ui.spacing_mut().item_spacing.y = 3.0;
            }
            for (i, section) in sections.iter().enumerate() {
                let name = section.name;
                if grouped {
                    if i != 0 {
                        ui.add_space(7.0);
                    }
                    let folded = !searching && self.folded.contains(name);
                    let hidden = selected.filter(|&song| folded && section.rows.iter().any(|r| r.title == song));
                    let label = if !name.is_empty() {
                        name
                    } else if catalog.groups.contains_key("Unassigned") {
                        "Not in a group"
                    } else {
                        "Unassigned"
                    };
                    let r = header(ui, width, label, section, folded, searching, hidden);
                    focus(ui, &r, &mut self.browser_focus);
                    if r.clicked() && !self.folded.remove(name) {
                        self.folded.insert(name.to_owned());
                    }
                    if folded {
                        continue;
                    }
                }
                let indent = if grouped { 20.0 } else { 0.0 };
                let top = ui.cursor().top();
                for row in &section.rows {
                    // Automatic preview follows the displayed order, skipping
                    // folded sections. A live set always waits for a click.
                    if empty_set && (stale || self.preview.is_none()) && choose.is_none() {
                        choose = Some(row.title);
                    }
                    let on = choose.or(selected) == Some(row.title);
                    let r = song_button(ui, width, indent, row, on);
                    focus(ui, &r, &mut self.browser_focus);
                    if r.clicked() {
                        choose = Some(row.title);
                        open = r.double_clicked();
                    }
                }
                if section.listed_above > 0 {
                    let text = format!("{} listed above · View group", section.listed_above);
                    let r = ui
                        .horizontal(|ui| {
                            ui.add_space(indent);
                            theme::chip_button(ui, &text, false)
                                .accessible_name(format!("{name} · {text}"))
                                .on_hover_text(format!("Show all songs in {name}"))
                        })
                        .inner;
                    focus(ui, &r, &mut self.browser_focus);
                    if r.clicked() {
                        view_group = Some(name.to_owned());
                    }
                }
                if grouped && section.count() > 0 {
                    let bottom = ui.cursor().top() - ui.spacing().item_spacing.y;
                    ui.painter().vline(ui.min_rect().left() + 9.0, top..=bottom, Stroke::new(1.0, theme::HAIRLINE));
                }
            }
        });
        let path = choose.and_then(|name| Session::song_path(&self.dir, name).ok());
        if stale {
            self.leave_preview();
            self.selected = None;
        }
        if let Some(path) = path {
            self.review_file(path);
        }
        if let Some(group) = view_group {
            self.group = Some(group);
        }
        open
    }
}

fn focus(ui: &Ui, r: &Response, focused: &mut Option<egui::Id>) {
    if r.gained_focus() {
        r.scroll_to_me(None);
    }
    if r.has_focus() {
        *focused = Some(r.id);
        theme::inset_keyline(ui.painter(), r.rect, theme::RADIUS_CONTROL, theme::CREAM, 1.0, 1.5);
    }
}

fn text(ui: &Ui, rect: Rect, label: &str, font: egui::FontId, ink: Color32) -> f32 {
    let Some(galley) = review::truncate_to_width(ui.painter(), label, font, ink, rect.width()) else {
        return rect.left();
    };
    let end = rect.left() + galley.size().x;
    ui.painter().galley(rect.left_center() - vec2(0.0, galley.size().y * 0.5), galley, ink);
    end
}

fn header(
    ui: &mut Ui,
    width: f32,
    label: &str,
    section: &Section<'_>,
    folded: bool,
    searching: bool,
    hidden: Option<&str>,
) -> Response {
    let count = section.count();
    let can_fold = !searching && count > 0;
    let (_, rect) = ui.allocate_space(vec2(width, 28.0));
    let id = ui.make_persistent_id(("library_section", section.name));
    let r = ui.interact(rect, id, if can_fold { Sense::click() } else { Sense::hover() });
    let mut description = format!("{label} · {count} song{}", if count == 1 { "" } else { "s" });
    if let Some(title) = hidden {
        description.push_str(&format!("\nSelected song · {title}"));
    }
    r.widget_info(|| {
        WidgetInfo::labeled(
            if can_fold { Role::DisclosureTriangle } else { Role::Heading },
            ui.is_enabled(),
            &description,
        )
    });
    if can_fold {
        ui.ctx().accesskit_node_builder(id, |n| n.set_expanded(!folded));
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if can_fold && r.hovered() {
            p.rect_filled(rect, theme::RADIUS_CONTROL, theme::UNIT_FACE_HOVER);
        }
        let center = rect.left_center() + vec2(9.0, 0.0);
        if can_fold {
            let offsets = if folded {
                [vec2(-2.0, -4.0), vec2(2.0, 0.0), vec2(-2.0, 4.0)]
            } else {
                [vec2(-4.0, -2.0), vec2(0.0, 2.0), vec2(4.0, -2.0)]
            };
            p.add(egui::Shape::line(offsets.map(|v| center + v).to_vec(), Stroke::new(1.6, theme::CREAM_META)));
        }
        let count_rect = p.text(
            rect.right_center() - vec2(6.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            count.to_string(),
            theme::medium_font(12.5),
            theme::CREAM_META,
        );
        let mut title = rect;
        title.min.x += 20.0;
        title.max.x = count_rect.left() - 20.0;
        let end = text(ui, title, label, theme::bold_font(14.0), theme::INK);
        if hidden.is_some() {
            p.circle_filled(egui::pos2(end + 9.0, center.y), 3.0, theme::ACCENT);
        }
        let start = end + if hidden.is_some() { 19.0 } else { 9.0 };
        if start < count_rect.left() - 9.0 {
            p.hline(start..=count_rect.left() - 9.0, center.y, Stroke::new(1.0, theme::HAIRLINE));
        }
    }
    if can_fold {
        let action = if folded { "Expand" } else { "Collapse" };
        r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("{action} {description}"))
    } else {
        r.on_hover_text(description)
    }
}

fn song_button(ui: &mut Ui, width: f32, indent: f32, row: &Row<'_>, on: bool) -> Response {
    let extra = (!row.also_in.is_empty()).then(|| format!("Also in {}", row.also_in.join(" · ")));
    let height = if extra.is_some() { 44.0 } else { 30.0 };
    let (_, mut rect) = ui.allocate_space(vec2(width, height));
    rect.min.x += indent;
    let r = ui.interact(rect, ui.make_persistent_id(("library_song", row.title)), Sense::click());
    r.widget_info(|| {
        let label = extra.as_ref().map_or_else(|| row.title.to_owned(), |detail| format!("{}\n{detail}", row.title));
        WidgetInfo::selected(Role::Button, ui.is_enabled(), on, label)
    });
    if ui.is_rect_visible(rect) {
        let fill = if on {
            theme::ACCENT
        } else if r.hovered() {
            theme::HAIRLINE
        } else {
            theme::DARK_PANEL_HI
        };
        ui.painter().rect_filled(rect, theme::RADIUS_CONTROL, fill);
        let mut title = rect.shrink2(vec2(10.0, 0.0));
        if let Some(extra) = &extra {
            title.max.y = rect.center().y + 3.0;
            let subtitle = title.translate(vec2(0.0, 17.0));
            text(ui, subtitle, extra, theme::medium_font(11.5), if on { theme::PAPER_SINK } else { theme::INK_2 });
        }
        text(ui, title, row.title, theme::medium_font(13.0), if on { theme::PAPER_SINK } else { theme::INK });
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
        ui.label(row.title);
        if let Some(extra) = extra {
            ui.label(extra);
        }
        ui.label("Click to review. Double-click to open with its racks and audio.");
    })
}

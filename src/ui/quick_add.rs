//! Favorites, recents and the quick-add picker (#307).
//!
//! The picker opens over the rack with Enter or a right-click on empty rack
//! space and adds a plugin without leaving the Rack view. It is a second view
//! of the one classified plugin list (`plugins::entries`, rule 170) and runs
//! the Plugins browser's own actions (`run_browser_action`), so both add the
//! same way, honour the rack lock (rule 214) and feed the same recents.

use super::*;
use crate::plugins::{quick_search, Entry, ShelfView};

/// One row of the picker's list is this tall.
const ROW_H: f32 = 36.0;

/// The open quick-add picker.
pub(super) struct QuickAdd {
    query: String,
    /// The highlighted row.
    sel: usize,
    /// Where a right-click opened it; None = opened by key, placed centred.
    pos: Option<Pos2>,
    view: Option<ShelfView>,
    ty: Option<PluginType>,
    /// Set in the frame it opens: the click or key that opened it is not its
    /// own input, so it cannot close or pick in that frame (rule 153).
    fresh: bool,
    /// Bring the highlighted row into view on the next layout.
    reveal: bool,
    /// Keep a strip across consecutive inserts. Never persist an absolute node id.
    source: Option<u32>,
    offset: f32,
    /// Read saved presets once per opening, not on every repaint.
    chains: Vec<(String, Vec<String>)>,
    feedback: Option<String>,
    /// A star changes the sort order. Keep the same plugin highlighted.
    restore_key: Option<String>,
    /// Where it was drawn last frame.
    pub(super) rect: Rect,
}

/// Keep the result set cheap even for a large scan. Only visible rows need
/// text layout, and only the highlighted entry needs a BrowserCard.
#[derive(Clone, Copy)]
enum Row<'a> {
    Plugin(Entry<'a>),
    Chain(&'a str, &'a [String]),
}

impl Row<'_> {
    fn name(&self) -> &str {
        match self {
            Self::Plugin(e) => e.name(),
            Self::Chain(name, _) => name,
        }
    }

    fn badge(&self) -> (String, Color32) {
        match self {
            Self::Plugin(e) => (format!("{} · {}", format_tag(e), e.badge()), type_color(e.ty())),
            Self::Chain(_, units) => (format!("FX CHAIN · {} units", units.len()), theme::LIVE_TEAL),
        }
    }
}

enum Pick {
    Plugin(BrowserAction, String),
    Chain(String, Option<u32>),
}

fn type_color(ty: PluginType) -> Color32 {
    match ty {
        PluginType::Instrument => theme::ACCENT_BRIGHT,
        PluginType::Effect => theme::LIVE_TEAL,
        PluginType::MidiFx => theme::MIDI_BLUE,
        PluginType::Utility => theme::CREAM_META,
    }
}

fn format_tag(e: &Entry) -> &'static str {
    match e.source {
        crate::plugins::Source::Builtin(_) => "BUILT-IN",
        crate::plugins::Source::Clap(_) => "CLAP",
        crate::plugins::Source::Vst3(_) => "VST3",
        crate::plugins::Source::Lv2(_) => "LV2",
    }
}

fn cycle_quick_add_filter(
    view: Option<ShelfView>,
    ty: Option<PluginType>,
    step: isize,
) -> (Option<ShelfView>, Option<PluginType>) {
    let mut filters: Vec<(Option<ShelfView>, Option<PluginType>)> = Vec::with_capacity(3 + PluginType::ALL.len());
    filters.push((None, None));
    filters.push((Some(ShelfView::Favorites), None));
    filters.push((Some(ShelfView::Recent), None));
    for t in PluginType::ALL {
        filters.push((None, Some(t)));
    }
    let cur = filters
        .iter()
        .position(|&(v, t)| v == view && t == ty)
        .or_else(|| view.and_then(|v| filters.iter().position(|&(fv, _)| fv == Some(v))))
        .or_else(|| ty.and_then(|t| filters.iter().position(|&(_, ft)| ft == Some(t))))
        .unwrap_or(0);
    let next = (cur as isize + step).rem_euclid(filters.len() as isize) as usize;
    filters[next]
}

#[derive(Default)]
struct PickerKeys {
    up: bool, down: bool, page_up: bool, page_down: bool, home: bool, end: bool,
    prev: bool, next: bool, star: bool, more: bool, alternate: bool, enter: bool, close: bool,
}

impl PickerKeys {
    fn navigate(&self, sel: usize, n: usize, page: usize, reveal: &mut bool) -> usize {
        let cur = sel.min(n - 1);
        let next = if self.home { 0 }
            else if self.end { n - 1 }
            else if self.up { (cur + n - 1) % n }
            else if self.down { (cur + 1) % n }
            else if self.page_up { cur.saturating_sub(page) }
            else if self.page_down { (cur + page).min(n - 1) }
            else { cur };
        *reveal |= next != sel || self.home || self.end;
        next
    }
}

impl QuickAdd {
    fn reset_selection(&mut self) {
        self.sel = 0;
        self.reveal = true;
        self.feedback = None;
        self.restore_key = None;
    }

    fn search_controls(&mut self, ui: &mut egui::Ui) {
        let field = DemoApp::recessed_input_with(ui, &mut self.query, ui.available_width() - 18.0,
            "Search plugins, vendors and saved FX chains…", Some("quick_add_query"), None);
        if !field.has_focus() { field.request_focus(); }
        if field.changed() { self.reset_selection(); }
        ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            let mut changed = false;
            if theme::wrapped_quiet_filter_chip(ui, "All", self.view.is_none() && self.ty.is_none()).clicked() {
                self.view = None;
                self.ty = None;
                changed = true;
            }
            for (view, label) in [(ShelfView::Favorites, "★ Favorites"), (ShelfView::Recent, "Recent")] {
                let on = self.view == Some(view);
                if theme::wrapped_quiet_filter_chip(ui, label, on).clicked() {
                    self.view = if on { None } else { Some(view) };
                    changed = true;
                }
            }
            for ty in PluginType::ALL {
                let on = self.ty == Some(ty);
                if theme::wrapped_quiet_filter_chip(ui, ty.label(), on).clicked() {
                    self.ty = if on { None } else { Some(ty) };
                    changed = true;
                }
            }
            if changed { self.reset_selection(); }
        });
    }
}

fn paint_result(ui: &egui::Ui, rect: Rect, row: Row<'_>, selected: bool, starred: bool) {
    let p = ui.painter();
    if selected {
        p.rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), theme::RADIUS_CONTROL, theme::DARK_PANEL_HI);
        p.rect_filled(Rect::from_min_size(rect.min + Vec2::new(0.0, 5.0), Vec2::new(3.0, rect.height() - 10.0)), 1.0, theme::ACCENT);
    }
    let mut x = rect.left() + 12.0;
    if starred {
        p.text(Pos2::new(x, rect.center().y), egui::Align2::LEFT_CENTER, "★", FontId::proportional(12.0), theme::CABLE_AMBER);
        x += 16.0;
    }
    let (badge, color) = row.badge();
    let badge = DemoApp::ellipsized(p, &badge, FontId::proportional(10.0), color, rect.width() * 0.46);
    let at = rect.right() - 12.0 - badge.size().x;
    p.galley(Pos2::new(at, rect.center().y - badge.size().y * 0.5), badge, color);
    let title = DemoApp::ellipsized(p, row.name(), theme::medium_font(13.5), theme::CREAM, at - x - 8.0);
    p.galley(Pos2::new(x, rect.center().y - title.size().y * 0.5), title, theme::CREAM);
}

fn paint_path(ui: &mut egui::Ui, before: &str, added: &str, after: &str) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 78.0), egui::Sense::hover());
    let p = ui.painter();
    let first = r.min + Vec2::new(8.0, 13.0);
    p.line_segment([first, first + Vec2::new(0.0, 52.0)], Stroke::new(1.0, theme::CREAM_DIM));
    for (i, label) in [before, added, after].into_iter().enumerate() {
        let at = first + Vec2::new(0.0, i as f32 * 26.0);
        let col = if i == 1 { theme::CREAM } else { theme::CREAM_MID };
        if i == 1 {
            let band = Rect::from_center_size(Pos2::new(r.center().x, at.y), Vec2::new(r.width(), 24.0));
            p.rect_filled(band, theme::RADIUS_CONTROL, theme::DARK_PANEL_HI);
            p.text(band.right_center() - Vec2::new(8.0, 0.0), egui::Align2::RIGHT_CENTER, "NEW", theme::medium_font(10.0), theme::CREAM_MID);
        }
        p.circle_filled(at, 4.0, if i == 1 { theme::ACCENT } else { theme::CREAM_DIM });
        let w = r.width() - if i == 1 { 68.0 } else { 26.0 };
        let g = DemoApp::ellipsized(p, label, theme::medium_font(13.0), col, w);
        p.galley(at + Vec2::new(14.0, -g.size().y * 0.5), g, col);
    }
    resp.on_hover_text(format!("{before} → {added} → {after}"));
}

impl DemoApp {
    /// The star on a plugin card: filled when the plugin is a favorite.
    /// Returns whether it was clicked.
    pub(super) fn favorite_star(ui: &mut egui::Ui, starred: bool) -> bool {
        let (r, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
        accessibility::toggle_info(&resp, "Favorite plugin", starred);
        let col = match (starred, resp.hovered()) {
            (true, _) => theme::CABLE_AMBER,
            (false, true) => theme::CREAM,
            (false, false) => theme::CREAM_DIM,
        };
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            if starred { "★" } else { "☆" },
            FontId::proportional(14.0),
            col,
        );
        let resp = resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(if starred { "remove from favorites" } else { "add to favorites" });
        resp.clicked()
    }

    /// Star or unstar a plugin by its shelf key and write the config file.
    pub(super) fn set_plugin_favorite(&mut self, key: &str, on: bool) {
        if self.plugin_shelf.set_favorite(key, on) {
            if let Err(e) = self.plugin_shelf.save() {
                self.plugin_msg = format!("Favorites not saved: {e}");
            }
        }
    }

    /// Run what a Plugins-browser card or the quick-add picker asked for.
    /// `key` is the shelf key of the plugin an add action is for: an add
    /// that went through makes it the newest recent.
    pub(super) fn run_browser_action(&mut self, act: BrowserAction, key: Option<String>) {
        match act {
            BrowserAction::ShowType(ty) => {
                self.plugin_category = PluginCategory::of_type(ty);
                self.plugin_subtype = None;
                return;
            }
            BrowserAction::ToggleFavorite(key) => {
                let on = !self.plugin_shelf.keys(ShelfView::Favorites).contains(&key);
                self.set_plugin_favorite(&key, on);
                return;
            }
            _ => {}
        }
        if self.rack_locked {
            self.plugin_msg = "Rack is locked for editing — unlock (Ctrl+L) to add plugins".into();
            self.notify_rack_locked();
            return;
        }
        let undo = self.capture_undo();
        match act {
            BrowserAction::NewClapRig(id, name) => self.add_clap_rig(&id, &name),
            BrowserAction::NewVst3Rig(cid, name) => self.add_vst3_rig(&cid, &name),
            BrowserAction::NewLv2Rig(uri, name) => self.add_lv2_instrument_rig(&uri, &name),
            BrowserAction::AddInstrument(kind, name) => self.add_instrument_to_active_rig(kind, &name),
            BrowserAction::AddEffect(kind, name) => self.add_effect_to_active_rig(kind, &name),
            BrowserAction::AddStripEffect(src, kind, name) => self.add_strip_effect(src, kind, &name),
            BrowserAction::AddMasterEffect(kind, name) => self.add_effect_to_master(kind, &name),
            BrowserAction::AddUnwired(kind, name) => self.add_unwired_to_active_rig(kind, &name),
            BrowserAction::AddArp => self.add_arp_to_active_rig(),
            BrowserAction::AddMetronome => self.add_metronome_to_active_rig(),
            BrowserAction::AddSystemAudio => {
                if self.add_system_audio_to_active_rig(true).is_err() {
                    return;
                }
            }
            BrowserAction::AddMidiFx(plugin, name) => self.add_midi_fx_to_active_rig(plugin, &name),
            BrowserAction::ShowType(_) | BrowserAction::ToggleFavorite(_) => {}
        }
        let failed = self.plugin_msg.starts_with("Add failed") || self.plugin_msg.starts_with("At most");
        if failed { return; }
        if let Some(snap) = undo {
            self.record_user_undo(snap);
        }
        if let Some(key) = key {
            self.plugin_shelf.note_used(&key);
            if let Err(e) = self.plugin_shelf.save() {
                eprintln!("plugin recents not saved: {e}");
            }
        }
    }

    /// The agent's `set_plugin_favorite`: star or unstar an installed plugin.
    pub(super) fn plugin_favorite_tool(&mut self, args: &serde_json::Value) -> String {
        let Some(wanted) = args.get("plugin").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) else {
            return "error: give plugin = an id, cid or uri from list_plugins (e.g. builtin.delay)".into();
        };
        let Some(on) = args.get("favorite").and_then(|v| v.as_bool()) else {
            return "error: give favorite=true to star the plugin or favorite=false to unstar it".into();
        };
        if !self.plugin_lists_ready() {
            return "scanning installed plugins in the background (first run) — ask again in a few seconds".into();
        }
        let found = {
            let all = crate::plugins::entries(&self.plugins_clap, &self.plugins_lv2, &self.plugins_vst3);
            crate::plugins::find_plugin(&all, wanted).map(|e| (e.key(), e.name().to_string()))
        };
        match found {
            Ok((key, name)) => {
                self.set_plugin_favorite(&key, on);
                serde_json::json!({
                    "plugin": key,
                    "name": name,
                    "favorite": on,
                    "favorites": self.plugin_shelf.keys(ShelfView::Favorites),
                })
                .to_string()
            }
            Err(e) => format!("error: {e}"),
        }
    }

    /// Open the quick-add picker: at `pos` after a right-click, centred over
    /// the rack after Enter. A locked rack says so instead (rule 214).
    pub(super) fn open_quick_add(&mut self, pos: Option<Pos2>) {
        if self.rack_locked {
            self.notify_rack_locked();
            return;
        }
        // A pedal jump can leave the individual patch selection on a
        // different song. Never insert an effect into that hidden patch.
        if self.stage_view == StageView::Instruments {
            if let Some((song, part, _)) = self.setlist.current() {
                if !song.uses_rig(self.active_rig as u8) {
                    if self.focus_rig().is_some() {
                        self.notify_patch("Choose Play all inputs before adding to this song.");
                        return;
                    }
                    let Some(target) = part.rigs.first().or_else(|| song.parts.iter().find_map(|p| p.rigs.first())) else {
                        self.notify_patch("Add a sound first with + Add → New sound or Group presets.");
                        return;
                    };
                    self.set_active_rig(target.rig as usize);
                }
            }
        }
        // Start the background scan if it has not run (rule 57); built-in
        // units are listed at once.
        let _ = self.plugin_lists_ready();
        self.knob_menu = None;
        self.unit_menu = None;
        self.cable_menu = None;
        self.scale_menu = None;
        self.quick_add = Some(QuickAdd {
            query: String::new(),
            sel: 0,
            pos,
            view: None,
            ty: None,
            fresh: true,
            reveal: true,
            source: None,
            offset: 0.0,
            chains: self.fx_chain_listing(),
            feedback: None,
            restore_key: None,
            rect: Rect::NOTHING,
        });
    }

    fn close_quick_add(&mut self, ctx: &egui::Context) {
        self.quick_add = None;
        // The search field is gone: give the keyboard back to the rack.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    /// The action buttons and keyboard submit use the same card and source
    /// shown in the preview. Only verified linear strips are offered.
    fn quick_add_preview(
        &self, ui: &mut egui::Ui, preview: Rect, selected: Row<'_>,
        source: &mut Option<u32>, keys: &mut PickerKeys, hints: &mut String,
    ) -> Option<Pick> {
        let h = preview.height();
        let (subtitle, mut actions) = match selected {
            Row::Plugin(e) => {
                let card = BrowserCard::of(&e);
                (card.subtitle, card.actions)
            }
            Row::Chain(_, units) => (units.join(" → "), Vec::new()),
        };
        // Browser cards lead with New rack. Here Enter layers in
        // the current rack, and Shift+Enter takes the other action.
        if matches!(actions.first(), Some((_, _, BrowserAction::NewClapRig(..) | BrowserAction::NewVst3Rig(..) | BrowserAction::NewLv2Rig(..)))) {
            actions.reverse();
        }
        let insert = matches!(selected, Row::Chain(..)) || matches!(actions.first(), Some((_, _, BrowserAction::AddEffect(..))));
        let sources: Vec<_> = if insert {
            self.rig_strip_sources(self.active_rig as u8).into_iter()
                .filter_map(|u| self.strip_chain(u).map(|fx| (self.units[u].node_id, fx))).collect()
        } else { Vec::new() };
        let primary = match actions.first() {
            None => "Insert chain",
            Some((_, _, BrowserAction::AddEffect(..))) if !sources.is_empty() => "Add to strip",
            Some((label, _, _)) => *label,
        };
        let secondary = actions.get(1).map(|a| a.0);
        if sources.len() > 1 { hints.push_str("     Alt+←/→ Strip"); }
        if let Some(label) = secondary { hints.push_str(&format!("     Shift+Enter {label}")); }
        if matches!(selected, Row::Plugin(_)) { hints.push_str("     Ctrl+D Favorite"); }
        if h < 288.0 { hints.push_str("     Ctrl+Enter Keep open"); }
        ui.scope_builder(egui::UiBuilder::new().max_rect(preview), |ui| {
            ui.painter().rect_filled(preview, theme::RADIUS_CARD, theme::PAPER_SINK);
            ui.shrink_clip_rect(preview);
            ui.scope_builder(egui::UiBuilder::new().max_rect(preview.shrink(12.0)), |ui| {
                if h >= 216.0 {
                    ui.horizontal(|ui| {
                        if let Row::Plugin(e) = selected {
                            keys.star |= Self::favorite_star(ui, self.plugin_shelf.is_favorite(&e));
                        }
                        ui.add(egui::Label::new(egui::RichText::new(selected.name()).font(theme::medium_font(18.0)).color(theme::INK)).truncate());
                    });
                    ui.add(egui::Label::new(egui::RichText::new(&subtitle).size(12.0).color(theme::INK_2)).truncate()).on_hover_text(&subtitle);
                    ui.add_space(4.0);
                    Self::stage_hairline(ui);
                    ui.add_space(3.0);
                }
                if insert && !sources.is_empty() {
                    let mut at = sources.iter().position(|(id, _)| Some(*id) == *source).unwrap_or(0);
                    ui.horizontal(|ui| {
                        if sources.len() > 1 {
                            keys.prev |= theme::chip_button(ui, "←", false).on_hover_text("Previous strip (Alt+Left)").clicked();
                            keys.next |= theme::chip_button(ui, "→", false).on_hover_text("Next strip (Alt+Right)").clicked();
                            if keys.prev { at = (at + sources.len() - 1) % sources.len(); }
                            if keys.next { at = (at + 1) % sources.len(); }
                        }
                        let title = format!("Strip {} · {}", at + 1, self.unit_display_name(sources[at].0));
                        ui.add(egui::Label::new(egui::RichText::new(title).size(13.0).color(theme::INK)).truncate());
                    });
                    let (src, fx) = &sources[at];
                    *source = Some(*src);
                    if h >= 252.0 {
                        let mut path = vec![self.unit_display_name(*src)];
                        path.extend(fx.iter().map(|&u| sentence_case(&self.units[u].name)));
                        paint_path(ui, &path.join(" → "), selected.name(), "Rack bus");
                    }
                } else {
                    if insert { *source = None; }
                    let route = match actions.first() {
                        Some((_, _, BrowserAction::AddInstrument(..))) => Some(("Keys", "Rack bus")),
                        Some((_, _, BrowserAction::AddArp | BrowserAction::AddMidiFx(..))) => Some(("Keys", "Instruments")),
                        _ => None,
                    };
                    if let Some((before, after)) = route.filter(|_| h >= 252.0) {
                        paint_path(ui, before, selected.name(), after);
                    } else {
                        let hint = match actions.first() {
                            _ if insert => "Custom wiring · Add unpatched, then use Tab to connect the unit.",
                            Some((_, _, BrowserAction::AddInstrument(..))) => "Keys → Layer → Rack bus",
                            Some((_, _, BrowserAction::AddMetronome)) => "Metronome → Rack bus",
                            Some((_, _, BrowserAction::AddSystemAudio)) => "System audio → Master out",
                            Some((_, _, BrowserAction::AddUnwired(..))) => "Patch on the back with Tab.",
                            _ => "Keys → MIDI FX → Instruments",
                        };
                        let label = egui::Label::new(egui::RichText::new(hint).size(12.5).color(theme::CREAM_MID));
                        ui.add(if h >= 180.0 { label.wrap() } else { label.truncate() }).on_hover_text(hint);
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        keys.enter |= theme::primary_button(ui, primary).on_hover_text("Enter").clicked();
                        if let Some(label) = secondary {
                            keys.alternate |= theme::chip_button(ui, label, false).on_hover_text("Shift+Enter").clicked();
                        }
                    });
                    if h >= 288.0 {
                        keys.more |= theme::quiet_filter_chip(ui, "Add and keep open   Ctrl+Enter", false).clicked();
                    }
                });
            });
        });
        if !keys.star && (keys.enter || keys.alternate || keys.more) {
            return match selected {
                Row::Chain(name, _) => Some(Pick::Chain(name.into(), *source)),
                Row::Plugin(e) if !actions.is_empty() => {
                    let at = usize::from(keys.alternate && actions.len() > 1);
                    let act = match (actions.swap_remove(at).2, *source) {
                        (BrowserAction::AddEffect(kind, name), Some(src)) => BrowserAction::AddStripEffect(src, kind, name),
                        (act, _) => act,
                    };
                    Some(Pick::Plugin(act, e.key()))
                }
                _ => None,
            };
        }
        None
    }

    /// The quick-add picker, drawn over the rack while it is open.
    pub(super) fn quick_add_ui(&mut self, ctx: &egui::Context) {
        let Some(mut qa) = self.quick_add.take() else { return };
        if !self.stage_view.is_rack() {
            self.close_quick_add(ctx);
            return;
        }
        let fresh = std::mem::take(&mut qa.fresh);

        // Keys before the search field sees them. Shift+Enter / Shift+Tab are
        // asked before unmodified Enter / Tab (rule 143).
        let mut keys = PickerKeys::default();
        if !fresh {
            ctx.input_mut(|i| {
                // A held Enter must not repeatedly insert the first recent.
                i.events.retain(|e| !matches!(e, egui::Event::Key { key: Key::Enter, repeat: true, .. }));
                let prev_tab = i.consume_key(Modifiers::SHIFT, Key::Tab);
                let next_tab = !prev_tab && i.consume_key(Modifiers::NONE, Key::Tab);
                if prev_tab || next_tab {
                    i.events.retain(|ev| !matches!(ev, egui::Event::Text(t) if t == "\t"));
                }
                keys = PickerKeys {
                    up: i.consume_key(Modifiers::NONE, Key::ArrowUp),
                    down: i.consume_key(Modifiers::NONE, Key::ArrowDown),
                    page_up: i.consume_key(Modifiers::NONE, Key::PageUp),
                    page_down: i.consume_key(Modifiers::NONE, Key::PageDown),
                    home: i.consume_key(Modifiers::NONE, Key::Home),
                    end: i.consume_key(Modifiers::NONE, Key::End),
                    prev: i.consume_key(Modifiers::ALT, Key::ArrowLeft),
                    next: i.consume_key(Modifiers::ALT, Key::ArrowRight),
                    star: i.consume_key(Modifiers::COMMAND, Key::D),
                    more: i.consume_key(Modifiers::COMMAND, Key::Enter),
                    alternate: i.consume_key(Modifiers::SHIFT, Key::Enter),
                    enter: i.consume_key(Modifiers::NONE, Key::Enter),
                    close: i.consume_key(Modifiers::NONE, Key::Escape),
                };
                if prev_tab || next_tab {
                    (qa.view, qa.ty) = cycle_quick_add_filter(qa.view, qa.ty, if prev_tab { -1 } else { 1 });
                    qa.reset_selection();
                }
            });
        }
        if keys.close || self.rack_locked {
            self.close_quick_add(ctx);
            if self.rack_locked { self.notify_rack_locked(); }
            return;
        }

        let stage = self.stage_rect;
        let width = (stage.width() - 24.0).clamp(240.0, 770.0);
        let pos = match qa.pos {
            Some(p) => p + Vec2::new(6.0, 6.0),
            None => Pos2::new(stage.center().x - width * 0.5, stage.top() + ((stage.height() - 490.0) * 0.4).max(8.0)),
        };
        let mut picked = None;
        let mut favorite = None;
        let area = egui::Area::new(egui::Id::unique("quick_add"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .constrain_to(stage)
            .show(ctx, |ui| {
                theme::dropdown_popup_frame().inner_margin(egui::Margin::same(14)).show(ui, |ui| {
                    ui.set_width(width - 30.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            keys.close |= theme::quiet_filter_chip(ui, "Close  Esc", false).clicked();
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let title = format!("Add to {}", self.rig_name(self.active_rig));
                                ui.add(egui::Label::new(egui::RichText::new(title).font(theme::medium_font(19.0)).color(theme::INK)).truncate());
                            });
                        });
                    });
                    qa.search_controls(ui);

                    // Resolve results *after* input so typing and Enter in one
                    // frame can never insert the previous result.
                    let all = crate::plugins::entries(&self.plugins_clap, &self.plugins_lv2, &self.plugins_vst3);
                    let hits = quick_search(&all, &qa.query, &self.plugin_shelf, qa.view, qa.ty);
                    let mut rows = Vec::new();
                    if qa.view.is_none() && qa.ty.is_none_or(|t| t == PluginType::Effect) {
                        let query = qa.query.to_lowercase();
                        for (name, units) in &qa.chains {
                            let hay = format!("{name} {} fx chain", units.join(" ")).to_lowercase();
                            if query.split_whitespace().all(|w| hay.contains(w)) {
                                rows.push(Row::Chain(name, units.as_slice()));
                            }
                        }
                    }
                    rows.extend(hits.into_iter().map(Row::Plugin));

                    Self::stage_hairline(ui);
                    let used = ui.next_widget_position().y - ui.min_rect().top();
                    let extra = if width >= 610.0 { 0.0 } else { 106.0 };
                    let page = ((stage.height() - used - 82.0 - extra) / ROW_H).floor().clamp(1.0, 9.0) as usize;
                    let h = ROW_H * page as f32;
                    let wide = width >= 610.0;
                    let list_w = if wide { (ui.available_width() * 0.56).floor() } else { ui.available_width() };
                    if rows.is_empty() {
                        qa.sel = 0;
                        ui.set_min_height(used + h);
                        let msg = match (qa.query.is_empty(), qa.view) {
                            (false, _) => "No matches. Try a shorter name or reset the filters.",
                            (true, Some(ShelfView::Favorites)) => "No favorites here yet. Star a result in All with Ctrl+D.",
                            (true, Some(ShelfView::Recent)) => "Plugins you add will appear here.",
                            _ => "No units in this category.",
                        };
                        ui.add(egui::Label::new(egui::RichText::new(msg).color(theme::INK_2)).wrap());
                        if theme::chip_button(ui, "Reset filters", false).clicked() {
                            qa.view = None;
                            qa.ty = None;
                            qa.query.clear();
                            qa.reset_selection();
                        }
                        return;
                    }

                    if let Some(key) = qa.restore_key.take() {
                        if let Some(at) = rows.iter().position(|row| matches!(row, Row::Plugin(e) if e.has_key(&key))) {
                            qa.sel = at;
                        }
                    }
                    let n = rows.len();
                    qa.sel = keys.navigate(qa.sel, n, page, &mut qa.reveal);
                    let (body, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::hover());
                    let mut list = body;
                    list.set_width(list_w);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut scroll = egui::ScrollArea::vertical()
                            .id_salt("quick_add_scroll")
                            .min_scrolled_height(h)
                            .max_height(h)
                            .auto_shrink([false, false]);
                        if std::mem::take(&mut qa.reveal) {
                            let top = qa.sel as f32 * ROW_H;
                            scroll = scroll.vertical_scroll_offset(qa.offset.clamp(top + ROW_H - h, top));
                        }
                        let moved = ctx.input(|i| i.pointer.delta() != Vec2::ZERO);
                        let output = scroll.show_rows(ui, ROW_H, n, |ui, range| {
                            for index in range {
                                let row = rows[index];
                                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), egui::Sense::click());
                                if resp.hovered() && moved { qa.sel = index; }
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, qa.sel == index, row.name()));
                                if resp.clicked() {
                                    qa.sel = index;
                                    keys.alternate = ctx.input(|i| i.modifiers.shift);
                                    keys.enter = true;
                                }
                                resp.on_hover_cursor(CursorIcon::PointingHand);
                                let starred = matches!(row, Row::Plugin(e) if self.plugin_shelf.is_favorite(&e));
                                paint_result(ui, rect, row, qa.sel == index, starred);
                            }
                        });
                        qa.offset = output.state.offset().y;
                    });

                    let selected = rows[qa.sel];
                    let mut preview = body;
                    if wide {
                        preview.min.x = list.right() + 12.0;
                        preview.max.y = preview.max.y.max(preview.min.y + 96.0);
                    } else {
                        preview = ui.allocate_exact_size(Vec2::new(ui.available_width(), 100.0), egui::Sense::hover()).0;
                    }
                    let mut hints = String::from("↑↓ Choose     Tab Filter     Enter Add");
                    picked = self.quick_add_preview(ui, preview, selected, &mut qa.source, &mut keys, &mut hints);
                    if keys.star {
                        if let Row::Plugin(e) = selected {
                            favorite = Some((e.key(), !self.plugin_shelf.is_favorite(&e)));
                        }
                    }
                    Self::stage_hairline(ui);
                    let status = if !self.plugins_loaded { "Scanning installed plugins…" } else {
                        qa.feedback.as_deref().unwrap_or(&hints)
                    };
                    ui.add(egui::Label::new(egui::RichText::new(format!("{} / {n}     {status}", qa.sel + 1)).size(11.5).color(theme::CREAM_MID)).truncate());
                });
            });
        qa.rect = area.response.rect;
        let outside = !fresh && ctx.input(|i| i.pointer.primary_clicked() || i.pointer.secondary_clicked())
            && !ctx.pointer_interact_pos().is_some_and(|p| qa.rect.contains(p));
        if keys.close || outside {
            self.close_quick_add(ctx);
            return;
        }
        if let Some((key, on)) = favorite {
            self.set_plugin_favorite(&key, on);
            qa.restore_key = Some(key);
            qa.reveal = true;
        }
        if let Some(pick) = picked {
            let in_workspace = self.stage_view == StageView::Instruments;
            if in_workspace && self.setlist.current().is_some_and(|(song, _, _)| !song.uses_rig(self.active_rig as u8)) {
                self.notify_patch("The song changed. Reopen Add unit for the new song.");
                self.close_quick_add(ctx);
                return;
            }
            let count = self.rig_count();
            match pick {
                Pick::Chain(name, source) => self.ui_insert_fx_chain(&name, self.active_rig as u8, source),
                Pick::Plugin(act, key) => {
                    self.run_browser_action(act, Some(key));
                    self.notify_patch(&self.plugin_msg.clone());
                }
            }
            if in_workspace && self.stage_view == StageView::Rack {
                self.stage_view = StageView::Instruments;
                if self.rig_count() > count {
                    self.join_current_part(count);
                }
            }
            if !keys.more {
                self.close_quick_add(ctx);
                return;
            }
            qa.query.clear();
            qa.reset_selection();
            qa.feedback = Some(self.plugin_msg.clone());
        }
        self.quick_add = Some(qa);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Vec2 = Vec2::new(1280.0, 800.0);
    const DEXED: &str = "clap:com.digital-suburban.dexed";

    /// The demo rack with a finished plugin scan: Dexed (CLAP instrument)
    /// and one LV2 reverb next to the built-in units.
    fn app() -> DemoApp {
        let mut app = DemoApp::new_with_sink(None);
        app.plugins_loaded = true;
        app.plugins_clap = vec![ClapPluginInfo {
            id: "com.digital-suburban.dexed".into(),
            name: "Dexed".into(),
            vendor: "Digital Suburban".into(),
            features: vec!["instrument".into(), "synthesizer".into()],
        }];
        app.plugins_lv2 = vec![Lv2PluginInfo {
            uri: "http://example.org/roomverb".into(),
            name: "Room Reverb".into(),
            author: "Example".into(),
            lv2_class: "ReverbPlugin".into(),
            num_ports: 4,
            is_instrument: false,
            is_midi_fx: false,
            has_ui: false,
            bundle_path: String::new(),
        }];
        app
    }

    /// Real frames through `frame_ui`, with a clock that moves (popups fade
    /// in, rule 101).
    struct Bench {
        ctx: egui::Context,
        size: Vec2,
        t: f64,
    }

    impl Bench {
        fn new(size: Vec2) -> Self {
            Self { ctx: egui::Context::default(), size, t: 0.0 }
        }

        fn frame_with(&mut self, app: &mut DemoApp, events: Vec<egui::Event>, modifiers: Modifiers) -> Vec<(String, Rect)> {
            self.t += 0.1;
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, self.size));
            raw.time = Some(self.t);
            raw.focused = true;
            raw.events = std::iter::once(egui::Event::ModifiersChanged(modifiers)).chain(events).collect();
            eframe::App::raw_input_hook(app, &self.ctx, &mut raw);
            let mut out = self.ctx.run_ui(raw, |ui| app.frame_ui(ui));
            out.textures_delta.clear(); // rule 11
            out.shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect()
        }

        fn frame(&mut self, app: &mut DemoApp) -> Vec<(String, Rect)> {
            self.frame_with(app, vec![], Modifiers::NONE)
        }

        /// Settle the layout (rule 212), then one more frame whose texts are returned.
        fn settle(&mut self, app: &mut DemoApp) -> Vec<(String, Rect)> {
            for _ in 0..3 {
                self.frame(app);
            }
            self.frame(app)
        }

        fn key(&mut self, app: &mut DemoApp, key: Key, modifiers: Modifiers) {
            let ev = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            self.frame_with(app, vec![ev(true)], modifiers);
            self.frame_with(app, vec![ev(false)], Modifiers::NONE);
        }

        fn type_text(&mut self, app: &mut DemoApp, text: &str) {
            self.frame_with(app, vec![egui::Event::Text(text.into())], Modifiers::NONE);
            self.frame(app);
        }

        /// Move, press and release on frames of their own, as a hand does.
        fn click(&mut self, app: &mut DemoApp, pos: Pos2, button: egui::PointerButton) {
            let b = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
            self.frame_with(app, vec![egui::Event::PointerMoved(pos)], Modifiers::NONE);
            self.frame_with(app, vec![b(true)], Modifiers::NONE);
            self.frame_with(app, vec![b(false)], Modifiers::NONE);
        }
    }

    fn find<'a>(texts: &'a [(String, Rect)], text: &str) -> Option<&'a Rect> {
        texts.iter().find(|(t, _)| t == text).map(|(_, r)| r)
    }

    /// The star on the card titled `title`: the star glyph on the title's row.
    fn star_of(texts: &[(String, Rect)], title: &str) -> Pos2 {
        let row = find(texts, title).unwrap_or_else(|| panic!("no card titled {title}"));
        texts
            .iter()
            .filter(|(t, r)| (t == "☆" || t == "★") && (r.center().y - row.center().y).abs() < 14.0 && r.left() > row.left())
            .min_by(|a, b| a.1.left().total_cmp(&b.1.left()))
            .unwrap_or_else(|| panic!("no star on the row of {title}"))
            .1
            .center()
    }

    /// Empty rack space: a stage point the rack's hit-test calls background,
    /// away from `avoid`.
    fn empty_rack_point(app: &DemoApp, avoid: Rect) -> Pos2 {
        let s = app.stage_rect;
        for iy in 1..40 {
            for ix in 1..40 {
                let p = Pos2::new(s.left() + s.width() * ix as f32 / 40.0, s.bottom() - s.height() * iy as f32 / 40.0);
                if matches!(app.hit_test(p), Hit::Background) && !avoid.expand(20.0).contains(p) && !app.back_controls_rect.contains(p) {
                    return p;
                }
            }
        }
        panic!("no empty rack space in {s:?}");
    }

    fn count(app: &DemoApp, kind: DspKind) -> usize {
        app.units.iter().filter(|u| matches!(&u.node_kind, UnitKind::Dsp(k) if *k == kind)).count()
    }

    #[test]
    fn a_starred_plugin_is_under_favorites_and_an_added_one_under_recent() {
        let mut app = app();
        app.stage_view = StageView::Plugins;
        let mut b = Bench::new(Vec2::new(1600.0, 1000.0));
        let texts = b.settle(&mut app);
        assert!(find(&texts, "★ Favorites (0)").is_some(), "the Favorites chip shows its count");
        assert!(find(&texts, "Recent (0)").is_some());

        // Star Dexed on its card.
        b.click(&mut app, star_of(&texts, "Dexed"), egui::PointerButton::Primary);
        assert_eq!(app.plugin_shelf.keys(ShelfView::Favorites), [DEXED]);
        assert_eq!(app.stage_view, StageView::Plugins, "starring adds nothing to the rack");
        let texts = b.settle(&mut app);
        let chip = find(&texts, "★ Favorites (1)").expect("the chip counts the favorite").center();

        // The Favorites filter shows it alone, and survives its opening click.
        b.click(&mut app, chip, egui::PointerButton::Primary);
        assert_eq!(app.plugin_shelf_view, Some(ShelfView::Favorites));
        let texts = b.settle(&mut app);
        assert!(find(&texts, "Dexed").is_some());
        assert!(find(&texts, "Delay").is_none() && find(&texts, "Room Reverb").is_none(), "only favorites are listed");

        // Unstar it there: the shelf says how to fill it.
        b.click(&mut app, star_of(&texts, "Dexed"), egui::PointerButton::Primary);
        assert!(app.plugin_shelf.keys(ShelfView::Favorites).is_empty());
        let texts = b.settle(&mut app);
        assert!(texts.iter().any(|(t, _)| t.contains("No favorites here yet")), "an empty shelf explains itself");

        // Add the Limiter from its card: it becomes the newest recent.
        app.plugin_shelf_view = None;
        app.plugin_filter = "limiter".into();
        let texts = b.settle(&mut app);
        let add = find(&texts, "Add to rack").expect("the Limiter card's button").center();
        let before = count(&app, DspKind::Limiter);
        b.click(&mut app, add, egui::PointerButton::Primary);
        assert_eq!(count(&app, DspKind::Limiter), before + 1, "{}", app.plugin_msg);
        assert_eq!(app.plugin_shelf.keys(ShelfView::Recent), ["builtin:builtin.limiter"]);

        app.stage_view = StageView::Plugins;
        app.plugin_filter.clear();
        let texts = b.settle(&mut app);
        let chip = find(&texts, "Recent (1)").expect("the Recent chip counts it").center();
        b.click(&mut app, chip, egui::PointerButton::Primary);
        let texts = b.settle(&mut app);
        assert!(find(&texts, "Limiter").is_some() && find(&texts, "Dexed").is_none());
    }

    #[test]
    fn a_locked_rack_still_stars_but_adds_nothing_and_keeps_recents() {
        let mut app = app();
        app.set_rack_locked(true);
        app.run_browser_action(BrowserAction::ToggleFavorite(DEXED.into()), None);
        assert_eq!(app.plugin_shelf.keys(ShelfView::Favorites), [DEXED], "a favorite is no rack edit");
        let before = app.units.len();
        app.run_browser_action(
            BrowserAction::AddEffect(NodeKind::Dsp(DspKind::Reverb), "Reverb".into()),
            Some("builtin:builtin.reverb".into()),
        );
        assert_eq!(app.units.len(), before);
        assert!(app.plugin_shelf.keys(ShelfView::Recent).is_empty(), "a refused add is no recent");
        assert!(app.plugin_msg.contains("locked"), "{}", app.plugin_msg);
    }

    #[test]
    fn enter_opens_quick_add_and_enter_adds_the_best_match_to_the_rig_in_view() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        let (dock, reverbs) = (app.dock, count(&app, DspKind::Reverb));
        assert!(app.quick_add.is_none());

        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_some(), "Enter on the rack opens the picker");
        // It survives the key that opened it and the frames after (rule 153).
        let texts = b.settle(&mut app);
        assert!(app.quick_add.is_some());
        assert!(typing(&b.ctx), "the search field has the keyboard");
        assert!(find(&texts, &format!("Add to {}", app.rig_name(app.active_rig))).is_some(), "it names the rack it adds to");
        let qa = app.quick_add.as_ref().unwrap().rect;
        assert!(app.stage_rect.expand(1.0).contains_rect(qa), "over the rack: {qa:?} in {:?}", app.stage_rect);

        // Typed letters go to the search, not to rack shortcuts (V is the
        // keyboard dock, R/E are laptop keys).
        b.type_text(&mut app, "rev");
        assert_eq!(app.quick_add.as_ref().unwrap().query, "rev");
        assert_eq!(app.dock, dock, "V did not toggle the dock");
        assert_eq!(app.stage_view, StageView::Rack);
        let texts = b.frame(&mut app);
        let (reverb, room) = (find(&texts, "Reverb").expect("Reverb listed"), find(&texts, "Room Reverb").expect("Room Reverb listed"));
        assert!(reverb.top() < room.top(), "the closest name is the first row");
        assert!(find(&texts, "Dexed").is_none(), "what does not match is not listed");

        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_none(), "picking closes the picker");
        assert_eq!(count(&app, DspKind::Reverb), reverbs + 1, "{}", app.plugin_msg);
        assert_eq!(app.stage_view, StageView::Rack, "without leaving the rack");
        assert_eq!(app.plugin_shelf.keys(ShelfView::Recent), ["builtin:builtin.reverb"]);
        b.frame(&mut app);
        assert!(!typing(&b.ctx), "the rack has the keyboard back");
        assert!(app.active_patch_notice().is_some_and(|n| n.contains("Reverb")), "the rack says what was added");

        // The next Enter opens it again, with the recent on top.
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        let texts = b.settle(&mut app);
        let first = texts
            .iter()
            .filter(|(_, r)| app.quick_add.as_ref().unwrap().rect.contains_rect(*r) && r.height() > 8.0)
            .filter(|(t, _)| ["Reverb", "Delay", "Dexed", "Filter"].contains(&t.as_str()))
            .min_by(|a, c| a.1.top().total_cmp(&c.1.top()))
            .map(|(t, _)| t.clone());
        assert_eq!(first.as_deref(), Some("Reverb"), "the plugin added last heads the list");
    }

    #[test]
    fn quick_add_uses_the_current_song_and_new_sounds_join_only_the_playing_part() {
        use crate::setlist::{Part, PartRig, Song};
        let mut app = app();
        app.load_multi_rig_demo();
        app.setlist.songs = vec![
            Song::new("Previous", vec![Part::new("Verse", vec![PartRig::new(0)])]),
            Song::new("Next", vec![
                Part::new("Intro", vec![PartRig::new(1)]),
                Part::new("End", vec![PartRig::new(1)]),
            ]),
        ];
        app.set_active_rig(0);
        app.select_setlist(1, 0).unwrap();
        app.stage_view = StageView::Instruments;
        let count = app.rig_count();
        let previous = app.setlist.songs.clone();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.frame(&mut app);
        assert_eq!(app.active_rig, 1);
        b.type_text(&mut app, "dexed");
        b.key(&mut app, Key::Enter, Modifiers::SHIFT);
        b.settle(&mut app);
        assert_eq!(app.stage_view, StageView::Instruments);
        assert_eq!(app.rig_count(), count + 1, "{}", app.plugin_msg);
        assert_eq!(app.setlist.songs[0], previous[0]);
        assert_eq!(app.setlist.songs[1].parts[1], previous[1].parts[1]);
        assert!(app.setlist.songs[1].parts[0].rigs.iter().any(|r| r.rig as usize == count));
        assert!(app.rig_zones[count].live);
        assert!(app.units.iter().enumerate().any(|(i, u)| u.rig as usize == count && app.visible(i) && app.is_instrument_unit(u)));
        app.undo_agent(true).unwrap();
        assert_eq!(app.setlist.songs, previous);
    }

    #[test]
    fn arrows_choose_a_row_and_shift_enter_takes_the_other_action() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        let rigs = app.rig_count();

        // Enter layers an instrument into the rig in view.
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.frame(&mut app);
        b.type_text(&mut app, "dxd");
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert_eq!(app.rig_count(), rigs, "{}", app.plugin_msg);
        assert_eq!(app.units.iter().filter(|u| u.name == "DEXED").count(), 1, "{}", app.plugin_msg);

        // Shift+Enter makes a new rig of it.
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.frame(&mut app);
        b.type_text(&mut app, "dexed");
        b.key(&mut app, Key::Enter, Modifiers::SHIFT);
        assert!(app.quick_add.is_none());
        assert_eq!(app.rig_count(), rigs + 1, "{}", app.plugin_msg);

        // Arrow down moves to the second row; up wraps back.
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.frame(&mut app);
        b.type_text(&mut app, "reverb");
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 0);
        b.key(&mut app, Key::ArrowDown, Modifiers::NONE);
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 1);
        b.key(&mut app, Key::ArrowUp, Modifiers::NONE);
        b.key(&mut app, Key::ArrowUp, Modifiers::NONE);
        assert!(app.quick_add.as_ref().unwrap().sel >= 2, "up from the first row wraps to the last");
        b.key(&mut app, Key::ArrowDown, Modifiers::NONE);
        b.key(&mut app, Key::ArrowDown, Modifiers::NONE);
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 1, "down from the last wraps to the first, then the second");
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.plugin_msg.contains("Room reverb"), "{}", app.plugin_msg);
        assert_eq!(app.plugin_shelf.keys(ShelfView::Recent)[0], "lv2:http://example.org/roomverb");
    }

    #[test]
    fn a_right_click_on_empty_rack_space_opens_quick_add_and_a_click_outside_closes_it() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        let empty = empty_rack_point(&app, Rect::NOTHING);

        b.click(&mut app, empty, egui::PointerButton::Secondary);
        assert!(app.quick_add.is_some(), "right-click on empty rack space opens the picker");
        // The click that opened it does not close it (rule 153).
        b.settle(&mut app);
        let qa = app.quick_add.as_ref().expect("still open after its opening click").rect;
        assert!(app.stage_rect.expand(1.0).contains_rect(qa), "{qa:?}");
        assert!(qa.expand(12.0).contains(empty) || !app.stage_rect.contains(empty + Vec2::splat(200.0)), "it opens at the click: {qa:?} / {empty:?}");

        // A row click adds: the Delay row.
        b.type_text(&mut app, "limiter");
        let texts = b.frame(&mut app);
        let row = find(&texts, "Limiter").expect("the Limiter row").center();
        let before = count(&app, DspKind::Limiter);
        b.click(&mut app, row, egui::PointerButton::Primary);
        assert!(app.quick_add.is_none());
        assert_eq!(count(&app, DspKind::Limiter), before + 1, "{}", app.plugin_msg);

        // A click outside closes it and selects nothing on the rack.
        b.settle(&mut app);
        let empty = empty_rack_point(&app, Rect::NOTHING);
        b.click(&mut app, empty, egui::PointerButton::Secondary);
        b.settle(&mut app);
        let qa = app.quick_add.as_ref().expect("open again").rect;
        let units = app.units.len();
        let away = empty_rack_point(&app, qa);
        b.click(&mut app, away, egui::PointerButton::Primary);
        assert!(app.quick_add.is_none(), "a click outside closes it");
        assert_eq!(app.units.len(), units);

        // Escape closes it too, and stays on the rack.
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_some());
        b.frame(&mut app);
        b.key(&mut app, Key::Escape, Modifiers::NONE);
        assert!(app.quick_add.is_none());
        assert_eq!(app.stage_view, StageView::Rack);
    }

    #[test]
    fn a_right_click_on_a_unit_opens_its_menu_not_quick_add() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        let ui = app.units.iter().position(|u| matches!(u.node_kind, UnitKind::Dsp(DspKind::Delay))).unwrap();
        let on_unit = (0..40)
            .flat_map(|iy| (0..40).map(move |ix| (ix, iy)))
            .map(|(ix, iy)| {
                let s = app.stage_rect;
                Pos2::new(s.left() + s.width() * ix as f32 / 40.0, s.top() + s.height() * iy as f32 / 40.0)
            })
            .find(|p| matches!(app.hit_test(*p), Hit::Unit(u) if u == ui))
            .expect("a point on the Delay's plate");
        b.click(&mut app, on_unit, egui::PointerButton::Secondary);
        assert!(app.unit_menu.is_some());
        assert!(app.quick_add.is_none(), "a unit keeps its own menu");
        // A right-click on empty space now only dismisses that menu.
        b.frame(&mut app);
        let empty = empty_rack_point(&app, app.unit_menu_rect);
        b.click(&mut app, empty, egui::PointerButton::Secondary);
        assert!(app.unit_menu.is_none());
        assert!(app.quick_add.is_none(), "the click that dismisses a menu opens nothing");
    }

    #[test]
    fn a_locked_rack_says_so_instead_of_opening_quick_add() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        app.set_rack_locked(true);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_none());
        assert!(app.active_patch_notice().is_some_and(|n| n.contains("locked")), "{:?}", app.active_patch_notice());
        let empty = empty_rack_point(&app, Rect::NOTHING);
        b.click(&mut app, empty, egui::PointerButton::Secondary);
        assert!(app.quick_add.is_none());

        // Locked while the picker is open (an agent's set_rack_locked): the
        // pick is refused.
        app.set_rack_locked(false);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.frame(&mut app);
        b.type_text(&mut app, "reverb");
        app.set_rack_locked(true);
        let before = app.units.len();
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert_eq!(app.units.len(), before, "no unit is added to a locked rack");
        assert!(app.plugin_shelf.keys(ShelfView::Recent).is_empty());
    }

    #[test]
    fn enter_opens_nothing_outside_the_rack_view_or_while_a_text_field_has_focus() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        app.stage_view = StageView::Mixer;
        b.settle(&mut app);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_none(), "Enter in the Mixer is not quick-add");
        // Leaving the rack closes an open picker.
        app.stage_view = StageView::Rack;
        b.settle(&mut app);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_some());
        app.stage_view = StageView::Plugins;
        b.frame(&mut app);
        assert!(app.quick_add.is_none());
        b.frame(&mut app);
        b.frame(&mut app);
        assert!(!typing(&b.ctx), "the picker's field does not keep the keyboard");
    }

    #[test]
    fn quick_add_fits_small_windows_and_keeps_its_text_inside() {
        for size in [Vec2::new(560.0, 500.0), Vec2::new(760.0, 520.0), Vec2::new(1000.0, 700.0), SIZE] {
            for query in ["", "re"] {
                let mut app = app();
                app.plugin_shelf.set_favorite(DEXED, true);
                let mut b = Bench::new(size);
                b.settle(&mut app);
                b.key(&mut app, Key::Enter, Modifiers::NONE);
                b.frame(&mut app);
                if !query.is_empty() {
                    b.type_text(&mut app, query);
                }
                let texts = b.settle(&mut app);
                let qa = app.quick_add.as_ref().expect("open").rect;
                let window = Rect::from_min_size(Pos2::ZERO, size);
                assert!(window.contains_rect(qa), "{size:?} '{query}': {qa:?} leaves the window");
                assert!(app.stage_rect.expand(1.0).contains_rect(qa), "{size:?} '{query}': {qa:?} leaves the stage {:?}", app.stage_rect);
                // The rack is still painted behind the opaque popup. Only
                // inspect text drawn from its first widget onward in paint order.
                let start = texts.iter().position(|(t, _)| t == "Close  Esc").expect("picker header");
                let inside = &texts[start..];
                assert!(!query.is_empty() || inside.iter().any(|(t, _)| t == "Dexed"), "{size:?} '{query}': the favorite is listed");
                for (t, r) in inside {
                    // An empty TextEdit paints an empty galley with no ink bounds.
                    if t.is_empty() { continue; }
                    assert!(
                        r.left() >= qa.left() - 0.5 && r.right() <= qa.right() + 0.5,
                        "{size:?} '{query}': '{t}' {r:?} runs out of the picker {qa:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn custom_wiring_stays_intact_and_holding_enter_does_not_repeat_an_add() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        let edges = app.mirror_graph().edges;
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.type_text(&mut app, "reverb");
        let preview = b.settle(&mut app);
        assert!(preview.iter().any(|(t, _)| t.contains("Custom wiring")));
        assert!(app.quick_add.as_ref().unwrap().source.is_none());
        // egui derives repeat from consecutive presses without a release.
        let enter = |pressed| egui::Event::Key {
            key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND,
        };
        b.frame_with(&mut app, vec![enter(true)], Modifiers::COMMAND);
        b.frame_with(&mut app, vec![enter(true)], Modifiers::COMMAND);
        b.frame_with(&mut app, vec![enter(false)], Modifiers::NONE);
        assert_eq!(count(&app, DspKind::Reverb), 1);
        assert_eq!(app.undo_past.len(), 1);
        let after = app.mirror_graph().edges;
        assert_eq!(after.len(), edges.len());
        for e in edges {
            assert!(after.iter().any(|c| c.from == e.from && c.to == e.to && c.kind == e.kind));
        }
    }

    #[test]
    fn choose_a_strip_keep_adding_then_undo_one_insert_at_a_time() {
        let mut app = app();
        // Keep both delays but remove the two parallel dry paths so each
        // instrument has its own linear strip.
        let mut graph = Graph::demo_patch();
        graph.edges.retain(|e| !matches!(e.id, 5 | 9));
        app.build_rack(&graph, &[]);
        let mut b = Bench::new(SIZE);
        let texts = b.settle(&mut app);
        let add = find(&texts, "+ Add unit").unwrap().center();
        b.click(&mut app, add, egui::PointerButton::Primary);
        b.settle(&mut app);
        b.type_text(&mut app, "reverb");
        b.key(&mut app, Key::ArrowRight, Modifiers::ALT);
        assert_eq!(app.quick_add.as_ref().unwrap().source, Some(4));
        let texts = b.settle(&mut app);
        assert!(texts.iter().any(|(t, _)| t.starts_with("Strip 2 · ")));
        b.key(&mut app, Key::Enter, Modifiers::COMMAND);
        assert!(app.quick_add.as_ref().unwrap().query.is_empty());
        assert!(typing(&b.ctx));
        b.type_text(&mut app, "limiter");
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.quick_add.is_none());

        let lengths = |app: &DemoApp| app.rig_strip_sources(0).into_iter()
            .map(|u| app.strip_chain(u).unwrap().len()).collect::<Vec<_>>();
        assert_eq!(lengths(&app), [1, 3]);
        assert_eq!(count(&app, DspKind::Reverb), 1);
        assert_eq!(count(&app, DspKind::Limiter), 1);
        b.key(&mut app, Key::Z, Modifiers::COMMAND);
        assert_eq!(lengths(&app), [1, 2]);
        assert_eq!(count(&app, DspKind::Limiter), 0);
        b.key(&mut app, Key::Z, Modifiers::COMMAND);
        assert_eq!(lengths(&app), [1, 1]);
        b.key(&mut app, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(lengths(&app), [1, 2]);
    }

    #[test]
    fn virtualized_results_reach_the_last_plugin_and_favorite_it_without_inserting() {
        let mut app = app();
        let demo = app.plugins_clap[0].clone();
        app.plugins_clap = (0..145).map(|i| ClapPluginInfo {
            id: format!("test.{i}"), name: format!("ProbeXYZ {i:03}"), ..demo.clone()
        }).collect();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        let before = app.units.len();
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.type_text(&mut app, "probexyz");
        b.key(&mut app, Key::End, Modifiers::NONE);
        let texts = b.settle(&mut app);
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 144);
        assert!(texts.iter().any(|(t, r)| t == "ProbeXYZ 144" && r.left() < SIZE.x * 0.5));
        assert!(texts.iter().filter(|(t, _)| t.starts_with("ProbeXYZ ")).count() < 15);
        b.key(&mut app, Key::D, Modifiers::COMMAND);
        assert_eq!(app.plugin_shelf.keys(ShelfView::Favorites), ["clap:test.144"]);
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 0, "selection follows the newly starred plugin");
        assert_eq!(app.units.len(), before);
        assert!(app.undo_past.is_empty());
        b.key(&mut app, Key::Tab, Modifiers::NONE);
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 0);
        assert!(find(&b.settle(&mut app), "ProbeXYZ 144").is_some());
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        assert!(app.units.iter().any(|u| u.name == "PROBEXYZ 144"));
    }

    #[test]
    fn fast_submit_uses_the_new_query_and_master_button_takes_the_alternate_action() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.settle(&mut app);
        b.frame_with(&mut app, vec![
            egui::Event::Text("limiter".into()),
            egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
        ], Modifiers::NONE);
        assert_eq!(count(&app, DspKind::Limiter), 1);
        b.settle(&mut app);
        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.type_text(&mut app, "reverb");
        let texts = b.settle(&mut app);
        b.click(&mut app, find(&texts, "Master FX").unwrap().center(), egui::PointerButton::Primary);
        assert_eq!(app.master_chain().len(), 1);
        assert!(matches!(app.units[app.master_chain()[0]].node_kind, UnitKind::Dsp(DspKind::Reverb)));
    }

    #[test]
    fn plugins_search_focus_and_reset_recover_from_an_empty_shelf() {
        let mut app = app();
        let mut b = Bench::new(SIZE);
        app.stage_view = StageView::Plugins;
        app.plugin_category = PluginCategory::Instruments;
        app.plugin_shelf_view = Some(ShelfView::Favorites);
        b.settle(&mut app);
        b.key(&mut app, Key::F, Modifiers::COMMAND);
        b.type_text(&mut app, "nothing");
        assert_eq!(app.plugin_filter, "nothing");
        let texts = b.settle(&mut app);
        b.click(&mut app, find(&texts, "Reset filters").unwrap().center(), egui::PointerButton::Primary);
        assert_eq!(app.plugin_shelf_view, None);
        assert!(app.plugin_filter.is_empty());
        assert!(app.plugin_category == PluginCategory::All);
        assert!(find(&b.settle(&mut app), "Dexed").is_some());
    }

    #[test]
    fn the_agent_stars_a_plugin_and_lists_the_shelves() {
        let mut app = app();
        let out = app.exec_tool("set_plugin_favorite", &serde_json::json!({"plugin": "builtin.delay", "favorite": true}));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
        assert_eq!(v["plugin"], "builtin:builtin.delay", "{v}");
        assert_eq!(v["favorite"], true);
        assert_eq!(v["favorites"], serde_json::json!(["builtin:builtin.delay"]));
        // By name, and while the rack is locked: a favorite changes no patch.
        app.set_rack_locked(true);
        let out = app.exec_tool("set_plugin_favorite", &serde_json::json!({"plugin": "Dexed", "favorite": true}));
        assert!(out.contains(DEXED), "{out}");
        app.set_rack_locked(false);
        assert_eq!(app.plugin_shelf.keys(ShelfView::Favorites), ["builtin:builtin.delay", DEXED]);

        let listed = app.exec_tool("list_plugins", &serde_json::json!({"shelf": "favorites"}));
        assert!(listed.contains("Delay (builtin.delay)") && listed.contains("Dexed"), "{listed}");
        assert!(!listed.contains("builtin.reverb") && !listed.contains("Room Reverb"), "{listed}");

        // What an agent adds from the quick-add path is a recent it can list.
        app.run_browser_action(
            BrowserAction::AddEffect(NodeKind::Dsp(DspKind::Reverb), "Reverb".into()),
            Some("builtin:builtin.reverb".into()),
        );
        let recent = app.exec_tool("list_plugins", &serde_json::json!({"shelf": "recent"}));
        assert!(recent.contains("builtin.reverb") && !recent.contains("builtin.delay"), "{recent}");

        let out = app.exec_tool("set_plugin_favorite", &serde_json::json!({"plugin": "builtin.delay", "favorite": false}));
        assert!(out.contains("\"favorite\":false"), "{out}");
        assert_eq!(app.plugin_shelf.keys(ShelfView::Favorites), [DEXED]);
        // Refused, not guessed (rule 77).
        for bad in [
            serde_json::json!({"plugin": "Nonesuch", "favorite": true}),
            serde_json::json!({"plugin": "builtin.delay"}),
            serde_json::json!({"favorite": true}),
        ] {
            let out = app.exec_tool("set_plugin_favorite", &bad);
            assert!(out.starts_with("error"), "{bad}: {out}");
        }
        assert_eq!(app.plugin_shelf.keys(ShelfView::Favorites), [DEXED], "a refused call changes nothing");
        let bad = app.exec_tool("list_plugins", &serde_json::json!({"shelf": "loved"}));
        assert!(bad.contains("favorites | recent"), "{bad}");
    }

    /// Before/after images of the Plugins view's stars and shelves and of the
    /// picker over the rack, opened and typed into through the real key path.
    #[test]
    #[ignore = "writes PNGs: KABELSALAT_SHOTS=<dir> cargo test --bin kabelsalat quick_add_shots -- --ignored"]
    fn quick_add_shots() {
        let dir = std::path::PathBuf::from(std::env::var("KABELSALAT_SHOTS").expect("KABELSALAT_SHOTS=<dir>"));
        std::fs::create_dir_all(&dir).unwrap();
        let key = |key: Key| {
            vec![
                egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
                egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
            ]
        };
        let shelved = || {
            let mut a = app();
            a.plugin_shelf.set_favorite(DEXED, true);
            a.plugin_shelf.set_favorite("builtin:builtin.delay", true);
            a.plugin_shelf.note_used("builtin:builtin.eq3");
            a.plugin_shelf.note_used("lv2:http://example.org/roomverb");
            a
        };
        for (w, h) in [(1280.0, 800.0), (760.0, 520.0)] {
            let size = Vec2::new(w, h);
            let tag = format!("{w}x{h}");
            // A fresh app per image (rule 148).
            super::super::offline_shots::shot(&mut app(), size, &dir.join(format!("rack-before-{tag}.png")));
            super::super::offline_shots::shot_with(&mut shelved(), size, &dir.join(format!("quick-add-open-{tag}.png")), |_, i| {
                if i == 3 { key(Key::Enter) } else { Vec::new() }
            });
            super::super::offline_shots::shot_with(&mut shelved(), size, &dir.join(format!("quick-add-typed-{tag}.png")), |_, i| match i {
                3 => key(Key::Enter),
                5 => vec![egui::Event::Text("rev".into())],
                _ => Vec::new(),
            });
            let mut plain = app();
            plain.stage_view = StageView::Plugins;
            super::super::offline_shots::shot(&mut plain, size, &dir.join(format!("plugins-before-stars-{tag}.png")));
            let mut starred = shelved();
            starred.stage_view = StageView::Plugins;
            super::super::offline_shots::shot(&mut starred, size, &dir.join(format!("plugins-starred-{tag}.png")));
            let mut favs = shelved();
            favs.stage_view = StageView::Plugins;
            favs.plugin_shelf_view = Some(ShelfView::Favorites);
            super::super::offline_shots::shot(&mut favs, size, &dir.join(format!("plugins-favorites-{tag}.png")));
            let mut recent = shelved();
            recent.stage_view = StageView::Plugins;
            recent.plugin_shelf_view = Some(ShelfView::Recent);
            super::super::offline_shots::shot(&mut recent, size, &dir.join(format!("plugins-recent-{tag}.png")));
        }
    }

    #[test]
    fn page_keys_home_end_and_tab_navigate_without_inserting_tab_chars() {
        let mut app = app();
        for i in 0..20 {
            app.plugins_lv2.push(Lv2PluginInfo {
                uri: format!("http://example.org/fx/{i}"),
                name: format!("Extra FX {i:02}"),
                author: "Example".into(),
                lv2_class: "FilterPlugin".into(),
                num_ports: 4,
                is_instrument: false,
                is_midi_fx: false,
                has_ui: false,
                bundle_path: String::new(),
            });
        }
        let mut b = Bench::new(SIZE);
        b.settle(&mut app);

        b.key(&mut app, Key::Enter, Modifiers::NONE);
        b.frame(&mut app);
        let side_before = app.side;
        assert_eq!(app.quick_add.as_ref().expect("open").sel, 0);

        b.key(&mut app, Key::PageDown, Modifiers::NONE);
        let after_pgdn = app.quick_add.as_ref().unwrap().sel;
        assert!(after_pgdn > 1, "PageDown must advance multiple rows (got {after_pgdn})");

        b.key(&mut app, Key::End, Modifiers::NONE);
        let at_end = app.quick_add.as_ref().unwrap().sel;
        assert!(at_end > after_pgdn, "End must jump to last visible row (got {at_end})");

        b.key(&mut app, Key::PageUp, Modifiers::NONE);
        let after_pgup = app.quick_add.as_ref().unwrap().sel;
        assert!(after_pgup < at_end, "PageUp must move back up (got {after_pgup} vs {at_end})");

        b.key(&mut app, Key::Home, Modifiers::NONE);
        assert_eq!(app.quick_add.as_ref().unwrap().sel, 0);

        // Simulate real Tab + Text("\t"): cycles filter chip, does not flip rack or insert '\t'.
        b.frame_with(
            &mut app,
            vec![
                egui::Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::Text("\t".into()),
                egui::Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            Modifiers::NONE,
        );
        b.frame(&mut app);
        let qa = app.quick_add.as_ref().unwrap();
        assert_eq!(qa.view, Some(ShelfView::Favorites), "Tab advances filter to Favorites");
        assert!(qa.query.is_empty(), "Tab text event must not enter query: {:?}", qa.query);
        assert!(!app.flip_requested && app.side == side_before, "Tab inside picker must not flip rack");

        b.frame_with(
            &mut app,
            vec![
                egui::Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::SHIFT,
                },
                egui::Event::Text("\t".into()),
                egui::Event::Key {
                    key: Key::Tab,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::SHIFT,
                },
            ],
            Modifiers::SHIFT,
        );
        b.frame(&mut app);
        let qa = app.quick_add.as_ref().unwrap();
        assert_eq!((qa.view, qa.ty), (None, None), "Shift+Tab cycles back to All");
        assert!(qa.query.is_empty(), "Shift+Tab text event must not enter query: {:?}", qa.query);
    }
}

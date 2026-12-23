//! Browse finished songs without changing any performance state.
use super::*;
use egui::{Align, RichText, Ui};

fn label(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.5).color(theme::INK_2));
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.floor() as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn row_button(ui: &mut Ui, text: &str, width: f32, selected: bool) -> egui::Response {
    let (fill, ink) = if selected { (theme::ACCENT, theme::PAPER_SINK) } else { (theme::DARK_PANEL_HI, theme::INK) };
    ui.add_sized(
        [width, 30.0],
        egui::Button::new(RichText::new(text).font(theme::medium_font(13.0)).color(ink))
            .fill(fill)
            .stroke(Stroke::NONE)
            .truncate(),
    )
}

impl DemoApp {
    pub(in crate::ui) fn songs_stage(&mut self, ui: &mut Ui) {
        if self.songs.refresh_pending.swap(false, std::sync::atomic::Ordering::AcqRel) {
            // A background build can finish during a performance. Refresh
            // the list of files without changing the open score or part.
            self.songs.names = None;
        }
        let rect = ui.available_rect_before_wrap();
        self.stage_rect = rect;
        theme::paper_bg(ui.painter(), rect);
        let (sheet, mut inner) = self.stage_sheet_rects(rect, 200.0);
        ui.painter().rect_filled(sheet, theme::RADIUS_SHEET, theme::DARK_PANEL);
        // Keep notices visible even with the score or file list scrolled.
        // Reserve space at the bottom so a notice never moves Open or Play.
        if let Some(message) = self.active_patch_notice() {
            let footer = Rect::from_min_max(egui::pos2(inner.left(), inner.bottom() - 19.0), inner.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
                ui.add(egui::Label::new(RichText::new(message).size(12.5).color(theme::CABLE_AMBER)).truncate())
                    .on_hover_text(message);
            });
            inner.max.y = (footer.top() - 5.0).max(inner.min.y);
        }
        let help = self.show_help;
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.shrink_clip_rect(sheet);
            ui.add_enabled_ui(!help, |ui| {
                ui.spacing_mut().item_spacing.y = 7.0;
                let width = inner.width();
                if width < 735.0 {
                    egui::ScrollArea::vertical().id_salt("songs_one_column").show(ui, |ui| {
                        self.song_library_ui(ui, 128.0);
                        Self::stage_hairline(ui);
                        self.song_workspace(ui);
                    });
                } else {
                    let left = (width * 0.235).clamp(210.0, 270.0);
                    let height = inner.height();
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        ui.allocate_ui_with_layout(
                            egui::vec2(left, height),
                            egui::Layout::top_down(Align::Min),
                            |ui| {
                                egui::ScrollArea::vertical().id_salt("song_browser").show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    self.song_library_ui(ui, (height - 228.0).max(85.0));
                                });
                            },
                        );
                        let (rule, _) = ui.allocate_exact_size(egui::vec2(1.0, height), egui::Sense::hover());
                        ui.painter().vline(rule.center().x, rule.y_range(), Stroke::new(1.0, theme::HAIRLINE));
                        let right = egui::vec2(ui.available_width(), height);
                        ui.allocate_ui_with_layout(right, egui::Layout::top_down(Align::Min), |ui| {
                            egui::ScrollArea::vertical().id_salt("song_workspace").show(ui, |ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                self.song_workspace(ui);
                            });
                        });
                    });
                }
            });
        });
    }

    fn running_order_ui(&mut self, ui: &mut Ui, list_height: f32) {
        self.songs.leave_preview();
        let active = self.setlist.active.map(|p| p.song);
        let selected = self.setlist_edit_song.or(active).unwrap_or(0);
        theme::section_label(ui, "Running order");
        if self.setlist.is_empty() {
            label(ui, "No songs in this set yet.");
        }
        if let Some((song, part, _)) = self.setlist.current() {
            ui.label(RichText::new(format!("Live   {}  ·  {}", song.name, part.name)).color(theme::CABLE_CYAN));
        }
        egui::ScrollArea::vertical().id_salt("running_order").max_height(list_height).auto_shrink([false, true]).show(
            ui,
            |ui| {
                for (i, song) in self.setlist.songs.iter().enumerate() {
                    let text = format!("{:02}    {}", i + 1, song.name);
                    let r = row_button(ui, &text, (ui.available_width() - 9.0).max(64.0), i == selected)
                        .on_hover_text("Review the song. Choose Prepare to cue its first part.");
                    if Some(i) == active {
                        ui.painter().circle_filled(
                            r.rect.left_center() + egui::vec2(8.0, 0.0),
                            3.0,
                            if i == selected { theme::PAPER_SINK } else { theme::LIVE_TEAL },
                        );
                    }
                    if r.clicked() {
                        self.setlist_edit_song = Some(i);
                    }
                }
            },
        );
        Self::stage_hairline(ui);
        ui.horizontal_wrapped(|ui| {
            if theme::wrapped_chip_button(ui, "Song library", false).clicked() {
                self.toggle_stage(StageView::Songs);
            }
            if theme::wrapped_chip_button(ui, "Setup…", false)
                .on_hover_text("Setlist setup and show controls")
                .clicked()
            {
                self.songs.setup = true;
            }
        });
        self.song_check_ui(ui);
    }

    fn song_library_ui(&mut self, ui: &mut Ui, list_height: f32) {
        if self.stage_view == StageView::Setlist {
            self.running_order_ui(ui, list_height);
            return;
        }
        if self.songs.names.is_none() {
            self.songs.names = Some(crate::session::list_songs(&self.songs.dir));
        }
        let width = ui.available_width();
        ui.horizontal_wrapped(|ui| {
            theme::section_label(ui, "Song library").on_hover_text(self.songs.dir.display().to_string());
            if theme::wrapped_chip_button(ui, "Refresh", false).clicked() {
                self.songs.refresh();
            }
        });
        Self::recessed_input(ui, &mut self.songs.query, (width - 10.0).max(64.0), "Search songs");
        let query = self.songs.query.trim().to_lowercase();
        if self.songs.selected.as_ref().is_some_and(|p| {
            p.parent() == Some(&self.songs.dir)
                && p.file_stem().is_none_or(|s| !s.to_string_lossy().to_lowercase().contains(&query))
        }) {
            self.songs.leave_preview();
            self.songs.selected = None;
        }
        if self.setlist.is_empty() && self.songs.preview.is_none() {
            let first = self
                .songs
                .names
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|name| name.to_lowercase().contains(&query))
                .and_then(|name| Session::song_path(&self.songs.dir, name).ok());
            if let Some(path) = first {
                self.songs.review_file(path);
            }
        }
        let mut choose = None;
        let mut open = false;
        let mut add = false;
        let mut visible = 0;
        egui::ScrollArea::vertical().id_salt("song_names").max_height(list_height).auto_shrink([false, true]).show(
            ui,
            |ui| {
                for name in self.songs.names.as_deref().unwrap_or_default() {
                    if !name.to_lowercase().contains(&query) {
                        continue;
                    }
                    let Ok(path) = Session::song_path(&self.songs.dir, name) else { continue };
                    visible += 1;
                    let on = self.songs.selected.as_ref() == Some(&path);
                    let r = row_button(ui, name, (ui.available_width() - 9.0).max(60.0), on).on_hover_text(format!(
                        "{name}\nClick to review. Double-click to open with its racks and audio."
                    ));
                    if r.clicked() {
                        choose = Some(path);
                    }
                    if r.double_clicked() {
                        open = true;
                    }
                }
                if visible == 0 {
                    label(ui, if query.is_empty() { "No songs in this folder." } else { "No matching songs" });
                }
            },
        );
        if let Some(path) = choose {
            self.songs.review_file(path);
        }
        if let Some(path) = self.songs.selected.clone() {
            if path.parent() != Some(&self.songs.dir) {
                label(ui, path.file_name().unwrap_or_default().to_string_lossy());
            }
            let can_load = !self.rack_locked && !matches!(self.songs.preview, Some(Err(_)));
            ui.add_enabled_ui(can_load, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let current = self.songs.preview.is_none() && self.setlist.songs.len() == 1;
                    open |= theme::primary_button(ui, if current { "Reload" } else { "Open" })
                        .on_hover_text(
                            "Load this song and its racks at the start, silently. Ctrl+Z restores the previous set.",
                        )
                        .clicked();
                    add = theme::wrapped_chip_button(ui, "+ Setlist", false)
                        .on_hover_text("Append the song and reuse matching racks. Hold Shift to import separate racks.")
                        .clicked();
                });
            });
            if open && can_load {
                if let Err(e) = self.open_song_file(&path, EditBy::User) {
                    self.notify_patch(&format!("Cannot open song · {e:#}"));
                }
            } else if add && can_load {
                let share = !ui.input(|i| i.modifiers.shift);
                match self.add_song_file(&path, share, EditBy::User) {
                    Ok(info) => {
                        self.notify_patch(&format!("Added song · {} new racks · {} shared", info.added, info.shared))
                    }
                    Err(e) => self.notify_patch(&format!("Cannot add song · {e:#}")),
                }
            }
        }
        ui.add_space(6.0);
        Self::stage_hairline(ui);
        if !self.setlist.is_empty() {
            if self.songs.preview.is_some() {
                if let Some((song, part, _)) = self.setlist.current() {
                    label(ui, format!("Active   {}  ·  {}", song.name, part.name));
                }
                if theme::wrapped_chip_button(ui, "Back to current set", false).clicked() {
                    self.songs.leave_preview();
                }
            }
            if theme::wrapped_chip_button(ui, "Setlist   F12", false).clicked() {
                self.toggle_stage(StageView::Setlist);
            }
            self.song_check_ui(ui);
        }
    }

    fn song_workspace(&mut self, ui: &mut Ui) {
        let count = self.setlist.songs.len();
        if let Some(preview) = &self.songs.preview {
            match preview {
                Ok(data) => {
                    heading(ui, &data.song, data.racks.len(), "File preview");
                    if let Some(issue) = &data.issue {
                        ui.label(RichText::new(issue).color(theme::CABLE_AMBER));
                    }
                    if let Some(file) = &data.song.backing {
                        let name = std::path::Path::new(file).file_name().unwrap_or_default().to_string_lossy();
                        ui.horizontal_wrapped(|ui| {
                            theme::section_label(ui, "Playback");
                            ui.label(RichText::new(name).color(theme::CABLE_AMBER)).on_hover_text(file);
                            if let Some(level) = data.song.backing_gain {
                                label(ui, format!("Level   {:.0}%", level * 100.0));
                            }
                        });
                    }
                    self.songs.reader.draw(ui, &data.song, &data.racks, None, None, self.bpm);
                }
                Err(message) => {
                    theme::section_label(ui, "Cannot read song");
                    ui.label(RichText::new(message).color(theme::CABLE_AMBER));
                }
            }
            return;
        }
        if count == 0 {
            ui.add_space(14.0);
            ui.label(RichText::new("Open a song").font(theme::medium_font(26.0)).color(theme::INK));
            label(ui, "Choose a finished song in the library or drop a .ksalat-song folder here.");
            label(ui, "Opening loads the instruments and cues the audio. Press Space when you’re ready.");
            return;
        }
        let mut index = self
            .setlist_edit_song
            .filter(|i| *i < count)
            .or_else(|| self.setlist.active.map(|p| p.song).filter(|i| *i < count))
            .unwrap_or(0);
        if count > 1 && self.stage_view != StageView::Setlist {
            ui.horizontal_wrapped(|ui| {
                theme::section_label(ui, "In this set");
                let title = format!("{:02}   {}", index + 1, self.setlist.songs[index].name);
                theme::Dropdown::new("song_in_set", title).width(212.0).text_size(12.5).show_ui(ui, |menu| {
                    for (i, song) in self.setlist.songs.iter().enumerate() {
                        if menu.item(i == index, &format!("{:02}   {}", i + 1, song.name)) {
                            index = i;
                        }
                    }
                });
                if let Some((song, _, pos)) = self.setlist.current().filter(|(_, _, pos)| pos.song != index) {
                    label(ui, format!("Active   {:02}   {}", pos.song + 1, song.name));
                }
            });
        }
        self.setlist_edit_song = Some(index);
        if self.songs.current != Some(index) {
            self.songs.current = Some(index);
            self.songs.reader = Default::default();
        }
        let live = self.setlist.active.filter(|p| p.song == index).map(|p| p.part);
        let song = &self.setlist.songs[index];
        let racks = columns(song, &self.base_graph, |i| (self.rig_name(i), self.rig_device_label(i)));
        let mut prepare = false;
        let mut show = false;
        ui.horizontal_wrapped(|ui| {
            title(ui, &song.name);
            if live.is_none() {
                prepare = theme::primary_button(ui, "Prepare")
                    .on_hover_text("Cue the first part without starting the track.")
                    .clicked();
            } else {
                show = theme::wrapped_chip_button(ui, "Show   F2", false).clicked();
            }
        });
        metadata(ui, song, racks.len());
        let player = self.song_player().filter(|_| live.is_some());
        let play = self.song_transport_ui(ui, index);
        let recall = self.songs.reader.draw(ui, song, &racks, live, player, self.bpm);
        if prepare || play == Some(Transport::Reload) {
            if let Err(e) = self.prepare_song(index) {
                self.notify_patch(&e.to_string());
            }
        }
        if play == Some(Transport::Toggle) {
            self.toggle_play();
        }
        if show {
            self.set_show_mode(true);
        }
        if let Some(part) = recall {
            self.songs.reader.part = None;
            let _ = self.select_setlist(index, part);
        }
    }

    fn song_transport_ui(&self, ui: &mut Ui, index: usize) -> Option<Transport> {
        let song = &self.setlist.songs[index];
        let path = song.backing.as_deref()?;
        let active = self.setlist.active.filter(|p| p.song == index);
        let player = self.song_player().filter(|_| active.is_some());
        let mut action = None;
        ui.add_space(3.0);
        egui::Frame::new()
            .fill(theme::PAPER_SINK)
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::same(13))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    theme::section_label(ui, "Playback");
                    let file = std::path::Path::new(path).file_name().unwrap_or_default().to_string_lossy();
                    ui.label(RichText::new(file).size(14.0).color(theme::CABLE_AMBER)).on_hover_text(path);
                    if let Some(p) = player {
                        let stamp = format!("{}  /  {}", clock(p.pos), clock(p.duration));
                        ui.label(RichText::new(stamp).monospace().size(12.5).color(theme::INK));
                        let next = song.chart_timing.partition_point(|cue| cue.seconds <= p.pos);
                        if let Some(cue) = next.checked_sub(1).and_then(|i| song.chart_timing.get(i)) {
                            ui.add_space(12.0);
                            label(ui, "Chord");
                            ui.label(
                                RichText::new(cue.label()).font(theme::medium_font(18.0)).color(theme::CABLE_AMBER),
                            );
                        }
                        if let Some(cue) = song.chart_timing.get(next) {
                            label(ui, "Next");
                            ui.label(RichText::new(cue.label()).font(theme::medium_font(16.0)).color(theme::INK));
                        }
                    } else if active.is_some() {
                        let failed = self
                            .player_request
                            .as_ref()
                            .is_none_or(|(id, _)| self.player_ctrl.as_ref().is_none_or(|c| c.failed(*id)));
                        label(ui, if failed { "Cannot load audio" } else { "Loading audio…" });
                        if failed && theme::wrapped_chip_button(ui, "Retry", false).clicked() {
                            action = Some(Transport::Reload);
                        }
                    }
                });
                if let Some(p) = player {
                    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), egui::Sense::hover());
                    let x = |s: f64| bar.left() + bar.width() * (s / p.duration).clamp(0.0, 1.0) as f32;
                    ui.painter().rect_filled(bar, 2.0, theme::HAIRLINE);
                    ui.painter().rect_filled(
                        Rect::from_min_max(bar.min, Pos2::new(x(p.pos), bar.bottom())),
                        2.0,
                        theme::CABLE_AMBER,
                    );
                    for t in song.parts.iter().filter_map(|part| part.at_seconds) {
                        ui.painter().vline(x(t), bar.expand(2.0).y_range(), Stroke::new(1.0, theme::CABLE_CYAN));
                    }
                    ui.horizontal_wrapped(|ui| {
                        let text = if p.enabled || p.pending {
                            "Stop"
                        } else if p.paused {
                            "Resume"
                        } else {
                            "Play"
                        };
                        if theme::primary_button(ui, text).clicked() {
                            action = Some(Transport::Toggle);
                        }
                        label(ui, "Space");
                        ui.add_space(9.0);
                        label(ui, format!("Level   {:.0}%", p.gain * 100.0));
                        label(ui, if song.manual_start { "Manual start" } else { "Auto-start on song change" });
                        if let Some((_, part, _)) = self.setlist.current() {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!("Live   {}", part.name))
                                    .font(theme::medium_font(13.0))
                                    .color(theme::CABLE_CYAN),
                            );
                        }
                    });
                }
            });
        action
    }
}

#[derive(PartialEq)]
enum Transport {
    Toggle,
    Reload,
}

fn title(ui: &mut Ui, name: &str) {
    ui.label(RichText::new(name).font(theme::medium_font(25.0)).color(theme::INK));
}

fn metadata(ui: &mut Ui, song: &Song, racks: usize) {
    let count = |n, noun| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
    let mut meta = Vec::new();
    if let Some(bpm) = song.bpm {
        meta.push(format!("{bpm} BPM"));
    }
    if let Some(sig) = song.time_sig {
        meta.push(sig.to_string());
    }
    if !song.chart_timing.is_empty() {
        meta.push(count(song.chart_timing.len(), "timed change"));
    }
    meta.push(count(song.parts.len(), "part"));
    meta.push(count(racks, "rack"));
    if song.follow_parts {
        meta.push("Parts follow playback".into());
    }
    label(ui, meta.join("    ·    "));
}

fn heading(ui: &mut Ui, song: &Song, racks: usize, status: &str) {
    ui.horizontal_wrapped(|ui| {
        title(ui, &song.name);
        theme::section_label(ui, status);
    });
    metadata(ui, song, racks);
}

struct Column {
    rig: u8,
    name: String,
    device: String,
    instruments: String,
}

fn columns(song: &Song, graph: &Graph, names: impl Fn(usize) -> (String, String)) -> Vec<Column> {
    (0..crate::control::MAX_RIGS as u8)
        .filter(|r| song.uses_rig(*r))
        .map(|rig| {
            let (name, device) = names(rig as usize);
            let instruments = graph
                .nodes
                .iter()
                .filter(|n| {
                    n.rig == rig
                        && (n.kind.is_hosted_voice()
                            || matches!(n.kind, NodeKind::Lv2 { .. } | NodeKind::AudioIn { .. }))
                })
                .map(|n| crate::control::name_str(&n.name))
                .collect::<Vec<_>>()
                .join("  ·  ");
            Column { rig, name, device, instruments }
        })
        .collect()
}

pub(super) struct Preview {
    song: Song,
    racks: Vec<Column>,
    issue: Option<String>,
}

impl Library {
    pub(in crate::ui) fn previewing(&self) -> bool {
        self.preview.is_some()
    }

    pub(in crate::ui) fn review_file(&mut self, path: PathBuf) {
        if path
            .file_stem()
            .is_some_and(|s| !s.to_string_lossy().to_lowercase().contains(&self.query.trim().to_lowercase()))
        {
            self.query.clear();
        }
        self.preview = Some(Preview::load(&path).map_err(|e| format!("{e:#}")));
        self.reader = Reader::default();
        self.selected = Some(path);
        self.current = None;
    }
}

impl Preview {
    fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        Session::preview_song(path, Self::describe)
    }

    fn describe(session: &Session) -> Self {
        let song = session.setlist.songs[0].clone();
        let racks = columns(&song, &session.graph, |i| {
            let name = session
                .rig_names
                .get(i)
                .map(|name| DemoApp::display_rack_name(name))
                .unwrap_or_else(|| format!("Rack {}", crate::control::rig_letter(i)));
            let device = session.rig_devices.get(i).copied().flatten().map_or_else(
                || "ALL SOURCES".to_string(),
                |d| session.hw_ports().get(&d).cloned().unwrap_or_else(|| format!("Device {d}")),
            );
            (name, device)
        });
        let issue = match song.backing_file() {
            Ok(Some(p)) if !p.is_file() => Some(format!("Missing audio · {}", p.display())),
            Err(e) => Some(e.to_string()),
            _ => None,
        };
        Self { song, racks, issue }
    }
}

/// A selected row is just a reading position. Only Recall sends a change.
#[derive(Default)]
pub(super) struct Reader {
    part: Option<usize>,
    chart_open: bool,
    chart: super::super::show_mode::ShowMode,
}

impl Reader {
    fn draw(
        &mut self,
        ui: &mut Ui,
        song: &Song,
        racks: &[Column],
        live: Option<usize>,
        player: Option<crate::engine::PlayerPub>,
        bpm: f32,
    ) -> Option<usize> {
        let mut selected = self.part.or(live).unwrap_or(0).min(song.parts.len().saturating_sub(1));
        ui.add_space(6.0);
        DemoApp::stage_hairline(ui);
        ui.horizontal_wrapped(|ui| {
            if theme::wrapped_chip_button(ui, "Parts & racks", !self.chart_open).clicked() {
                self.chart_open = false;
            }
            if !song.notes.trim().is_empty() && theme::wrapped_chip_button(ui, "Chart", self.chart_open).clicked() {
                self.chart_open = true;
            }
            if self.part.is_some()
                && live.is_some()
                && theme::wrapped_chip_button(ui, "Follow live part", false).clicked()
            {
                self.part = None;
                selected = live.unwrap_or(0);
            }
        });
        let part = song.parts.get(selected)?;
        if self.chart_open && !song.notes.trim().is_empty() {
            let height = ui.available_height().clamp(260.0, 710.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
            self.chart.read_chart(ui, rect, song, selected, player, bpm);
            return None;
        }
        let name_w = (ui.available_width() * 0.235).clamp(124.0, 174.0);
        let width = ((ui.available_width() - name_w - 8.0) / racks.len().max(1) as f32 - 6.0).clamp(114.0, 202.0);
        egui::ScrollArea::horizontal().id_salt("part_map").auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 5.0);
            ui.horizontal(|ui| {
                ui.add_sized(
                    [name_w, 36.0],
                    egui::Label::new(RichText::new("PART     /     START").size(11.0).color(theme::INK_2)),
                );
                for col in racks {
                    ui.allocate_ui_with_layout(egui::vec2(width, 36.0), egui::Layout::top_down(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(
                            egui::Label::new(RichText::new(&col.name).font(theme::medium_font(13.5)).color(theme::INK))
                                .truncate(),
                        )
                        .on_hover_text(&col.name);
                        ui.add(
                            egui::Label::new(RichText::new(&col.device).size(10.0).color(theme::CABLE_CYAN)).truncate(),
                        )
                        .on_hover_text(&col.device);
                    });
                }
            });
            for (p, section) in song.parts.iter().enumerate() {
                ui.horizontal(|ui| {
                    let time = section.at_seconds.map(clock).unwrap_or_default();
                    let row = row_button(ui, &format!("{}   {time}", section.name), name_w, p == selected)
                        .on_hover_text(format!("Review {} without switching sounds", section.name));
                    if row.clicked() {
                        self.part = (Some(p) != live).then_some(p);
                    }
                    if live == Some(p) {
                        ui.painter().circle_filled(
                            row.rect.left_center() + egui::vec2(7.0, 0.0),
                            3.0,
                            if p == selected { theme::PAPER_SINK } else { theme::LIVE_TEAL },
                        );
                    }
                    for col in racks {
                        let entry = assignment(song, section, col.rig);
                        let (fill, ink) = if entry.is_some() {
                            (theme::LIVE_TEAL_DEEP, theme::CREAM)
                        } else {
                            (theme::PAPER_SINK, theme::INK_2)
                        };
                        let text = entry.map(|r| format!("{:.0}%", r.level * 100.0)).unwrap_or_else(|| "–".to_owned());
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 3.0, fill);
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            text,
                            theme::medium_font(13.0),
                            ink,
                        );
                    }
                });
            }
        });
        ui.add_space(6.0);
        let mut recall = None;
        ui.horizontal_wrapped(|ui| {
            theme::section_label(ui, &part.name);
            if let Some(at) = part.at_seconds {
                label(ui, format!("{at:.2} s"));
            }
            if live.is_some()
                && live != Some(selected)
                && theme::wrapped_chip_button(ui, "Recall part", false)
                    .on_hover_text("Switch sounds now without seeking the backing track.")
                    .clicked()
            {
                recall = Some(selected);
            }
        });
        if part.rigs.is_empty() {
            label(ui, "Playback only");
        }
        for col in racks {
            let Some(r) = assignment(song, part, col.rig) else { continue };
            ui.horizontal_wrapped(|ui| {
                ui.add_sized(
                    [name_w, 24.0],
                    egui::Label::new(RichText::new(&col.name).font(theme::medium_font(13.5)).color(theme::INK))
                        .truncate(),
                )
                .on_hover_text(&col.name);
                let keys =
                    format!("{} – {}", crate::setlist::note_label(r.key_lo), crate::setlist::note_label(r.key_hi));
                ui.label(RichText::new(keys).monospace().size(13.0).color(theme::CABLE_CYAN));
                label(ui, format!("Transpose  {:+}", r.transpose));
                if let Some(pan) = r.pan {
                    let p = if pan.abs() < 0.005 {
                        "Center".to_owned()
                    } else {
                        format!("{:.0}% {}", pan.abs() * 100.0, if pan < 0.0 { "L" } else { "R" })
                    };
                    label(ui, format!("Pan  {p}"));
                }
                if !col.instruments.is_empty() {
                    label(ui, &col.instruments);
                }
            });
        }
        recall
    }
}

fn assignment<'a>(song: &'a Song, part: &'a Part, rig: u8) -> Option<&'a PartRig> {
    if let Some(group) = song.sound_variants.iter().find(|g| g.rigs.contains(&rig)) {
        return (group.selected == rig).then(|| group.split_source(part)).flatten();
    }
    part.rigs.iter().find(|r| r.rig == rig)
}

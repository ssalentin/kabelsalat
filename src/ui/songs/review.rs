//! Browse finished songs without changing any performance state.
use super::*;
use crate::player::BackingInfo;
use crate::setlist::SoundGroup;
use egui::{Align, RichText, Ui};

fn label(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.5).color(theme::INK_2));
}

fn format_duration(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, (total % 3600) / 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", (b / KB).round())
    } else {
        format!("{bytes} B")
    }
}

fn format_bpm(bpm: f32) -> String {
    if (bpm - bpm.round()).abs() < 0.05 {
        format!("{:.0} BPM", bpm.round())
    } else {
        format!("{bpm:.1} BPM")
    }
}

fn format_audio_spec(info: &BackingInfo) -> String {
    let mut parts = Vec::new();
    if !info.format.is_empty() {
        parts.push(info.format.clone());
    }
    if let Some(sr) = info.sample_rate {
        if sr % 1000 == 0 {
            parts.push(format!("{} kHz", sr / 1000));
        } else {
            parts.push(format!("{:.1} kHz", sr as f64 / 1000.0));
        }
    }
    if let Some(bits) = info.bits {
        parts.push(format!("{bits}-bit"));
    }
    if info.bytes > 0 {
        parts.push(format_bytes(info.bytes));
    }
    parts.join(" · ")
}

/// Remove a redundant leading `MM:SS · ` (or `M:SS - `) prefix from a timed
/// section's name when rendering compact timeline blocks.
pub(super) fn strip_leading_timestamp(name: &str) -> &str {
    let s = name.trim_start();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i < 2 {
        i += 1;
    }
    if i == 0 || i + 3 > bytes.len() || bytes[i] != b':' {
        return name;
    }
    if !bytes[i + 1].is_ascii_digit() || !bytes[i + 2].is_ascii_digit() {
        return name;
    }
    i += 3;
    if i + 3 <= bytes.len()
        && bytes[i] == b':'
        && bytes[i + 1].is_ascii_digit()
        && bytes[i + 2].is_ascii_digit()
    {
        i += 3;
    }
    let rest = s[i..].trim_start();
    let Some(ch) = rest.chars().next() else {
        return name;
    };
    if !matches!(ch, '·' | '•' | '-' | '–' | '—') {
        return name;
    }
    let after = rest[ch.len_utf8()..].trim();
    if after.is_empty() { name } else { after }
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

fn truncate_to_width(painter: &egui::Painter, text: &str, font: egui::FontId, color: Color32, max_w: f32) -> Option<std::sync::Arc<egui::Galley>> {
    if max_w < 8.0 || text.is_empty() {
        return None;
    }
    let job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width(max_w),
        ..egui::text::LayoutJob::simple(text.to_owned(), font, color, max_w)
    };
    Some(painter.layout_job(job))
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
                    let duration = data.backing_info.as_ref().and_then(|i| i.duration);
                    heading(ui, &data.song, data.racks.len(), "File preview", duration);
                    if let Some(issue) = &data.issue {
                        ui.label(RichText::new(issue).color(theme::CABLE_AMBER));
                    }
                    if let Some(file) = &data.song.backing {
                        ui.add_space(3.0);
                        playback_preview_card(ui, file, data.song.backing_gain, data.backing_info.as_ref());
                    }
                    self.songs.reader.draw(
                        ui,
                        &data.song,
                        &data.racks,
                        None,
                        None,
                        self.bpm,
                        data.backing_info.as_ref(),
                    );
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
        let backing_info = self.songs.reader.ensure_backing_info(&self.setlist.songs[index]).cloned();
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
        let player = self.song_player().filter(|_| live.is_some());
        let duration = player.map(|p| p.duration).or_else(|| backing_info.as_ref().and_then(|i| i.duration));
        metadata(ui, song, racks.len(), duration);
        let play = self.song_transport_ui(ui, index, backing_info.as_ref());
        let recall = self.songs.reader.draw(ui, song, &racks, live, player, self.bpm, backing_info.as_ref());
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

    fn song_transport_ui(
        &self,
        ui: &mut Ui,
        index: usize,
        backing_info: Option<&BackingInfo>,
    ) -> Option<Transport> {
        let song = &self.setlist.songs[index];
        let path = song.backing.as_deref()?;
        let active = self.setlist.active.filter(|p| p.song == index);
        let player = self.song_player().filter(|_| active.is_some());
        let mut action = None;
        ui.add_space(3.0);
        egui::Frame::new()
            .fill(theme::PAPER_SINK)
            .stroke(Stroke::new(1.0, theme::HAIRLINE))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    theme::section_label(ui, "Playback");
                    let file = std::path::Path::new(path).file_name().unwrap_or_default().to_string_lossy();
                    ui.label(RichText::new(file).size(13.5).color(theme::CABLE_AMBER)).on_hover_text(path);
                    if let Some(p) = player {
                        let stamp = format!("{}  /  {}", format_duration(p.pos), format_duration(p.duration));
                        ui.label(RichText::new(stamp).monospace().size(12.5).color(theme::INK));
                        if let Some(info) = backing_info {
                            let spec = format_audio_spec(info);
                            if !spec.is_empty() {
                                label(ui, spec);
                            }
                        }
                        let next = song.chart_timing.partition_point(|cue| cue.seconds <= p.pos);
                        if let Some(cue) = next.checked_sub(1).and_then(|i| song.chart_timing.get(i)) {
                            ui.add_space(8.0);
                            label(ui, "Chord");
                            ui.label(
                                RichText::new(cue.label()).font(theme::medium_font(17.0)).color(theme::CABLE_AMBER),
                            );
                        }
                        if let Some(cue) = song.chart_timing.get(next) {
                            label(ui, "Next");
                            ui.label(RichText::new(cue.label()).font(theme::medium_font(15.5)).color(theme::INK));
                        }
                    } else {
                        if let Some(info) = backing_info {
                            if let Some(dur) = info.duration {
                                ui.label(RichText::new(format_duration(dur)).monospace().size(12.5).color(theme::INK));
                            }
                            let spec = format_audio_spec(info);
                            if !spec.is_empty() {
                                label(ui, spec);
                            }
                        }
                        if active.is_some() {
                            let failed = self
                                .player_request
                                .as_ref()
                                .is_none_or(|(id, _)| self.player_ctrl.as_ref().is_none_or(|c| c.failed(*id)));
                            label(ui, if failed { "Cannot load audio" } else { "Loading audio…" });
                            if failed && theme::wrapped_chip_button(ui, "Retry", false).clicked() {
                                action = Some(Transport::Reload);
                            }
                        }
                    }
                });
                if let Some(p) = player {
                    ui.add_space(2.0);
                    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), egui::Sense::hover());
                    let x = |s: f64| bar.left() + bar.width() * (s / p.duration.max(1e-6)).clamp(0.0, 1.0) as f32;
                    ui.painter().rect_filled(bar, 1.5, theme::HAIRLINE);
                    ui.painter().rect_filled(
                        Rect::from_min_max(bar.min, Pos2::new(x(p.pos), bar.bottom())),
                        1.5,
                        theme::CABLE_AMBER,
                    );
                    for t in song.parts.iter().filter_map(|part| part.at_seconds) {
                        ui.painter().vline(x(t), bar.expand(1.5).y_range(), Stroke::new(1.0, theme::CABLE_CYAN));
                    }
                    ui.add_space(2.0);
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
                        ui.add_space(8.0);
                        label(ui, format!("Level   {:.0}%", p.gain * 100.0));
                        label(ui, if song.manual_start { "Manual start" } else { "Auto-start on song change" });
                        if let Some((_, part, _)) = self.setlist.current() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!("Live   {}", part.name))
                                    .font(theme::medium_font(12.5))
                                    .color(theme::LIVE_TEAL),
                            );
                        }
                    });
                }
            });
        action
    }
}

fn playback_preview_card(ui: &mut Ui, file: &str, backing_gain: Option<f32>, info: Option<&BackingInfo>) {
    let name = std::path::Path::new(file).file_name().unwrap_or_default().to_string_lossy();
    egui::Frame::new()
        .fill(theme::PAPER_SINK)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::section_label(ui, "Playback");
                ui.label(RichText::new(name).size(13.5).color(theme::CABLE_AMBER)).on_hover_text(file);
                if let Some(info) = info {
                    if let Some(dur) = info.duration {
                        ui.label(RichText::new(format_duration(dur)).monospace().size(12.5).color(theme::INK));
                    }
                    let spec = format_audio_spec(info);
                    if !spec.is_empty() {
                        label(ui, spec);
                    }
                }
                if let Some(level) = backing_gain {
                    label(ui, format!("Level   {:.0}%", level * 100.0));
                }
            });
        });
}

#[derive(PartialEq)]
enum Transport {
    Toggle,
    Reload,
}

fn title(ui: &mut Ui, name: &str) {
    ui.label(RichText::new(name).font(theme::medium_font(25.0)).color(theme::INK));
}

fn total_bars(song: &Song) -> Option<u32> {
    song.chart_timing.iter().filter_map(|c| c.bar).filter(|&b| b > 0).max()
}

fn metadata(ui: &mut Ui, song: &Song, racks: usize, duration: Option<f64>) {
    let count = |n, noun| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
    let mut meta = Vec::new();
    if let Some(dur) = duration {
        meta.push(format_duration(dur));
    }
    if let Some(bpm) = song.bpm {
        meta.push(format_bpm(bpm));
    }
    if let Some(sig) = song.time_sig {
        meta.push(sig.to_string());
    }
    if let Some(bars) = total_bars(song) {
        meta.push(count(bars as usize, "bar"));
    }
    meta.push(count(song.parts.len(), "section"));
    let rack_text = if song.sound_variants.is_empty() {
        count(racks, "rack")
    } else {
        format!("{} · {}", count(racks, "rack"), count(song.sound_variants.len(), "sound group"))
    };
    meta.push(rack_text);
    if song.follow_parts {
        meta.push("Parts follow playback".into());
    }
    label(ui, meta.join("    ·    "));
}

fn heading(ui: &mut Ui, song: &Song, racks: usize, status: &str, duration: Option<f64>) {
    ui.horizontal_wrapped(|ui| {
        title(ui, &song.name);
        theme::section_label(ui, status);
    });
    metadata(ui, song, racks, duration);
}

pub(super) struct Column {
    pub(super) rig: u8,
    pub(super) name: String,
    pub(super) device: String,
    pub(super) instruments: String,
    pub(super) fx: String,
    pub(super) nodes: Vec<crate::control::NodeId>,
}

fn columns(song: &Song, graph: &Graph, names: impl Fn(usize) -> (String, String)) -> Vec<Column> {
    (0..crate::control::MAX_RIGS as u8)
        .filter(|r| song.uses_rig(*r))
        .map(|rig| {
            let (name, device) = names(rig as usize);
            let mut instruments = Vec::new();
            let mut fx = Vec::new();
            let mut nodes = Vec::new();
            for n in graph.nodes.iter().filter(|n| n.rig == rig) {
                nodes.push(n.id);
                if n.kind.is_hosted_voice()
                    || matches!(&n.kind, NodeKind::Lv2 { .. } | NodeKind::AudioIn { .. } | NodeKind::SystemAudio)
                {
                    instruments.push(crate::control::name_str(&n.name));
                } else if matches!(
                    &n.kind,
                    NodeKind::Dsp(d) if !matches!(d, crate::control::DspKind::Metronome | crate::control::DspKind::Bus)
                ) || matches!(&n.kind, NodeKind::MidiFx { .. } | NodeKind::Arp)
                {
                    fx.push(crate::control::name_str(&n.name));
                }
            }
            Column {
                rig,
                name,
                device,
                instruments: instruments.join("  ·  "),
                fx: fx.join("  ·  "),
                nodes,
            }
        })
        .collect()
}

pub(super) struct Preview {
    song: Song,
    racks: Vec<Column>,
    backing_info: Option<BackingInfo>,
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
        let (backing_info, issue) = match song.backing_file() {
            Ok(Some(p)) if !p.is_file() => (None, Some(format!("Missing audio · {}", p.display()))),
            Ok(Some(p)) => (crate::player::probe_backing_info(&p).ok(), None),
            Ok(None) => (None, None),
            Err(e) => (None, Some(e.to_string())),
        };
        Self { song, racks, backing_info, issue }
    }
}

/// One section laid out along the song timeline.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SectionSpan {
    pub(super) index: usize,
    pub(super) name: String,
    pub(super) short_label: String,
    pub(super) start: f64,
    pub(super) end: f64,
    pub(super) duration: Option<f64>,
    pub(super) bars: Option<(u32, u32)>,
    pub(super) chord_count: usize,
    pub(super) active_entries: Vec<bool>,
}

pub(super) enum RackEntry<'a> {
    Group {
        group: &'a SoundGroup,
        selected: &'a Column,
        alternates: Vec<&'a Column>,
    },
    Single(&'a Column),
}

impl<'a> RackEntry<'a> {
    fn assignment(&self, part: &'a Part) -> Option<&'a PartRig> {
        match self {
            RackEntry::Group { group, .. } => group.split_source(part),
            RackEntry::Single(col) => part.rigs.iter().find(|r| r.rig == col.rig),
        }
    }

    fn display_name(&self) -> &str {
        match self {
            RackEntry::Group { group, .. } => &group.instrument,
            RackEntry::Single(col) => &col.name,
        }
    }

    fn device(&self) -> &str {
        match self {
            RackEntry::Group { selected, .. } => &selected.device,
            RackEntry::Single(col) => &col.device,
        }
    }

    fn rig(&self) -> u8 {
        match self {
            RackEntry::Group { selected, .. } => selected.rig,
            RackEntry::Single(col) => col.rig,
        }
    }
}

pub(super) fn build_rack_entries<'a>(song: &'a Song, racks: &'a [Column]) -> Vec<RackEntry<'a>> {
    let mut entries = Vec::new();
    let mut seen_groups = Vec::new();
    for col in racks {
        if let Some(gi) = song.sound_variants.iter().position(|g| g.rigs.contains(&col.rig)) {
            if seen_groups.contains(&gi) {
                continue;
            }
            seen_groups.push(gi);
            let group = &song.sound_variants[gi];
            let selected = racks
                .iter()
                .find(|c| c.rig == group.selected)
                .or_else(|| racks.iter().find(|c| group.rigs.contains(&c.rig)))
                .unwrap_or(col);
            let alternates = group
                .rigs
                .iter()
                .filter(|&&r| r != selected.rig)
                .filter_map(|&r| racks.iter().find(|c| c.rig == r))
                .collect();
            entries.push(RackEntry::Group { group, selected, alternates });
        } else {
            entries.push(RackEntry::Single(col));
        }
    }
    entries
}

/// Compute section spans for both timed and untimed songs. Pure function for
/// straightforward layout testing without egui state.
pub(super) fn build_section_spans(
    song: &Song,
    total_duration: Option<f64>,
    entries: &[RackEntry<'_>],
) -> (Vec<SectionSpan>, bool, f64) {
    let n = song.parts.len();
    if n == 0 {
        return (Vec::new(), false, total_duration.unwrap_or(0.0));
    }
    let timed = song.parts.iter().any(|p| p.at_seconds.is_some());
    if !timed {
        let spans = song
            .parts
            .iter()
            .enumerate()
            .map(|(i, part)| SectionSpan {
                index: i,
                name: part.name.clone(),
                short_label: part.name.clone(),
                start: i as f64,
                end: (i + 1) as f64,
                duration: None,
                bars: None,
                chord_count: 0,
                active_entries: entries.iter().map(|e| e.assignment(part).is_some()).collect(),
            })
            .collect();
        return (spans, false, n as f64);
    }

    let mut starts = Vec::with_capacity(n);
    let mut prev = 0.0;
    for (i, part) in song.parts.iter().enumerate() {
        let s = part.at_seconds.unwrap_or(if i == 0 { 0.0 } else { prev }).max(0.0);
        starts.push(s);
        prev = s;
    }
    let max_start = starts.iter().copied().fold(0.0_f64, f64::max);
    let last_cue = song.chart_timing.last().map(|c| c.seconds).unwrap_or(0.0);
    let timeline_end = total_duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or_else(|| (max_start.max(last_cue) + 8.0).max(1.0))
        .max(max_start + 0.5);

    let mut spans = Vec::with_capacity(n);
    for (i, part) in song.parts.iter().enumerate() {
        let start = starts[i];
        let end = if i + 1 < n { starts[i + 1].max(start) } else { timeline_end.max(start) };
        let dur = total_duration.is_some().then_some((end - start).max(0.0)).or_else(|| {
            if i + 1 < n { Some((end - start).max(0.0)) } else { None }
        });
        let mut chord_count = 0usize;
        let mut min_bar: Option<u32> = None;
        let mut max_bar: Option<u32> = None;
        for cue in &song.chart_timing {
            if cue.seconds + 0.05 >= start && (i + 1 == n || cue.seconds + 0.05 < end) {
                if !cue.is_rest() {
                    chord_count += 1;
                }
                if let Some(bar) = cue.bar.filter(|&b| b > 0) {
                    min_bar = Some(min_bar.map_or(bar, |m| m.min(bar)));
                    max_bar = Some(max_bar.map_or(bar, |m| m.max(bar)));
                }
            }
        }
        let short = strip_leading_timestamp(&part.name).to_owned();
        spans.push(SectionSpan {
            index: i,
            name: part.name.clone(),
            short_label: short,
            start,
            end,
            duration: dur,
            bars: min_bar.zip(max_bar),
            chord_count,
            active_entries: entries.iter().map(|e| e.assignment(part).is_some()).collect(),
        });
    }
    (spans, true, timeline_end)
}

/// Allocate exact horizontal block widths summing to `usable`, enforcing a
/// clickable minimum width `min_w` via water-filling redistribution.
pub(super) fn layout_span_widths(weights: &[f64], usable: f32, min_w: f32) -> Vec<f32> {
    let n = weights.len();
    if n == 0 {
        return Vec::new();
    }
    let min_w = min_w.min(usable / n as f32).max(1.0);
    let mut fixed = vec![false; n];
    let mut widths = vec![0.0_f32; n];
    loop {
        let fixed_sum: f32 = widths.iter().zip(&fixed).filter(|(_, f)| **f).map(|(w, _)| *w).sum();
        let free_w = (usable - fixed_sum).max(0.0);
        let free_weight: f64 = weights.iter().zip(&fixed).filter(|(_, f)| !**f).map(|(w, _)| *w).sum();
        if free_weight <= 0.0 {
            break;
        }
        let mut clamped_any = false;
        for i in 0..n {
            if !fixed[i] {
                let w = free_w * (weights[i] / free_weight) as f32;
                if w < min_w {
                    widths[i] = min_w;
                    fixed[i] = true;
                    clamped_any = true;
                }
            }
        }
        if !clamped_any {
            let mut used = fixed_sum;
            let mut last_free = None;
            for i in 0..n {
                if !fixed[i] {
                    widths[i] = (free_w * (weights[i] / free_weight) as f32).max(min_w);
                    used += widths[i];
                    last_free = Some(i);
                }
            }
            if let Some(last) = last_free {
                widths[last] = (widths[last] + (usable - used)).max(1.0);
            }
            break;
        }
    }
    widths
}

/// A selected block is just a reading position. Only Recall sends a change.
#[derive(Default)]
pub(super) struct Reader {
    part: Option<usize>,
    chart_open: bool,
    sections_expanded: bool,
    backing_path: Option<PathBuf>,
    backing_info: Option<BackingInfo>,
    chart: super::super::show_mode::ShowMode,
}

impl Reader {
    fn ensure_backing_info(&mut self, song: &Song) -> Option<&BackingInfo> {
        let resolved = song.backing_file().ok().flatten();
        if resolved != self.backing_path {
            self.backing_info = resolved
                .as_deref()
                .filter(|p| p.is_file())
                .and_then(|p| crate::player::probe_backing_info(p).ok());
            self.backing_path = resolved;
        }
        self.backing_info.as_ref()
    }

    fn draw(
        &mut self,
        ui: &mut Ui,
        song: &Song,
        racks: &[Column],
        live: Option<usize>,
        player: Option<crate::engine::PlayerPub>,
        bpm: f32,
        backing_info: Option<&BackingInfo>,
    ) -> Option<usize> {
        let mut selected = self.part.or(live).unwrap_or(0).min(song.parts.len().saturating_sub(1));
        ui.add_space(6.0);
        DemoApp::stage_hairline(ui);
        ui.horizontal_wrapped(|ui| {
            if theme::wrapped_chip_button(ui, "Overview", !self.chart_open).clicked() {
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
        if self.chart_open && !song.notes.trim().is_empty() {
            let height = ui.available_height().clamp(260.0, 710.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
            self.chart.read_chart(ui, rect, song, selected, player, bpm);
            return None;
        }
        let entries = build_rack_entries(song, racks);
        let total_duration = player.map(|p| p.duration).or_else(|| backing_info.and_then(|i| i.duration));
        let (spans, timed, timeline_end) = build_section_spans(song, total_duration, &entries);

        ui.add_space(2.0);
        let mut recall = None;
        if spans.is_empty() {
            label(ui, "No parts yet.");
        } else {
            let (new_sel, do_recall) =
                self.draw_timeline_card(ui, song, &entries, &spans, timed, timeline_end, total_duration, selected, live, player);
            if let Some(p) = new_sel {
                self.part = (Some(p) != live).then_some(p);
                selected = p;
            }
            if do_recall {
                recall = Some(selected);
            }
        }

        ui.add_space(6.0);
        if let Some(part) = song.parts.get(selected) {
            draw_rack_overview(ui, song, part, &entries, &spans, selected);
        } else if !entries.is_empty() {
            label(ui, format!("{} racks configured.", entries.len()));
        }
        recall
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_timeline_card(
        &mut self,
        ui: &mut Ui,
        song: &Song,
        entries: &[RackEntry<'_>],
        spans: &[SectionSpan],
        timed: bool,
        timeline_end: f64,
        total_duration: Option<f64>,
        selected: usize,
        live: Option<usize>,
        player: Option<crate::engine::PlayerPub>,
    ) -> (Option<usize>, bool) {
        let mut picked = None;
        let mut recall = false;
        let n = spans.len();
        let bars_total = total_bars(song);
        let racks_vary = spans.windows(2).any(|w| w[0].active_entries != w[1].active_entries);
        let first_start = spans[0].start;
        let has_lead_in = timed && first_start > 0.25 && timeline_end > 0.0;

        egui::Frame::new()
            .fill(theme::PAPER_SINK)
            .stroke(Stroke::new(1.0, theme::HAIRLINE))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let avail_w = ui.available_width().max(120.0);
                const GAP: f32 = 2.0;
                const BEAM_H: f32 = 48.0;
                let lead_w = if has_lead_in {
                    ((first_start / timeline_end) as f32 * avail_w)
                        .clamp(6.0, 26.0)
                        .min((avail_w - n as f32 * 12.0).max(0.0))
                } else {
                    0.0
                };
                let lead_gap = if lead_w > 0.0 { GAP } else { 0.0 };
                let gaps = GAP * n.saturating_sub(1) as f32;
                let usable = (avail_w - lead_w - lead_gap - gaps).max(n as f32 * 4.0);
                let weights: Vec<f64> = spans
                    .iter()
                    .map(|s| if timed { (s.end - s.start).max(0.05) } else { 1.0 })
                    .collect();
                let min_w = (usable / n as f32).min(26.0).max(10.0);
                let widths = layout_span_widths(&weights, usable, min_w);

                // Check whether any block is too narrow to show its label clearly.
                let needs_index = spans.iter().zip(&widths).any(|(s, &w)| {
                    if w < 62.0 {
                        return true;
                    }
                    let needed = ui
                        .painter()
                        .layout_no_wrap(s.short_label.clone(), theme::medium_font(12.0), theme::INK)
                        .size()
                        .x
                        + 14.0;
                    needed > w
                });

                // Card header
                ui.horizontal_wrapped(|ui| {
                    theme::section_label(ui, "Structure");
                    let mut summary = vec![format!("{n} section{}", if n == 1 { "" } else { "s" })];
                    if let Some(b) = bars_total {
                        summary.push(format!("{b} bar{}", if b == 1 { "" } else { "s" }));
                    }
                    if let Some(dur) = total_duration {
                        summary.push(format_duration(dur));
                    }
                    label(ui, summary.join("  ·  "));
                    if needs_index {
                        let toggle_label = if self.sections_expanded {
                            "Hide list ▴".to_owned()
                        } else {
                            format!("All {n} sections ▾")
                        };
                        if theme::wrapped_chip_button(ui, &toggle_label, self.sections_expanded).clicked() {
                            self.sections_expanded = !self.sections_expanded;
                        }
                    }
                    if live.is_some() {
                        ui.add_space(6.0);
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.0, theme::LIVE_TEAL);
                        ui.label(RichText::new("Live").size(11.5).color(theme::LIVE_TEAL));
                    }
                    let (sw, _) = ui.allocate_exact_size(egui::vec2(8.0, 12.0), egui::Sense::hover());
                    ui.painter().rect_filled(
                        Rect::from_center_size(sw.center(), egui::vec2(7.0, 7.0)),
                        1.5,
                        theme::ACCENT,
                    );
                    ui.label(RichText::new("Selected").size(11.5).color(theme::INK_2));
                });

                ui.add_space(5.0);
                // Timeline beam
                let (rail, _) = ui.allocate_exact_size(egui::vec2(avail_w, BEAM_H), egui::Sense::hover());
                let mut cursor_x = rail.left();
                if lead_w > 0.0 {
                    let lead_rect = Rect::from_min_max(
                        Pos2::new(cursor_x, rail.top()),
                        Pos2::new(cursor_x + lead_w, rail.bottom()),
                    );
                    ui.painter().rect_filled(lead_rect, 3.0, theme::RACK_BAY);
                    ui.painter().rect_stroke(
                        lead_rect,
                        3.0,
                        Stroke::new(1.0, theme::HAIRLINE),
                        egui::StrokeKind::Inside,
                    );
                    ui.interact(lead_rect, ui.scope_id().with("lead_in"), egui::Sense::hover())
                        .on_hover_text(format!("Lead-in  ·  0:00 – {}", format_duration(first_start)));
                    cursor_x = lead_rect.right() + lead_gap;
                }

                let mut rects = Vec::with_capacity(n);
                let tick_colors = [
                    theme::CAT_INSTRUMENT,
                    theme::CABLE_AMBER,
                    theme::CABLE_CYAN,
                    theme::CABLE_SAND,
                ];
                for (i, (span, &w)) in spans.iter().zip(&widths).enumerate() {
                    let block = Rect::from_min_max(
                        Pos2::new(cursor_x, rail.top()),
                        Pos2::new(cursor_x + w, rail.bottom()),
                    );
                    rects.push(block);
                    cursor_x = block.right() + GAP;

                    let resp = ui.interact(block, ui.scope_id().with(("song_span", i)), egui::Sense::click());
                    let is_selected = i == selected;
                    let is_live = live == Some(i);
                    let fill = if is_selected {
                        theme::ACCENT
                    } else if resp.hovered() {
                        theme::UNIT_FACE_HOVER
                    } else if i % 2 == 0 {
                        theme::UNIT_FACE
                    } else {
                        theme::DARK_PANEL_HI
                    };
                    ui.painter().rect_filled(block, 3.0, fill);
                    if is_live && !is_selected {
                        ui.painter().rect_stroke(
                            block,
                            3.0,
                            Stroke::new(1.0, theme::LIVE_TEAL),
                            egui::StrokeKind::Inside,
                        );
                    } else if !is_selected {
                        ui.painter().rect_stroke(
                            block,
                            3.0,
                            Stroke::new(1.0, theme::HAIRLINE),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if is_live {
                        let stripe = Rect::from_min_max(
                            Pos2::new(block.left() + 1.0, block.top() + 1.0),
                            Pos2::new(block.right() - 1.0, block.top() + 4.0),
                        );
                        ui.painter().rect_filled(stripe, 2.0, if is_selected { theme::PAPER_SINK } else { theme::LIVE_TEAL });
                    }

                    let title_ink = if is_selected { theme::PAPER_SINK } else { theme::INK };
                    let sub_ink = if is_selected {
                        theme::alpha(theme::PAPER_SINK, 0.85)
                    } else {
                        theme::INK_2
                    };
                    let inner_pad = if w >= 52.0 { 7.0 } else { 3.0 };
                    let text_w = (w - inner_pad * 2.0).max(0.0);
                    if w >= 68.0 {
                        if let Some(g) = truncate_to_width(ui.painter(), &span.short_label, theme::medium_font(12.5), title_ink, text_w) {
                            ui.painter().galley(Pos2::new(block.left() + inner_pad, block.top() + 8.0), g, title_ink);
                        }
                        let sub = span
                            .duration
                            .map(format_duration)
                            .or_else(|| {
                                span.bars.map(|(a, b)| {
                                    let count = b.saturating_sub(a) + 1;
                                    format!("{count} bar{}", if count == 1 { "" } else { "s" })
                                })
                            })
                            .unwrap_or_else(|| format!("{:02}", i + 1));
                        if let Some(g) = truncate_to_width(ui.painter(), &sub, FontId::proportional(11.0), sub_ink, text_w) {
                            ui.painter().galley(Pos2::new(block.left() + inner_pad, block.top() + 25.0), g, sub_ink);
                        }
                    } else if w >= 22.0 {
                        let compact_text = if w >= 42.0 {
                            let full_w = ui
                                .painter()
                                .layout_no_wrap(span.short_label.clone(), theme::medium_font(11.5), title_ink)
                                .size()
                                .x;
                            if full_w <= text_w {
                                span.short_label.as_str().to_owned()
                            } else {
                                let head = span.short_label.split('·').next().unwrap_or(&span.short_label).trim();
                                let head_w = ui
                                    .painter()
                                    .layout_no_wrap(head.to_owned(), theme::medium_font(11.5), title_ink)
                                    .size()
                                    .x;
                                if head != span.short_label && head_w <= text_w {
                                    head.to_owned()
                                } else {
                                    format!("{:02}", i + 1)
                                }
                            }
                        } else {
                            format!("{:02}", i + 1)
                        };
                        if let Some(g) = truncate_to_width(ui.painter(), &compact_text, theme::medium_font(11.0), title_ink, text_w) {
                            let y = block.center().y - g.size().y * 0.5;
                            let x = block.center().x - g.size().x * 0.5;
                            ui.painter().galley(Pos2::new(x, y), g, title_ink);
                        }
                    }

                    // Orchestration density ticks along bottom when racks vary across sections.
                    if racks_vary && !entries.is_empty() && w >= 14.0 {
                        let active_idxs: Vec<usize> = span
                            .active_entries
                            .iter()
                            .enumerate()
                            .filter_map(|(ri, on)| on.then_some(ri))
                            .collect();
                        if !active_idxs.is_empty() {
                            let seg_gap = 2.0;
                            let area_w = (w - 8.0).max(4.0);
                            let seg_w = ((area_w - seg_gap * (entries.len().saturating_sub(1)) as f32)
                                / entries.len() as f32)
                                .max(2.0);
                            let mut sx = block.left() + 4.0;
                            for (ri, &on) in span.active_entries.iter().enumerate() {
                                if on {
                                    let col = if is_selected {
                                        theme::alpha(theme::PAPER_SINK, 0.55)
                                    } else {
                                        tick_colors[ri % tick_colors.len()]
                                    };
                                    let tick = Rect::from_min_max(
                                        Pos2::new(sx, block.bottom() - 6.0),
                                        Pos2::new((sx + seg_w).min(block.right() - 3.0), block.bottom() - 3.0),
                                    );
                                    if tick.width() > 0.5 {
                                        ui.painter().rect_filled(tick, 1.0, col);
                                    }
                                }
                                sx += seg_w + seg_gap;
                            }
                        }
                    }

                    if resp.clicked() {
                        picked = Some(i);
                    }
                    let tip = section_tooltip(i, span, entries, timed);
                    resp.on_hover_text(tip);
                }

                // Live playhead needle using piecewise-linear mapping over laid-out blocks.
                if timed {
                    if let Some(p) = player {
                        let px = x_of_time(p.pos, first_start, lead_w, rail.left(), spans, &rects);
                        ui.painter().vline(px, (rail.top() - 3.0)..=(rail.bottom() + 3.0), Stroke::new(2.0, theme::CABLE_AMBER));
                        ui.painter().rect_filled(
                            Rect::from_center_size(Pos2::new(px, rail.top() - 3.0), egui::vec2(6.0, 4.0)),
                            1.0,
                            theme::CABLE_AMBER,
                        );
                    }
                }

                // Time ruler underneath the beam
                if timed && !rects.is_empty() {
                    let (ruler, _) = ui.allocate_exact_size(egui::vec2(avail_w, 18.0), egui::Sense::hover());
                    let font = FontId::monospace(10.5);
                    let end_label = format_duration(timeline_end);
                    let end_g = ui.painter().layout_no_wrap(end_label, font.clone(), theme::INK_2);
                    let end_left = (ruler.right() - end_g.size().x).max(ruler.left());

                    let start_g = ui.painter().layout_no_wrap("0:00".to_owned(), font.clone(), theme::INK_2);
                    ui.painter().galley(Pos2::new(ruler.left(), ruler.top() + 3.0), start_g.clone(), theme::INK_2);
                    let mut last_right = ruler.left() + start_g.size().x;

                    for (i, (span, rect)) in spans.iter().zip(&rects).enumerate() {
                        ui.painter().vline(rect.left(), ruler.top()..=(ruler.top() + 3.0), Stroke::new(1.0, theme::HAIRLINE));
                        if i == 0 && !has_lead_in {
                            continue;
                        }
                        let lbl = format_duration(span.start);
                        let g = ui.painter().layout_no_wrap(lbl, font.clone(), theme::INK_2);
                        let x = rect.left();
                        if x >= last_right + 16.0 && x + g.size().x <= end_left - 16.0 {
                            ui.painter().galley(Pos2::new(x, ruler.top() + 3.0), g.clone(), theme::INK_2);
                            last_right = x + g.size().x;
                        }
                    }
                    ui.painter().vline(ruler.right(), ruler.top()..=(ruler.top() + 3.0), Stroke::new(1.0, theme::HAIRLINE));
                    if end_left > last_right + 6.0 {
                        ui.painter().galley(Pos2::new(end_left, ruler.top() + 3.0), end_g, theme::INK_2);
                    }
                }

                // Expandable full list for dense songs (17–19 sections).
                if needs_index && self.sections_expanded {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
                        for (i, span) in spans.iter().enumerate() {
                            let chip_text = if timed {
                                match span.duration {
                                    Some(d) => format!("{:02} {} · {} ({})", i + 1, span.short_label, format_duration(span.start), format_duration(d)),
                                    None => format!("{:02} {} · {}", i + 1, span.short_label, format_duration(span.start)),
                                }
                            } else {
                                format!("{:02} {}", i + 1, span.short_label)
                            };
                            let is_sel = i == selected;
                            let is_live = live == Some(i);
                            let (fill, ink, stroke) = if is_sel {
                                (theme::ACCENT, theme::PAPER_SINK, Stroke::NONE)
                            } else if is_live {
                                (theme::DARK_PANEL_HI, theme::INK, Stroke::new(1.0, theme::LIVE_TEAL))
                            } else {
                                (theme::DARK_PANEL_HI, theme::INK, Stroke::new(1.0, theme::HAIRLINE))
                            };
                            let r = ui.add(
                                egui::Button::new(RichText::new(chip_text).size(11.5).color(ink))
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(theme::RADIUS_CONTROL),
                            );
                            if r.clicked() {
                                picked = Some(i);
                            }
                        }
                    });
                }

                // Selected section detail bar
                ui.add_space(5.0);
                ui.painter().hline(
                    ui.available_rect_before_wrap().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0, theme::HAIRLINE),
                );
                ui.add_space(5.0);
                let cur = &spans[selected];
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .add_enabled(selected > 0, egui::Button::new(RichText::new("‹").size(14.0).color(theme::INK))
                            .fill(theme::DARK_PANEL_HI)
                            .stroke(Stroke::new(1.0, theme::HAIRLINE))
                            .min_size(egui::vec2(24.0, 22.0)))
                        .on_hover_text("Inspect previous section")
                        .clicked()
                    {
                        picked = Some(selected.saturating_sub(1));
                    }
                    if ui
                        .add_enabled(selected + 1 < n, egui::Button::new(RichText::new("›").size(14.0).color(theme::INK))
                            .fill(theme::DARK_PANEL_HI)
                            .stroke(Stroke::new(1.0, theme::HAIRLINE))
                            .min_size(egui::vec2(24.0, 22.0)))
                        .on_hover_text("Inspect next section")
                        .clicked()
                    {
                        picked = Some((selected + 1).min(n - 1));
                    }
                    ui.label(
                        RichText::new(format!("{:02} / {:02}", selected + 1, n))
                            .monospace()
                            .size(12.0)
                            .color(theme::INK_2),
                    );
                    ui.label(
                        RichText::new(&cur.name)
                            .font(theme::medium_font(14.5))
                            .color(theme::INK),
                    );
                    if timed {
                        ui.label(RichText::new("·").size(12.0).color(theme::MUTED));
                        let span_text = match cur.duration {
                            Some(d) => format!("{} – {} ({})", format_duration(cur.start), format_duration(cur.end), format_duration(d)),
                            None => format!("from {}", format_duration(cur.start)),
                        };
                        ui.label(RichText::new(span_text).monospace().size(12.0).color(theme::CABLE_CYAN));
                    }
                    if let Some((b0, b1)) = cur.bars {
                        ui.label(RichText::new("·").size(12.0).color(theme::MUTED));
                        let count = b1.saturating_sub(b0) + 1;
                        let bar_txt = if b0 == b1 {
                            format!("Bar {b0}")
                        } else {
                            format!("Bars {b0}–{b1} ({count} bars)")
                        };
                        label(ui, bar_txt);
                    } else if cur.chord_count > 0 {
                        ui.label(RichText::new("·").size(12.0).color(theme::MUTED));
                        label(ui, format!("{} chord{}", cur.chord_count, if cur.chord_count == 1 { "" } else { "s" }));
                    }
                    ui.label(RichText::new("·").size(12.0).color(theme::MUTED));
                    let active_count = cur.active_entries.iter().filter(|&&on| on).count();
                    if entries.is_empty() || active_count == 0 {
                        label(ui, "Playback only");
                    } else {
                        label(ui, format!("{active_count} of {} active", entries.len()));
                    }
                    if live.is_some()
                        && live != Some(selected)
                        && theme::wrapped_chip_button(ui, "Recall part", false)
                            .on_hover_text("Switch sounds now without seeking the backing track.")
                            .clicked()
                    {
                        recall = true;
                    }
                });
            });

        (picked, recall)
    }
}

fn x_of_time(
    t: f64,
    first_start: f64,
    lead_w: f32,
    rail_left: f32,
    spans: &[SectionSpan],
    rects: &[Rect],
) -> f32 {
    if spans.is_empty() || rects.is_empty() {
        return rail_left;
    }
    if lead_w > 0.0 && t < first_start {
        let frac = (t / first_start.max(1e-6)).clamp(0.0, 1.0) as f32;
        return rail_left + lead_w * frac;
    }
    for (span, rect) in spans.iter().zip(rects) {
        if t <= span.end {
            let len = (span.end - span.start).max(1e-6);
            let frac = ((t - span.start) / len).clamp(0.0, 1.0) as f32;
            return rect.left() + rect.width() * frac;
        }
    }
    rects.last().map_or(rail_left, |r| r.right())
}

fn section_tooltip(i: usize, span: &SectionSpan, entries: &[RackEntry<'_>], timed: bool) -> String {
    let mut lines = vec![format!("{:02} · {}", i + 1, span.name)];
    if timed {
        let range = match span.duration {
            Some(d) => format!("{} – {} ({})", format_duration(span.start), format_duration(span.end), format_duration(d)),
            None => format!("from {}", format_duration(span.start)),
        };
        lines.push(range);
    }
    if let Some((b0, b1)) = span.bars {
        let count = b1.saturating_sub(b0) + 1;
        lines.push(if b0 == b1 {
            format!("Bar {b0} · {} chords", span.chord_count)
        } else {
            format!("Bars {b0}–{b1} ({count} bars) · {} chords", span.chord_count)
        });
    } else if span.chord_count > 0 {
        lines.push(format!("{} chords", span.chord_count));
    }
    let active: Vec<&str> = entries
        .iter()
        .zip(&span.active_entries)
        .filter_map(|(e, &on)| on.then_some(e.display_name()))
        .collect();
    if active.is_empty() {
        lines.push("Playback only".into());
    } else {
        lines.push(format!("Active: {}", active.join(" · ")));
    }
    lines.push("Click to inspect without switching sound.".into());
    lines.join("\n")
}

fn draw_rack_overview(
    ui: &mut Ui,
    song: &Song,
    part: &Part,
    entries: &[RackEntry<'_>],
    spans: &[SectionSpan],
    selected: usize,
) {
    let active_count = entries.iter().filter(|e| e.assignment(part).is_some()).count();
    let group_count = entries.iter().filter(|e| matches!(e, RackEntry::Group { .. })).count();
    let single_count = entries.len().saturating_sub(group_count);
    ui.horizontal_wrapped(|ui| {
        theme::section_label(ui, "Racks");
        let summary = if group_count > 0 && single_count > 0 {
            format!(
                "{group_count} sound group{} · {single_count} rack{} · {active_count} active in {}",
                if group_count == 1 { "" } else { "s" },
                if single_count == 1 { "" } else { "s" },
                strip_leading_timestamp(&part.name)
            )
        } else if group_count > 0 {
            format!(
                "{group_count} sound group{} · {active_count} active in {}",
                if group_count == 1 { "" } else { "s" },
                strip_leading_timestamp(&part.name)
            )
        } else {
            format!(
                "{} rack{} · {active_count} active in {}",
                entries.len(),
                if entries.len() == 1 { "" } else { "s" },
                strip_leading_timestamp(&part.name)
            )
        };
        label(ui, summary);
    });
    if entries.is_empty() {
        label(ui, "No racks assigned to this song.");
        return;
    }

    ui.add_space(2.0);
    let avail_w = ui.available_width();
    let gap = 8.0;
    let cols = if avail_w >= 640.0 && entries.len() > 1 { 2 } else { 1 };
    let card_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(160.0);

    for row in entries.chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for entry in row {
                ui.allocate_ui_with_layout(
                    egui::vec2(card_w, 0.0),
                    egui::Layout::top_down(Align::Min),
                    |ui| {
                        draw_rack_card(ui, card_w, song, part, entry, spans, selected);
                    },
                );
            }
        });
        ui.add_space(2.0);
    }
}

fn draw_rack_card(
    ui: &mut Ui,
    width: f32,
    song: &Song,
    part: &Part,
    entry: &RackEntry<'_>,
    spans: &[SectionSpan],
    selected: usize,
) {
    let assign = entry.assignment(part);
    let active = assign.is_some();
    let fill = if active { theme::UNIT_FACE } else { theme::PAPER_SINK };
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, theme::HAIRLINE))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(egui::Margin { left: 13, right: 11, top: 8, bottom: 8 });
    let resp = frame.show(ui, |ui| {
        ui.set_width((width - 24.0).max(100.0));
        ui.spacing_mut().item_spacing.y = 3.0;

        // Top row: badge, left-aligned name, active/silent status
        ui.horizontal(|ui| {
            if matches!(entry, RackEntry::Single(_)) {
                let badge_text = format!("{}", entry.rig() + 1);
                let (b_rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                ui.painter().rect_filled(b_rect, 3.0, if active { theme::DARK_PANEL_HI } else { theme::RACK_BAY });
                ui.painter().text(
                    b_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    badge_text,
                    theme::medium_font(11.0),
                    if active { theme::INK } else { theme::INK_2 },
                );
            }
            let status_text = if active { "Active" } else { "Silent" };
            let status_color = if active { theme::LIVE_TEAL } else { theme::INK_2 };
            let name_color = if active { theme::INK } else { theme::INK_2 };
            let title_max = (ui.available_width() - 56.0).max(60.0);
            ui.allocate_ui_with_layout(
                egui::vec2(title_max, 20.0),
                egui::Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(entry.display_name())
                                .font(theme::medium_font(14.0))
                                .color(name_color),
                        )
                        .truncate(),
                    )
                    .on_hover_text(entry.display_name());
                },
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(status_text).font(theme::medium_font(11.5)).color(status_color));
            });
        });

        // MIDI device + active sound (for sound groups)
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(RichText::new(entry.device()).size(11.0).color(theme::CABLE_CYAN)).truncate())
                .on_hover_text(entry.device());
            if let RackEntry::Group { selected: sel_col, .. } = entry {
                ui.label(RichText::new("·").size(11.0).color(theme::MUTED));
                ui.label(RichText::new(format!("Selected: {}", sel_col.name)).size(11.5).color(theme::INK));
            }
        });

        let col = match entry {
            RackEntry::Group { selected, .. } => *selected,
            RackEntry::Single(c) => *c,
        };
        if !col.instruments.is_empty() || !col.fx.is_empty() {
            let mut chain = Vec::new();
            if !col.instruments.is_empty() {
                chain.push(col.instruments.clone());
            }
            if !col.fx.is_empty() {
                chain.push(format!("FX: {}", col.fx));
            }
            ui.add(egui::Label::new(RichText::new(chain.join("  ·  ")).size(11.5).color(theme::CREAM_META)).truncate())
                .on_hover_text(chain.join(" · "));
        }

        // Active details OR where silent rack plays
        if let Some(r) = assign {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if r.key_lo == 0 && r.key_hi == 127 {
                    label(ui, "Full range");
                } else {
                    let keys = format!("{} – {}", crate::setlist::note_label(r.key_lo), crate::setlist::note_label(r.key_hi));
                    ui.label(RichText::new(keys).monospace().size(11.5).color(theme::CABLE_CYAN));
                    let (bar, _) = ui.allocate_exact_size(egui::vec2(54.0, 7.0), egui::Sense::hover());
                    ui.painter().rect_filled(bar, 2.0, theme::PAPER_SINK);
                    let x0 = bar.left() + bar.width() * (f32::from(r.key_lo) / 127.0);
                    let x1 = bar.left() + bar.width() * (f32::from(r.key_hi).max(f32::from(r.key_lo) + 1.0) / 127.0);
                    ui.painter().rect_filled(
                        Rect::from_min_max(Pos2::new(x0, bar.top()), Pos2::new(x1.min(bar.right()), bar.bottom())),
                        2.0,
                        theme::CABLE_CYAN,
                    );
                }
                label(ui, "·");
                label(ui, format!("Level {:.0}%", r.level * 100.0));
                if r.transpose != 0 {
                    label(ui, "·");
                    label(ui, format!("Transpose {:+}", r.transpose));
                }
                if let Some(pan) = r.pan.filter(|p| p.abs() >= 0.005) {
                    label(ui, "·");
                    label(ui, format!("Pan {:.0}% {}", pan.abs() * 100.0, if pan < 0.0 { "L" } else { "R" }));
                }
                let fx_ov = part.fx.iter().filter(|f| col.nodes.contains(&f.node)).count();
                let knob_ov = part.params.iter().filter(|p| col.nodes.contains(&p.node)).count()
                    + part.plugin_params.iter().filter(|p| col.nodes.contains(&p.node)).count();
                if (fx_ov > 0 || knob_ov > 0) && song.parts.len() > 1 {
                    let mut ov = Vec::new();
                    if fx_ov > 0 {
                        ov.push(format!("{fx_ov} FX"));
                    }
                    if knob_ov > 0 {
                        ov.push(format!("{knob_ov} knob{}", if knob_ov == 1 { "" } else { "s" }));
                    }
                    label(ui, "·");
                    label(ui, ov.join(" · "));
                }
            });
        } else {
            let plays_in: Vec<&str> = song
                .parts
                .iter()
                .filter(|p| entry.assignment(p).is_some())
                .map(|p| strip_leading_timestamp(&p.name))
                .collect();
            let text = if plays_in.is_empty() {
                "Unused in parts".to_owned()
            } else {
                format!("Plays in {}", plays_in.join(", "))
            };
            ui.add(egui::Label::new(RichText::new(&text).size(11.5).color(theme::INK_2)).truncate())
                .on_hover_text(text);
        }

        // Variants row for sound groups
        if let RackEntry::Group { alternates, .. } = entry {
            if !alternates.is_empty() {
                let alt_names = alternates.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join("  ·  ");
                let text = format!("Variants: {alt_names}");
                ui.add(egui::Label::new(RichText::new(&text).size(11.5).color(theme::INK_2)).truncate())
                    .on_hover_text(text);
            }
        }

        // Mini section presence strip (when there is more than one section)
        if spans.len() > 1 {
            let active_total = song.parts.iter().filter(|p| entry.assignment(p).is_some()).count();
            let presence_label = if active_total == song.parts.len() {
                format!("All {} sections", song.parts.len())
            } else {
                format!("{active_total} / {} sections", song.parts.len())
            };
            ui.horizontal(|ui| {
                let bar_w = (ui.available_width() - 96.0).clamp(48.0, 220.0);
                let (strip, _) = ui.allocate_exact_size(egui::vec2(bar_w, 8.0), egui::Sense::hover());
                let seg_gap = 1.5;
                let seg_w = ((strip.width() - seg_gap * (spans.len().saturating_sub(1)) as f32) / spans.len() as f32).max(1.5);
                let mut sx = strip.left();
                for (i, p) in song.parts.iter().enumerate() {
                    let on = entry.assignment(p).is_some();
                    let seg = Rect::from_min_max(
                        Pos2::new(sx, strip.top() + if i == selected { 0.0 } else { 2.0 }),
                        Pos2::new((sx + seg_w).min(strip.right()), strip.bottom() - if i == selected { 0.0 } else { 2.0 }),
                    );
                    let col = if on { theme::LIVE_TEAL } else { theme::HAIRLINE };
                    if seg.width() > 0.5 {
                        ui.painter().rect_filled(seg, 1.0, col);
                        if i == selected {
                            ui.painter().rect_stroke(
                                seg,
                                1.0,
                                Stroke::new(1.0, theme::ACCENT),
                                egui::StrokeKind::Outside,
                            );
                        }
                    }
                    sx += seg_w + seg_gap;
                }
                ui.label(RichText::new(presence_label).size(11.0).color(theme::INK_2));
            });
        }
    });

    if active {
        let r = resp.response.rect;
        let accent = Rect::from_min_max(
            Pos2::new(r.left() + 1.0, r.top() + 5.0),
            Pos2::new(r.left() + 4.0, r.bottom() - 5.0),
        );
        ui.painter().rect_filled(accent, 1.5, theme::LIVE_TEAL);
    }
}

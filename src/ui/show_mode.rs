//! Show mode (#210): the locked stage screen. From two metres away it says
//! which song and part this is, what comes next and whether sound goes out,
//! and Panic silences every rig. While it is open `frame_ui` runs
//! [`DemoApp::show_frame`] in place of the editing frame, so no key, click or
//! dropped file reaches the patch, the mix or the setlist. Its own keyboard
//! controls are `←` / `→` and `PageUp` / `PageDown` for parts (`Shift` for
//! songs), `↑` / `↓` to scroll song notes, `Space` for the song backing
//! or master when unaccompanied, `J` to preview a song, `R` / `N` / `C` to switch layouts,
//! `P` for practice, `Shift+T` for tap tempo, `Ctrl+T` for the tuner (short `Esc` closes
//! it), the Panic button, and `Esc` held until its line fills and then let go
//! to leave. Hardware MIDI, the engine and agents keep running: a foot switch
//! still steps the part, and the screen follows.

use super::*;
use crate::setlist::StageLayout;
mod controls;

mod backing;
mod practice;
use backing::Pick;
mod chart;
mod jump;
mod rack;
mod score;
mod sounds;
pub(super) mod timeline;

/// How long Esc is held before letting go of it leaves.
#[cfg(test)]
pub(super) const LEAVE_HOLD_SECS: f32 = 1.0;
/// The floors of the master meter (`meter_db_pos`) and of a rig meter
/// (`edge_display_level`), in dBFS.
const MASTER_FLOOR_DB: f32 = -60.0;
const RIG_FLOOR_DB: f32 = -48.0;
/// How long the screen says "All notes off" after a Panic.
const PANIC_NOTE_SECS: f32 = 2.0;
/// One meter row: a rig or the master.
const METER_ROW_H: f32 = 44.0;
const METER_GAP: f32 = 8.0;

#[derive(Default)]
pub(super) struct ShowMode {
    /// `ui_time` Esc went down at.
    esc_since: Option<f32>,
    /// `ui_time` of the last Panic.
    panic_at: Option<f32>,
    /// A rejected on-stage command replaces the shortcut hint briefly.
    error: Option<(f32, String)>,
    /// Where Panic was drawn last.
    pub(super) panic_rect: Option<Rect>,
    /// Vertical scroll offset (points) for the active song's notes/chart.
    notes_scroll_y: f32,
    /// Song index that `notes_scroll_y` belongs to (resets on song switch).
    notes_song: Option<usize>,
    /// Never persisted. Permission is valid only for this song and decode.
    pub(super) jumps_enabled: bool,
    file_song: Option<(usize, u64)>,
    pick: Pick,
    pick_was_following: bool,
    practice: Option<(u64, crate::player::Practice)>,
    chart: chart::Chart,
    timeline: timeline::Timeline,
    layout_override: Option<StageLayout>,
    jump: Option<jump::Jump>,
}

impl ShowMode {
    /// Share the stage chart renderer with the file reader. The reader has
    /// its own scrolling state and never arms live chart jumps.
    pub(super) fn read_chart(&mut self, ui: &mut egui::Ui, rect: Rect, song: &crate::setlist::Song,
        part: usize, player: Option<crate::engine::PlayerPub>, bpm: f32) {
        self.timeline.update_shifted(song, player.map_or(0.0, |p| p.duration), player.map_or(0, |p| p.practice.semitones));
        let position = if player.is_some() && !song.chart_timing.is_empty() {
            self.timeline.position(player, song, bpm).ok()
        } else { None };
        self.draw_chart(ui, rect, song, part, true, position.as_ref(), None);
    }
}

/// What the screen shows, read from the app once a frame.
struct Board {
    song_idx: Option<usize>,
    caption: String,
    song: String,
    part: Option<String>,
    next_part: Option<String>,
    next: Option<String>,
    tempo: String,
    has_notes: bool,
    indicators: Vec<(&'static str, Color32)>,
    /// Live rigs: name and level (`rig_levels`, −48…0 dBFS).
    rigs: Vec<(String, f32)>,
    master: f32,
    master_peak: f32,
}

/// The hero's text laid out at one scale, and the height it takes.
struct HeroBlock {
    inner: Rect,
    height: f32,
    gap: f32,
    caption: theme::TrackedLabel,
    song: Arc<egui::Galley>,
    part: Option<Arc<egui::Galley>>,
    tempo: Arc<egui::Galley>,
    /// The tempo goes under the part: both do not fit on one line.
    stacked: bool,
}

/// The screen's bands, top to bottom.
struct Regions {
    top: Rect,
    hero: Rect,
    next: Rect,
    meters: Rect,
    bottom: Rect,
}

fn regions(screen: Rect, meter_rows: usize, music_stand: bool) -> Regions {
    let margin = if screen.width() < 900.0 { 16.0 } else { 24.0 };
    // At practice-window heights, reclaim spacing before shrinking the
    // playing chord. The full transport and two sound groups can coexist.
    let short = screen.height() < 650.0 || (music_stand && screen.height() < 820.0);
    let tight = music_stand && screen.height() < 560.0;
    let gap = if tight { 6.0 } else if short { 8.0 } else { 16.0 };
    let r = screen.shrink2(Vec2::new(margin, if tight { 6.0 } else if short { 10.0 } else { margin }));
    let (top_h, next_h, bottom_h) = if short { (40.0, 46.0, 80.0) } else { (48.0, 64.0, 80.0) };
    let meters_h = meter_rows as f32 * (METER_ROW_H + METER_GAP) - METER_GAP;
    let top = Rect::from_min_size(r.min, Vec2::new(r.width(), top_h));
    let bottom = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - bottom_h), r.max);
    let meters = Rect::from_min_max(Pos2::new(r.left(), bottom.top() - gap - meters_h), Pos2::new(r.right(), bottom.top() - gap));
    let next = Rect::from_min_max(Pos2::new(r.left(), meters.top() - gap - next_h), Pos2::new(r.right(), meters.top() - gap));
    let hero = Rect::from_min_max(Pos2::new(r.left(), top.bottom() + gap), Pos2::new(r.right(), next.top() - gap));
    Regions { top, hero, next, meters, bottom }
}

/// Seconds east of UTC for `secs` in the system time zone (0 if unknown).
fn local_utc_offset(secs: i64) -> i64 {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r writes only into `tm`; both pointers are valid.
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if ok { tm.tm_gmtoff as i64 } else { 0 }
}

/// The local wall-clock time: `"21:47"` in 24-hour mode or `"9:47 PM"` in 12-hour mode (rule 54).
fn clock_now(clock_24h: bool) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let day = (secs + local_utc_offset(secs)).rem_euclid(86_400);
    let hour = day / 3600;
    let min = day % 3600 / 60;
    if clock_24h {
        format!("{hour:02}:{min:02}")
    } else {
        let suffix = if hour < 12 { "AM" } else { "PM" };
        let h12 = match hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{h12}:{min:02} {suffix}")
    }
}

/// `text` in the medium face, as large as fits `width` between `min` and
/// `max` points (in 0.5 pt steps, rule 17), truncated below `min`.
fn fitted(p: &egui::Painter, text: &str, max: f32, min: f32, width: f32, color: Color32) -> Arc<egui::Galley> {
    let natural = p.layout_no_wrap(text.to_owned(), theme::medium_font(max), color).size().x;
    let size = if natural <= width { max } else { ((max * width / natural) * 2.0).floor() / 2.0 }.max(min);
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(theme::medium_font(size), color));
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    p.layout_job(job)
}

/// Tracked upper-case micro-caps (§2.2).
fn tracked(p: &egui::Painter, text: &str, size: f32) -> theme::TrackedLabel {
    p.fonts_mut(|f| theme::layout_tracked(f, &text.to_uppercase(), FontId::proportional(size), 0.14))
}

/// [`tracked`] no wider than `width`: smaller down to `min` points, then cut
/// short with an ellipsis.
fn tracked_fit(p: &egui::Painter, text: &str, max: f32, min: f32, width: f32) -> theme::TrackedLabel {
    let label = tracked(p, text, max);
    if label.size.x <= width {
        return label;
    }
    let size = (((max * width / label.size.x) * 2.0).floor() / 2.0).max(min);
    let mut chars: Vec<char> = text.chars().collect();
    loop {
        let shown: String = if chars.len() < text.chars().count() { chars.iter().collect::<String>() + "…" } else { text.to_owned() };
        let label = tracked(p, &shown, size);
        if label.size.x <= width || chars.is_empty() {
            return label;
        }
        chars.pop();
    }
}

/// [`tracked`] painted at `pos`; returns its size.
fn caption(p: &egui::Painter, pos: Pos2, text: &str, size: f32, color: Color32) -> Vec2 {
    let label = tracked(p, text, size);
    theme::paint_tracked(p, pos, &label, color);
    label.size
}

/// A horizontal stepped meter (flat segments, cream → tomato → clip) from
/// `floor_db` to 0 dBFS; `pos` and `peak` are positions on that scale.
fn paint_bar(p: &egui::Painter, r: Rect, pos: f32, peak: Option<f32>, floor_db: f32) {
    let segs = ((r.width() / 12.0) as usize).max(8);
    let seg_w = r.width() / segs as f32;
    let lit = lit_segments(pos, segs);
    let peak_i = peak.map(|v| ((v.clamp(0.0, 1.0) * segs as f32).ceil() as usize).min(segs));
    let mut mesh = egui::Mesh::default();
    mesh.reserve_vertices(segs * 4);
    mesh.reserve_triangles(segs * 2);
    for i in 0..segs {
        let sr = Rect::from_min_size(Pos2::new(r.left() + i as f32 * seg_w + 1.0, r.top()), Vec2::new(seg_w - 2.0, r.height()));
        let db = floor_db * (1.0 - (i as f32 + 0.5) / segs as f32);
        let on = i < lit || peak_i.is_some_and(|k| k > 0 && i + 1 == k);
        mesh.add_colored_rect(sr, if on { theme::meter_color((db - MASTER_FLOOR_DB) / -MASTER_FLOOR_DB) } else { theme::METER_TRACK });
    }
    p.add(Shape::mesh(mesh));
}

/// A sliding window over the song form, including previous and upcoming
/// sections. Current is identified by its number and underline as well as color.
fn paint_parts(p: &egui::Painter, hero: Rect, song: &crate::setlist::Song, current: usize) {
    let area = hero.shrink2(Vec2::new(28.0, 24.0));
    let count = ((area.width() / 115.0) as usize).clamp(2, 8).min(song.parts.len());
    let first = current.saturating_sub((count - 1) / 2).min(song.parts.len() - count);
    let w = (area.width() + 8.0) / count as f32;
    for (col, i) in (first..first + count).enumerate() {
        let start = area.left_bottom() + Vec2::new(w * col as f32, -5.0);
        let active = i == current;
        let line = if active { theme::ACCENT } else { theme::HAIRLINE };
        p.rect_filled(Rect::from_min_size(start, Vec2::new(w - 8.0, 5.0)), 2.0, line);
        let ink = if active { theme::CREAM } else { theme::CREAM_MID };
        let label = format!("{:02}  {}", i + 1, song.parts[i].name);
        let g = fitted(p, &label, 19.0, 13.0, w - 12.0, ink);
        p.galley(start - Vec2::new(0.0, g.size().y + 10.0), g, ink);
    }
}

/// The hero's text at `scale`.
fn hero_block(p: &egui::Painter, board: &Board, hero: Rect, scale: f32) -> HeroBlock {
    let q = |v: f32| (v * scale * 2.0).round() / 2.0;
    let pad = q(36.0);
    let inner = hero.shrink2(Vec2::new(pad, pad * 0.8));
    let gap = q(10.0);
    let caption = tracked_fit(p, &board.caption, q(20.0), q(12.0).min(12.0), inner.width());
    let song = fitted(p, &board.song, q(112.0), q(44.0), inner.width(), theme::CREAM);
    let tempo = p.layout_no_wrap(board.tempo.clone(), theme::medium_font(q(44.0)), theme::CREAM_META);
    let beside = inner.width() - tempo.size().x - q(48.0);
    let stacked = board.part.as_ref().is_some_and(|t| p.layout_no_wrap(t.clone(), theme::medium_font(q(64.0)), theme::LIVE_TEAL).size().x > beside);
    let part = board.part.as_ref().map(|t| fitted(p, t, q(64.0), q(32.0), if stacked { inner.width() } else { beside }, theme::LIVE_TEAL));
    let lines = match (&part, stacked) {
        (Some(g), false) => g.size().y,
        (Some(g), true) => g.size().y + tempo.size().y,
        (None, _) => tempo.size().y,
    };
    let height = caption.size.y + gap + song.size().y + gap + lines;
    HeroBlock { inner, height, gap, caption, song, part, tempo, stacked }
}

fn paint_title(p: &egui::Painter, board: &Board, hero: Rect) {
    // A zoom change can leave no space between the fixed bars for one frame.
    // Never pass that transient negative height to the font rasterizer.
    if hero.height() < 20.0 || hero.width() < 64.0 { return; }
    // When the chart takes centre stage, keep the live song, part and
    // tempo readable in one row instead of shrinking the whole title card.
    if hero.height() < 132.0 {
        let r = hero.shrink2(Vec2::new(22.0, 0.0));
        let size = (hero.height() * 0.55).min(54.0);
        let mut x = r.left();
        for (text, portion, scale, color) in [
            (board.song.as_str(), 0.46, 1.0, theme::CREAM),
            (board.part.as_deref().unwrap_or_default(), 0.27, 0.85, theme::LIVE_TEAL),
            (board.tempo.as_str(), 0.27, 0.72, theme::CREAM_META),
        ] {
            let width = r.width() * portion;
            let g = fitted(p, text, size * scale, 14.0, width - 12.0, color);
            let left = if color == theme::CREAM_META { r.right() - g.size().x } else { x };
            p.galley(Pos2::new(left, r.center().y - g.size().y / 2.0), g, color);
            x += width;
        }
        return;
    }
    let mut scale = (hero.height() / 330.0).clamp(0.12, 1.4);
    let mut block = hero_block(p, board, hero, scale);
    if block.height > block.inner.height() {
        scale *= (block.inner.height() / block.height).clamp(0.5, 1.0);
        block = hero_block(p, board, hero, scale);
    }
    let HeroBlock { inner, height, gap, caption: cap, song, part, tempo, stacked } = block;
    let top = (hero.center().y - height / 2.0).max(inner.top());
    theme::paint_tracked(p, Pos2::new(inner.left(), top), &cap, theme::CREAM_DIM);
    let song_top = top + cap.size.y + gap;
    let line_top = song_top + song.size().y + gap;
    p.galley(Pos2::new(inner.left(), song_top), song, theme::CREAM);
    let tempo_pos = match part {
        Some(part) => {
            let part_h = part.size().y;
            p.galley(Pos2::new(inner.left(), line_top), part, theme::LIVE_TEAL);
            if stacked {
                Pos2::new(inner.left(), line_top + part_h)
            } else {
                Pos2::new(inner.right() - tempo.size().x, line_top + part_h - tempo.size().y)
            }
        }
        None => Pos2::new(inner.left(), line_top),
    };
    p.galley(tempo_pos, tempo, theme::CREAM_META);
}

impl DemoApp {
    /// Open or close Show mode. Opening lets go of what a key or the pointer
    /// holds: its release would never reach the editing frame.
    pub(super) fn set_show_mode(&mut self, on: bool) {
        if on == self.show_mode.is_some() {
            return;
        }
        if on {
            self.release_kb_drag_note();
            self.release_laptop_keys();
            self.drag = Drag::None;
            for c in &mut self.cables {
                (c.over_a, c.over_b) = (None, None);
            }
            self.press = None;
            self.pending = None;
            self.hover = None;
            self.drag_cursor = None;
            self.drop_ghost = None;
            self.send_drag = None;
            self.mixer_knob_drag = None;
            self.mixer_strip_drag = None;
            self.cc_learn = None;
            self.show_learn = None;
            self.show_mode = Some(ShowMode::default());
            self.sync_show_backing();
        } else {
            if let Some((_, file)) = self.show_mode.as_ref().filter(|s| s.jumps_enabled).and_then(|s| s.file_song) {
                let _ = self.player_action(file, crate::control::PlayerAction::SetJumps { enabled: false });
            }
            self.unit_rects.fill(Rect::NOTHING);
            self.show_mode = None;
        }
    }

    /// All notes off on every rig: the engine releases them, the keys go dark.
    pub(super) fn panic(&mut self) {
        if let Some(bus) = &self.bus {
            bus.lock().unwrap_or_else(|e| e.into_inner()).send(Command::Panic);
        }
        self.panicked();
    }

    /// What the app shows of a Panic the engine did: the keys go dark and
    /// Show mode says so.
    pub(super) fn panicked(&mut self) {
        self.release_kb_drag_note();
        self.held_keys.clear();
        self.notes_down = [0; 128];
        self.note_offs.clear();
        self.kb_sustain = false;
        self.kb_sustained = [false; 128];
        let now = self.ui_time;
        if let Some(show) = &mut self.show_mode {
            show.panic_at = Some(now);
            show.jump = None;
        }
    }

    /// The frame while Show mode is open: the engine, agents and hardware are
    /// served as in the editing frame, and input reaches only this screen.
    pub(super) fn show_frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.flip_requested = false;
        if !std::mem::take(&mut self.logic_ran) {
            self.frame_feeds(&ctx);
        }
        let dt = ctx.input(|i| i.stable_dt).clamp(1.0 / 240.0, 1.0 / 20.0);
        self.sync_main_knobs();
        self.sync_midi_knobs();
        if self.show_mode.as_ref().is_some_and(|s| s.jump.is_none() && s.practice.is_none())
            && ctx.input_mut(|i| i.modifiers == Modifiers::NONE && i.consume_key(Modifiers::NONE, Key::P))
        {
            self.open_practice();
        }
        let editing = self.show_mode.as_ref().is_some_and(|s| s.practice.is_some());
        if !editing { self.show_shortcuts(&ctx); }
        let navigating = accessibility::enabled(&ctx) && ctx.memory(|m| m.focused().is_some());
        // Shift variants are checked before NONE (rule 143), and plain/command
        // controls reject extra Alt/Shift modifiers so stray chords stay locked.
        let (step, toggle_play, tap_tempo, toggle_tuner, scroll_delta) = ctx.input_mut(|i| {
            if editing || i.modifiers.alt {
                return (None, false, false, false, 0.0);
            }
            let step = [
                (Modifiers::SHIFT, Key::PageUp, "prev_song"),
                (Modifiers::SHIFT, Key::PageDown, "next_song"),
                (Modifiers::SHIFT, Key::ArrowLeft, "prev_song"),
                (Modifiers::SHIFT, Key::ArrowRight, "next_song"),
                (Modifiers::NONE, Key::PageUp, "prev_part"),
                (Modifiers::NONE, Key::PageDown, "next_part"),
                (Modifiers::NONE, Key::ArrowLeft, "prev_part"),
                (Modifiers::NONE, Key::ArrowRight, "next_part"),
            ]
            .into_iter()
            .find(|&(m, k, _)| (!navigating || matches!(k, Key::PageUp | Key::PageDown)) && i.consume_key(m, k))
            .filter(|_| self.show_mode.as_ref().is_none_or(|show| show.jump.is_none()))
            .map(|(_, _, a)| a);
            let play = !navigating && Self::consume_play_key(i);
            let tap = i.consume_key(Modifiers::SHIFT, Key::T);
            let tuner = !i.modifiers.shift && i.consume_key(Modifiers::COMMAND, Key::T);
            let scroll = if navigating {
                0.0
            } else if !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                72.0
            } else if !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                -72.0
            } else {
                0.0
            };
            (step, play, tap, tuner, scroll)
        });
        if let Some(action) = step {
            let _ = self.step_setlist(action);
        }
        if toggle_play {
            self.toggle_play();
        }
        if tap_tempo {
            self.ui_transport_grace = self.ui_time + 0.6;
            self.tap_tempo_at(self.tap_origin.elapsed().as_secs_f64());
        }
        if toggle_tuner {
            self.tuner_on = !self.tuner_on;
            if !self.tuner_on {
                self.tuner_rect = Rect::NOTHING;
            }
        }
        if scroll_delta != 0.0 {
            if let Some(show) = &mut self.show_mode {
                show.notes_scroll_y = (show.notes_scroll_y + scroll_delta).max(0.0);
                show.chart.manual_scroll();
            }
        }
        self.update(dt);
        self.publish_patch();
        self.publish_pins();
        self.show_paint(ui);
        self.tuner_panel(&ctx);
        if editing || self.show_mode.as_ref().is_some_and(|show| show.practice.is_some()) {
            self.practice_dialog(&ctx);
            self.frame_end(&ctx);
            return;
        }
        // Leaving waits for the release: an Esc still held, and its key
        // repeats, would otherwise reach the editing frame and close the
        // view Show mode was opened from. A short Esc press closes an open
        // tuner without leaving Show mode.
        let (esc, esc_released) = ctx.input(|i| (i.key_down(Key::Escape), i.key_released(Key::Escape)));
        let now = self.ui_time;
        let hold_secs = self.show_mode_cfg.leave_hold_secs;
        let mut close_tuner = false;
        let leave = self.show_mode.as_mut().is_some_and(|show| {
            let was_down = show.esc_since.is_some();
            let held_out = show.esc_since.is_some_and(|t| now - t >= hold_secs);
            show.esc_since = if esc { Some(show.esc_since.unwrap_or(now)) } else { None };
            if !esc && (was_down || esc_released) && !held_out {
                if self.tuner_on { close_tuner = true; }
                else { show.cancel_pick(); }
            }
            !esc && held_out
        });
        if close_tuner {
            self.tuner_on = false;
            self.tuner_rect = Rect::NOTHING;
        }
        if leave {
            self.set_show_mode(false);
        }
        self.frame_end(&ctx);
    }

    fn stage_layout(&self) -> StageLayout {
        let song = self.setlist.current();
        let idx = song.map(|(_, _, pos)| pos.song);
        self.show_mode.as_ref().filter(|s| s.notes_song == idx).and_then(|s| s.layout_override)
            .unwrap_or_else(|| song.map(|(s, _, _)| s.stage_layout).unwrap_or_default())
    }

    pub(super) fn show_mode_rack_active(&self) -> bool {
        self.show_mode.as_ref().is_some_and(|s| s.jump.is_none()) && self.stage_layout() == StageLayout::Rack
    }

    /// The decode request and the engine snapshot must agree. In particular,
    /// a failed or still loading replacement cannot seek the old buffer.
    pub(super) fn song_player(&self) -> Option<crate::engine::PlayerPub> {
        let (song, _, _) = self.setlist.current()?;
        let (id, path) = self.player_request.as_ref()?;
        let p = self.player;
        // An embedded file is relative on disk, while the decoder receives
        // its absolute path. Compare lexically without filesystem I/O here.
        let reference = song.backing.as_deref()?;
        let same = match song.backing_package.as_deref() {
            Some(root) => std::path::Path::new(path).strip_prefix(root).is_ok_and(|p| p == std::path::Path::new(reference)),
            None => path == reference,
        };
        (p.loaded && p.file != 0 && p.file == *id && same
            && p.duration.is_finite() && p.duration > 0.0 && p.pos.is_finite() && p.pos >= 0.0)
            .then_some(p)
    }

    /// Only the backing clock changes. The engine checks the load id again when
    /// the request reaches the render block, even if a new file just arrived.
    pub(super) fn seek_chord(&mut self, song_index: usize, file: u64, index: usize) -> Result<f64, String> {
        self.sync_show_backing();
        if self.show_mode.as_ref().is_some_and(|s| !s.jumps_enabled || s.file_song != Some((song_index, file))) {
            return Err("Turn on Jumps for this song first.".into());
        }
        let (song, _, pos) = self.setlist.current().ok_or("Select a song first.")?;
        let player = self.song_player().filter(|p| p.file == file && pos.song == song_index)
            .ok_or("The song's backing track is not loaded.")?;
        crate::setlist::validate_chart_timing(&song.chart_timing, &crate::setlist::parse_chart(&song.notes))?;
        if song.chart_timing.last().is_some_and(|c| c.seconds >= player.duration) {
            return Err("Timing exceeds track duration.".into());
        }
        let seconds = song.chart_timing.get(index).ok_or("No such timed chord.")?.seconds;
        self.send_player(Command::SeekPlayer { file, seconds })?;
        if let Some(show) = &mut self.show_mode {
            show.chart.resume_follow();
        }
        Ok(seconds)
    }

    fn board(&self) -> Board {
        let sl = &self.setlist;
        let (caption, song, part) = match sl.current() {
            Some((s, p, pos)) => (
                format!("Song {} of {} · part {} of {}", pos.song + 1, sl.songs.len(), pos.part + 1, s.parts.len()),
                s.name.clone(),
                Some(p.name.clone()),
            ),
            None if sl.songs.is_empty() => ("No setlist".into(), "Every rack plays".into(), None),
            None => ("Setlist not started · → or PageDown starts".into(), "Every rack plays".into(), None),
        };
        let rigs = if self.show_mode_cfg.show_rig_meters {
            (0..self.rig_count())
                .filter(|&r| self.rig_zones.get(r).is_none_or(|z| z.live))
                .map(|r| (self.balance_label(r,self.rig_name(r)), self.rig_levels.get(r).copied().unwrap_or(0.0)))
                .collect()
        } else {
            Vec::new()
        };
        let next_part = sl.current().and_then(|(s, _, pos)| s.parts.get(pos.part + 1).map(|p| p.name.clone()));
        // Preserve the most important warnings even when space is tight.
        let mut indicators = self.hotplug_indicators();
        if self.audio_host.is_none() && self.audio_backend_err.is_some() {
            indicators.push(("NO AUDIO OUT", theme::CLIP_BRIGHT));
        }
        if self.master_mute {
            indicators.push(("MASTER MUTED", theme::CLIP_BRIGHT));
        }
        if self.player.playing || self.player.pending {
            indicators.push(("♫ TRACK", theme::LIVE_TEAL));
        }
        if self.counting_in {
            indicators.push(("COUNT IN", theme::CABLE_AMBER));
        } else if self.playing {
            indicators.push(("CLICK", theme::CREAM_META));
        }
        let song_idx = sl.current().map(|(_, _, pos)| pos.song);
        let has_notes = self.show_mode_cfg.show_notes && sl.current().is_some_and(|(s, _, _)| !s.notes.trim().is_empty());
        Board {
            song_idx,
            caption,
            song,
            part,
            next_part,
            next: sl.upcoming_song().map(|i| sl.songs[i].name.clone()),
            tempo: format!("{} BPM · {}", self.bpm.round() as u32, self.time_sig),
            has_notes,
            indicators,
            rigs,
            master: meter_db_pos(self.meter),
            master_peak: meter_db_pos(self.meter_peak),
        }
    }

    /// One-based beat of this bar, taken from the audio clock. The demo
    /// without an engine uses its simulated transport instead.
    fn stage_beat(&self) -> Option<u8> {
        if self.counting_in {
            return Some(self.count_in_beat.saturating_sub(1) % self.time_sig.num + 1);
        }
        if !self.playing { return None; }
        let beats = if let Some(clock) = &self.stage_clock {
            let snap = clock.snapshot();
            if !snap.playing { return None; }
            snap.beats
        } else {
            self.time * self.bpm as f64 / 60.0
        };
        Some(self.time_sig.beat_in_bar(beats).0 + 1)
    }

    pub(super) fn show_error(&mut self, message: String) {
        if let Some(show) = &mut self.show_mode {
            show.error = Some((self.ui_time, message));
        }
    }

    fn show_paint(&mut self, ui: &mut egui::Ui) {
        let mut screen = ui.ctx().content_rect();
        self.switch_status(ui, &mut screen);
        let p = ui.painter().clone();
        let board = self.board();
        let layout = self.stage_layout();
        let chart_available = board.has_notes;
        theme::paper_bg(&p, screen);

        let cols = (((screen.width() - 48.0) / 440.0).floor().clamp(1.0, 3.0) as usize).min(board.rigs.len() + 1);
        let fit_rows = ((screen.height() - 520.0) / (METER_ROW_H + METER_GAP)).floor().max(1.0) as usize;
        let meters = std::iter::once(("Master", board.master, Some(board.master_peak)))
            .chain(board.rigs.iter().map(|(n, l)| (n.as_str(), *l, None)))
            .take(cols * fit_rows);
        let music_stand = board.has_notes && layout == StageLayout::Musician
            && self.setlist.current().is_some_and(|(s, _, _)| !s.chart_timing.is_empty());
        let mut reg = regions(screen, (board.rigs.len() + 1).div_ceil(cols).min(fit_rows), music_stand);
        let sounds = self.setlist.current().filter(|(song, _, _)| !song.sound_variants.is_empty())
            .map(|_| reg.sound_strip());

        // Top: what this screen is, live status indicators, and the clock.
        let lock = if reg.top.width() < 900.0 { "Show · locked" } else { "Show mode · editing locked" };
        let top_cap = caption(&p, reg.top.left_center() - Vec2::new(0.0, 9.0), lock, 18.0, theme::INK_2);
        let clock = p.layout_no_wrap(clock_now(self.show_mode_cfg.clock_24h), theme::medium_font(40.0), theme::INK);
        let clock_x = reg.top.right() - clock.size().x;
        p.galley(Pos2::new(clock_x, reg.top.center().y - clock.size().y / 2.0), clock, theme::INK);
        let clock_x = clock_x - 202.0;
        self.balance_button(ui,Rect::from_min_size(Pos2::new(clock_x,reg.top.center().y-16.0),Vec2::new(188.0,32.0)));
        if !board.indicators.is_empty() {
            let mut ix = reg.top.left() + top_cap.x + 18.0;
            for &(text, col) in &board.indicators {
                let g = p.layout_no_wrap(text.into(), theme::medium_font(14.0), col);
                let pw = g.size().x + 16.0;
                if ix + pw > clock_x - 16.0 {
                    break;
                }
                let pill = Rect::from_min_size(Pos2::new(ix, reg.top.center().y - 13.0), Vec2::new(pw, 26.0));
                p.rect_filled(pill, 4.0, theme::DARK_PANEL);
                p.galley(pill.center() - g.size() / 2.0, g, col);
                ix = pill.right() + 8.0;
            }
            if let Some(beat) = self.stage_beat().filter(|_| self.counting_in || self.song_player().is_none()) {
                let n = self.time_sig.num;
                let width = (clock_x - ix - 28.0).min(300.0);
                let pitch = (width / n as f32).min(50.0);
                if pitch >= 12.0 {
                    let start = ((reg.top.center().x - pitch * n as f32 / 2.0).max(ix)).min(clock_x - pitch * n as f32 - 16.0);
                    for i in 0..n {
                        let on = i + 1 == beat;
                        let color = if self.counting_in { theme::CABLE_AMBER } else { theme::LIVE_TEAL };
                        let pos = Pos2::new(start + i as f32 * pitch, reg.top.center().y);
                        let height = if on { 24.0 } else { 6.0 };
                        let cell = Rect::from_min_size(pos - Vec2::new(0.0, height / 2.0), Vec2::new(pitch - 5.0, height));
                        p.rect_filled(cell, 3.0, if on { color } else { theme::METER_TRACK });
                    }
                }
            }
        }

        // The hero: song, part and tempo, as large as the panel allows,
        // centred in it. When the active song has notes/chords, share the
        // hero band with a scrollable chart card without crowding the title.
        let jumping = self.show_mode.as_ref().is_some_and(|s| s.jump.is_some());
        let controls = !jumping && layout == StageLayout::Controls;
        let rack = !jumping && layout == StageLayout::Rack;
        let large = controls || rack || (!jumping && board.has_notes && layout == StageLayout::Musician);
        self.sync_show_backing();
        let player = self.song_player();
        let mut position = None;
        let mut playhead = None;
        let mut timing_warning = None;
        if let Some(show) = &mut self.show_mode {
            if show.notes_song != board.song_idx {
                show.layout_override = None;
                show.notes_song = board.song_idx;
                show.notes_scroll_y = 0.0;
                show.chart = chart::Chart::default();
                show.timeline = timeline::Timeline::default();
            }
            if let Some((song, _, _)) = self.setlist.current().filter(|(s, _, _)| {
                board.has_notes || !s.chart_timing.is_empty() || s.parts.iter().any(|part| part.at_seconds.is_some())
            }) {
                show.timeline.update_shifted(song, player.map_or(0.0, |p| p.duration), player.map_or(0, |p| p.practice.semitones));
                playhead = player.and_then(|p| show.timeline.playhead(p));
                if board.has_notes && !jumping && !controls && !rack && !song.chart_timing.is_empty() {
                    match show.timeline.position(player, song, self.bpm) {
                        Ok(p) => position = Some(p),
                        Err(warning) => timing_warning = Some(warning),
                    }
                }
            }
        }
        if position.is_none() {
            if let Some(show) = &mut self.show_mode { show.cancel_pick(); }
        }
        self.backing_bar(ui, &mut reg.hero, position.is_some());
        let (mut hero, notes_rect) = if large || ((jumping || board.has_notes) && reg.hero.width() < 760.0 && reg.hero.height() < 280.0) {
            let header_h = if rack {
                (reg.hero.height() * 0.24).min(80.0)
            } else {
                (reg.hero.height() * 0.32).min(118.0)
            };
            let header = Rect::from_min_size(reg.hero.min, Vec2::new(reg.hero.width(), header_h));
            (header, Some(Rect::from_min_max(Pos2::new(reg.hero.left(), header.bottom() + 10.0), reg.hero.max)))
        } else if board.has_notes || jumping {
            if reg.hero.width() >= 760.0 {
                let split_gap = 16.0;
                let available = reg.hero.width() - split_gap;
                let mut hero_w = (available * 0.56).round();
                if position.is_some() && available >= 1160.0 {
                    // Keep both music columns on laptop-sized split screens
                    // while retaining at least 540 points for the readout.
                    hero_w = hero_w.min(available - 620.0);
                }
                let h = Rect::from_min_size(reg.hero.min, Vec2::new(hero_w, reg.hero.height()));
                let n = Rect::from_min_max(Pos2::new(h.right() + split_gap, reg.hero.top()), reg.hero.max);
                (h, Some(n))
            } else {
                let split_gap = 12.0;
                let hero_h = ((reg.hero.height() - split_gap) * 0.48).round();
                let h = Rect::from_min_size(reg.hero.min, Vec2::new(reg.hero.width(), hero_h));
                let n = Rect::from_min_max(Pos2::new(reg.hero.left(), h.bottom() + split_gap), reg.hero.max);
                (h, Some(n))
            }
        } else {
            (reg.hero, None)
        };
        let hero_radius = if notes_rect.is_some() { 24.0 } else { 36.0 };
        p.rect_filled(hero, hero_radius, theme::DARK_PANEL);
        if position.is_none() && !large && hero.height() >= 264.0 {
            if let Some((song, _, pos)) = self.setlist.current().filter(|(s, _, _)| s.parts.len() > 1) {
                paint_parts(&p, hero, song, pos.part);
                hero.max.y -= 76.0;
            }
        }
        if let Some(at) = &position {
            at.paint(&p, hero);
        } else {
            paint_title(&p, &board, hero);
        }

        let mut seek = None;
        if let Some(show) = &mut self.show_mode {
            if let Some(rect) = notes_rect.filter(|_| !controls && !rack) {
                if let Some(jump) = &mut show.jump {
                    jump.paint(&p, rect, &self.setlist);
                } else if let Some((song, _, pos)) = self.setlist.current() {
                    if let Some(i) = show.draw_chart(ui, rect, song, pos.part, large, position.as_ref(), timing_warning) {
                        seek = Some((pos.song, i));
                    }
                }
            }
        }
        if let (Some((song, index)), Some(at)) = (seek, &position) {
            if let Err(message) = self.chart_gesture(song, at.file, index) {
                self.show_error(message);
            }
        }

        if let Some(rect) = notes_rect.filter(|_| controls) {
            self.paint_live_controls(&p, rect);
        }
        if let Some(rect) = notes_rect.filter(|_| rack) {
            self.paint_show_rack(ui, rect);
        }

        // Next part / next song.
        let mut next = reg.next;
        if let (Some(show), Some(head)) = (&self.show_mode, playhead) {
            let rail = next.with_max_y(next.top() + next.height() * 0.52);
            show.timeline.paint_strip(&p, rail, head, position.is_none());
            next.min.y = rail.bottom();
        }
        let name_size = if playhead.is_some() { next.height() * 0.8 } else { 44.0 };
        match (&position, &board.next_part, &board.next) {
            (Some(at), _, _) => at.paint_next(&p, next, &board),
            (_, Some(np), Some(ns)) => {
                let split_x = next.left() + (next.width() * 0.44).round();
                let l_cap = caption(&p, Pos2::new(next.left(), next.center().y - 9.0), "Next part", 16.0, theme::INK_2);
                let np_x = next.left() + l_cap.x + 12.0;
                let np_w = (split_x - 16.0 - np_x).max(40.0);
                let np_g = fitted(&p, np, name_size.min(38.0), name_size.min(20.0), np_w, theme::LIVE_TEAL);
                p.galley(Pos2::new(np_x, next.center().y - np_g.size().y / 2.0), np_g, theme::LIVE_TEAL);

                let r_x = split_x + 8.0;
                let r_cap = caption(&p, Pos2::new(r_x, next.center().y - 9.0), "Next song", 16.0, theme::INK_2);
                let ns_x = r_x + r_cap.x + 12.0;
                let ns_w = (next.right() - ns_x).max(40.0);
                let ns_g = fitted(&p, ns, name_size.min(38.0), name_size.min(20.0), ns_w, theme::INK);
                p.galley(Pos2::new(ns_x, next.center().y - ns_g.size().y / 2.0), ns_g, theme::INK);
            }
            (_, Some(np), None) => {
                let label = caption(&p, Pos2::new(next.left(), next.center().y - 11.0), "Next part", 20.0, theme::INK_2);
                let name_x = next.left() + label.x + 20.0;
                let name = fitted(&p, np, name_size.min(44.0), name_size.min(24.0), (next.right() - name_x).max(40.0), theme::LIVE_TEAL);
                p.galley(Pos2::new(name_x, next.center().y - name.size().y / 2.0), name, theme::LIVE_TEAL);
            }
            (_, None, _) => {
                let label = caption(&p, Pos2::new(next.left(), next.center().y - 11.0), "Next", 20.0, theme::INK_2);
                let name_x = next.left() + label.x + 20.0;
                let (text, color) = match &board.next {
                    Some(n) => (n.as_str(), theme::INK),
                    None => ("End of the setlist", theme::INK_2),
                };
                let name = fitted(&p, text, name_size.min(44.0), name_size.min(24.0), next.right() - name_x, color);
                p.galley(Pos2::new(name_x, next.center().y - name.size().y / 2.0), name, color);
            }
        }

        // Meters: the master, then every rig that plays in this part.
        let col_w = (reg.meters.width() - (cols - 1) as f32 * 24.0) / cols as f32;
        for (i, (name, pos, peak)) in meters.enumerate() {
            let (row, col) = (i / cols, i % cols);
            let cell = Rect::from_min_size(
                Pos2::new(reg.meters.left() + col as f32 * (col_w + 24.0), reg.meters.top() + row as f32 * (METER_ROW_H + METER_GAP)),
                Vec2::new(col_w, METER_ROW_H),
            );
            // The buttons can omit the keyboard prefix. Give the complete
            // rack names a little more room on their own meters.
            let label_w = if sounds.is_some() && i > 0 {
                (cell.width() * 0.54).min(275.0)
            } else {
                (cell.width() * 0.4).min(200.0)
            };
            let g = fitted(&p, name, 28.0, 18.0, label_w - 12.0, theme::INK);
            p.galley(Pos2::new(cell.left(), cell.center().y - g.size().y / 2.0), g, theme::INK);
            let bar = Rect::from_min_max(Pos2::new(cell.left() + label_w, cell.center().y - 10.0), Pos2::new(cell.right(), cell.center().y + 10.0));
            let floor = if peak.is_some() { MASTER_FLOOR_DB } else { RIG_FLOOR_DB };
            paint_bar(&p, bar, pos, peak, floor);
        }

        if let Some(strip) = sounds {
            self.show_song_sounds(ui, strip);
        }

        // Panic (destructive, rule 85) and the way out.
        let bottom = reg.bottom;
        let narrow = (bottom.width() / 900.0).clamp(0.72, 1.0);
        let qsize = |v: f32| ((v * narrow) * 2.0).round() / 2.0;
        let panic_rect = Rect::from_min_size(bottom.left_top(), Vec2::new((bottom.width() * 0.34).clamp(180.0, 300.0), bottom.height()));
        let resp = ui.interact(panic_rect, egui::Id::unique("show_mode_panic"), egui::Sense::click());
        accessibility::button(&resp, "Panic, release all notes");
        let (fill, edge) = if resp.hovered() {
            (mix(theme::DANGER_BG, theme::PAPER_SINK, 0.25), theme::CLIP_BRIGHT)
        } else {
            (theme::DANGER_BG, theme::CLIP_RED)
        };
        p.rect_filled(panic_rect, 4.0, fill);
        p.rect_stroke(panic_rect, 4.0, Stroke::new(2.0, edge), egui::StrokeKind::Inside);
        let word = p.layout_no_wrap("Panic".into(), theme::medium_font(qsize(36.0)), theme::CLIP_BRIGHT);
        p.galley(panic_rect.center() - word.size() / 2.0, word, theme::CLIP_BRIGHT);
        if resp.clicked() {
            self.panic();
        }
        let now = self.ui_time;
        let hold_secs = self.show_mode_cfg.leave_hold_secs;
        let Some(show) = &mut self.show_mode else { return };
        show.panic_rect = Some(panic_rect);
        let held_out = show.esc_since.is_some_and(|t| now - t >= hold_secs);
        let hint_str = if held_out { "Let go of Esc to leave" } else { "Hold Esc to leave" };
        let hint = p.layout_no_wrap(hint_str.into(), theme::medium_font(qsize(28.0)), theme::INK_2);
        let hint_w = hint.size().x;
        let hint_pos = Pos2::new(bottom.right() - hint_w, bottom.center().y - hint.size().y / 2.0 - 4.0);
        if show.panic_at.is_some_and(|t| now - t < PANIC_NOTE_SECS) {
            let note_avail = hint_pos.x - panic_rect.right() - 28.0;
            if note_avail >= 60.0 {
                let note = fitted(&p, "All notes off", qsize(28.0), 14.0, note_avail, theme::INK_2);
                p.galley(Pos2::new(panic_rect.right() + 16.0, panic_rect.center().y - note.size().y / 2.0), note, theme::INK_2);
            }
        } else {
            let error = show.error.as_ref().filter(|(at, _)| now - at < 3.0);
            let text = if let Some((_, message)) = error {
                message.as_str()
            } else if jumping {
                "↑ ↓ or number    Enter to play    Esc to cancel"
            } else if self.setlist.songs.is_empty() {
                match layout {
                    StageLayout::Rack => "R   Stage       C   Controls",
                    StageLayout::Controls => "R   Rack       C   Stage",
                    _ => "R   Rack       C   Controls",
                }
            } else if !chart_available {
                match layout {
                    StageLayout::Rack => "J   Jump       R   Stage       C   Controls",
                    StageLayout::Controls => "J   Jump       R   Rack       C   Stage",
                    _ => "J   Jump       R   Rack       C   Controls",
                }
            } else {
                match layout {
                    StageLayout::Split => "J   Jump       R   Rack       N   Musician       C   Controls",
                    StageLayout::Musician => "J   Jump       R   Rack       N   Split       C   Controls",
                    StageLayout::Controls => "J   Jump       R   Rack       N   Musician       C   Split",
                    StageLayout::Rack => "J   Jump       R   Split       N   Musician       C   Controls",
                }
            };
            let space = hint_pos.x - panic_rect.right() - 32.0;
            if space > 110.0 {
                let ink = if error.is_some() { theme::CABLE_AMBER } else { theme::CREAM_META };
                let compact = (space < 380.0).then(|| text.replace("       ", "   "));
                let text = compact.as_deref().unwrap_or(text);
                let g = fitted(&p, text, 21.0, 11.0, space, ink);
                let center = Pos2::new((panic_rect.right() + hint_pos.x) / 2.0, bottom.center().y);
                p.galley(center - g.size() * 0.5, g, ink);
            }
        }
        let track = Rect::from_min_size(Pos2::new(hint_pos.x, hint_pos.y + hint.size().y + 6.0), Vec2::new(hint_w, 4.0));
        p.galley(hint_pos, hint, theme::INK_2);
        p.rect_filled(track, 2.0, theme::METER_TRACK);
        if let Some(t) = show.esc_since {
            let held = ((now - t) / hold_secs).clamp(0.0, 1.0);
            p.rect_filled(Rect::from_min_size(track.min, Vec2::new(hint_w * held, 4.0)), 2.0, theme::CREAM);
        }
    }

    /// The Show mode tools' answer: whether it is open and what it shows.
    pub(super) fn show_mode_json(&self) -> serde_json::Value {
        let b = self.board();
        serde_json::json!({
            "show_mode": self.show_mode.is_some(),
            "jumps_enabled": self.show_mode.as_ref().is_some_and(|s| s.jumps_enabled),
            "stage_layout": self.stage_layout(),
            "song": b.song,
            "part": b.part,
            "next_part": b.next_part,
            "next_song": b.next,
            "tempo": b.tempo,
            "notes": b.song_idx.filter(|_| b.has_notes).map(|i| &self.setlist.songs[i].notes),
            "master_mute": self.master_mute,
            "beat_in_bar": self.stage_beat(),
            "live_rigs": b.rigs.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
            "sound_variants": self.setlist.current().map(|(s, _, _)| s.sound_variants.as_slice()).unwrap_or_default(),
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    mod rack;
    mod timed;
    mod sounds;
    use super::*;
    use crate::control::{name_bytes, Graph, NodeKind, PortRef};

    const SURGE: &str = "org.surge-synth-team.surge-xt";
    const WIDE: Vec2 = Vec2::new(1280.0, 800.0);
    const TALL: Vec2 = Vec2::new(781.0, 950.0);

    /// Piano and Organ, and three songs: a verse on the piano, a chorus on
    /// the organ, then two songs of one part each.
    pub(in crate::ui) fn gig() -> DemoApp {
        let synth = |name: &str| {
            let mut g = Graph::default();
            g.reserve(8, 8);
            let k = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
            let s = g.add_node(NodeKind::Clap { plugin_id: crate::control::ClapId::new(SURGE) }, name_bytes(name));
            let m = g.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
            g.connect_with_id(1, PortRef { node: k, port: 0 }, PortRef { node: s, port: 0 }, crate::control::PortKind::Midi);
            g.connect_with_id(2, PortRef { node: s, port: 0 }, PortRef { node: m, port: 0 }, crate::control::PortKind::Audio);
            g
        };
        let rigs = vec![
            crate::control::Rig::new("Piano", synth("PIANO"), None),
            crate::control::Rig::new("Organ", synth("ORGAN"), None),
        ];
        let mut app = DemoApp::new_with_sink(None);
        app.build_rack(&crate::control::merge_rigs(&rigs), &[]);
        app.session_rig_names = vec!["Piano".into(), "Organ".into()];
        if let Ok(mut s) = app.rig_snapshot.lock() {
            s.rigs = ["Piano", "Organ"].map(|name| crate::control::RigMeta { name: name.into(), midi_device: None }).to_vec();
        }
        for (name, bpm, parts) in [
            ("Moonlight Drive", 118, serde_json::json!([
                {"name": "Verse", "rigs": [{"rig": 0, "level": 0.9}]},
                {"name": "Chorus", "rigs": [{"rig": 1, "level": 0.7}]},
            ])),
            ("Riders on the Storm", 104, serde_json::json!([{"name": "Main", "rigs": [{"rig": 1}]}])),
            ("Light My Fire", 126, serde_json::json!([{"name": "Solo", "rigs": [{"rig": 0}, {"rig": 1}]}])),
        ] {
            let out = app.exec_tool("set_setlist_song", &serde_json::json!({"name": name, "bpm": bpm, "parts": parts.to_string()}));
            assert!(!out.starts_with("error"), "{out}");
        }
        app.select_setlist(0, 0).unwrap();
        app
    }

    fn texts_of(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect)> {
        fn walk(shape: &Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), t.visual_bounding_rect())),
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for cs in shapes {
            walk(&cs.shape, &mut out);
        }
        out
    }

    /// One real frame; returns the texts it painted.
    fn frame(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
        raw.focused = true;
        raw.events = events;
        eframe::App::raw_input_hook(app, ctx, &mut raw);
        let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
        out.textures_delta.clear(); // rule 11
        texts_of(&out.shapes)
    }

    /// Frames until the window has its size in points: the frame after the
    /// app sets its 1.6 scale is laid out at the old zoom.
    fn settle(app: &mut DemoApp, ctx: &egui::Context, size: Vec2) {
        for _ in 0..3 {
            frame(app, ctx, size, vec![]);
        }
    }

    fn key(key: Key, pressed: bool, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
    }

    fn tap(app: &mut DemoApp, ctx: &egui::Context, k: Key, m: Modifiers) {
        frame(app, ctx, WIDE, vec![egui::Event::ModifiersChanged(m), key(k, true, m)]);
        frame(app, ctx, WIDE, vec![key(k, false, m), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    }

    fn click(app: &mut DemoApp, ctx: &egui::Context, size: Vec2, pos: Pos2, button: egui::PointerButton) {
        let b = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
        frame(app, ctx, size, vec![egui::Event::PointerMoved(pos)]);
        frame(app, ctx, size, vec![b(true)]);
        frame(app, ctx, size, vec![b(false)]);
    }

    /// What the lock protects: the patch (graph, knobs, plugin states), the
    /// mix and the setlist, all saved in the session.
    fn protected(app: &mut DemoApp) -> String {
        format!("{:?}", app.capture_session("lock").unwrap())
    }

    fn song_order(app: &DemoApp) -> Vec<String> {
        app.setlist.songs.iter().map(|s| s.name.clone()).collect()
    }

    /// Done when #210: with Show mode open, no click or key other than its
    /// own changes the patch, the mix or the setlist order.
    #[test]
    fn show_mode_locks_every_key_and_click_out_of_the_patch_the_mix_and_the_setlist() {
        let mut app = gig();
        let ctx = egui::Context::default();
        app.stage_view = StageView::Setlist;
        settle(&mut app, &ctx, WIDE);
        app.exec_tool("set_show_mode", &serde_json::json!({"on": true}));
        frame(&mut app, &ctx, WIDE, vec![]);
        let (before, order, mix, active) = (protected(&mut app), song_order(&app), format!("{:?}", app.rig_mix), app.setlist.active);
        let (playing, tuner, bpm) = (app.playing, app.tuner_on, app.bpm);
        let screen = (app.stage_view, app.dock, app.nav_open, app.show_help);

        let own = |k: Key, m: Modifiers| {
            let plain_or_shift = m == Modifiers::NONE || m == Modifiers::SHIFT;
            match k {
                Key::PageUp | Key::PageDown | Key::ArrowLeft | Key::ArrowRight => plain_or_shift,
                Key::ArrowUp | Key::ArrowDown | Key::Space => m == Modifiers::NONE,
                Key::T => m == Modifiers::SHIFT || m == Modifiers::COMMAND,
                _ => false,
            }
        };
        let mods = [Modifiers::NONE, Modifiers::SHIFT, Modifiers::CTRL, Modifiers::ALT, Modifiers::CTRL | Modifiers::SHIFT, Modifiers::COMMAND];
        for &m in &mods {
            for &k in Key::ALL.iter().filter(|&&k| !own(k, m)) {
                tap(&mut app, &ctx, k, m);
            }
        }
        for ev in [
            egui::Event::Text("qwerty 1234".into()),
            egui::Event::Paste("{\"nodes\":[]}".into()),
            egui::Event::Copy,
            egui::Event::Cut,
            egui::Event::Zoom(1.5),
        ] {
            frame(&mut app, &ctx, WIDE, vec![ev]);
        }
        for y in (6..WIDE.y as i32).step_by(40) {
            for x in (6..WIDE.x as i32).step_by(40) {
                let pos = Pos2::new(x as f32, y as f32);
                click(&mut app, &ctx, WIDE, pos, egui::PointerButton::Primary);
                if x % 200 == 6 {
                    click(&mut app, &ctx, WIDE, pos, egui::PointerButton::Secondary);
                    let wheel = egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, -120.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: Modifiers::NONE,
                    };
                    frame(&mut app, &ctx, WIDE, vec![wheel]);
                }
            }
        }
        // Drags across the whole screen, as a stray hand on a trackpad.
        for (a, b) in [(Pos2::new(40.0, 120.0), Pos2::new(1200.0, 700.0)), (Pos2::new(1200.0, 100.0), Pos2::new(60.0, 760.0))] {
            let b_ev = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            frame(&mut app, &ctx, WIDE, vec![egui::Event::PointerMoved(a), b_ev(a, true)]);
            for i in 1..=20 {
                frame(&mut app, &ctx, WIDE, vec![egui::Event::PointerMoved(a + (b - a) * (i as f32 / 20.0))]);
            }
            frame(&mut app, &ctx, WIDE, vec![b_ev(b, false)]);
        }

        assert!(app.show_mode.is_some(), "only a held Esc leaves");
        assert_eq!(song_order(&app), order, "the setlist order");
        assert_eq!(format!("{:?}", app.rig_mix), mix, "the mix");
        assert_eq!(app.setlist.active, active, "no key but its own steps the part");
        assert_eq!(app.playing, playing, "no key other than Space toggles transport");
        assert_eq!(app.tuner_on, tuner, "no key other than Ctrl+T toggles tuner");
        assert!((app.bpm - bpm).abs() < 1e-6, "no key other than Shift+T changes tempo");
        // The click grid includes the song's Auto Balance button. Restore
        // just that stage preference before comparing the whole session.
        if !app.balance_on() { app.toggle_balance(); }
        assert!(protected(&mut app) == before, "the patch, mix and setlist are as they were");
        assert_eq!((app.stage_view, app.dock, app.nav_open, app.show_help), screen, "nothing opened behind the screen");

        // The same harness reaches the editing frame: F4 loads the
        // multi-rig demo there.
        app.set_show_mode(false);
        tap(&mut app, &ctx, Key::F4, Modifiers::NONE);
        assert!(protected(&mut app) != before, "the barrage would have been seen without Show mode");
    }

    #[test]
    fn show_mode_shows_the_song_the_part_the_next_song_tempo_levels_and_the_clock() {
        for size in [WIDE, TALL] {
            let mut app = gig();
            let ctx = egui::Context::default();
            app.set_show_mode(true);
            settle(&mut app, &ctx, size);
            let texts = frame(&mut app, &ctx, size, vec![]);
            let has = |want: &str| texts.iter().any(|(t, _)| t == want);
            for want in ["Moonlight Drive", "Verse", "Chorus", "Riders on the Storm", "118 BPM · 4/4", "Master", "Piano", "Panic", "Hold Esc to leave"] {
                assert!(has(want), "{size:?}: the screen shows {want}: {:?}", texts.iter().map(|t| &t.0).collect::<Vec<_>>());
            }
            assert!(!has("Organ"), "{size:?}: the organ does not play in the verse, so it has no meter");
            assert!(texts.iter().any(|(t, _)| t.len() == 5 && t.as_bytes()[2] == b':' && t.bytes().filter(u8::is_ascii_digit).count() == 4), "{size:?}: a clock");
            let window = Rect::from_min_size(Pos2::ZERO, size);
            // Tracked captions are one galley per letter: letters may touch
            // each other, never a word.
            let inked: Vec<&(String, Rect)> = texts.iter().filter(|(t, _)| !t.trim().is_empty()).collect();
            for (i, (a, ra)) in inked.iter().enumerate() {
                assert!(window.contains_rect(*ra), "{size:?}: '{a}' at {ra:?} leaves the window");
                for (b, rb) in &inked[i + 1..] {
                    let letters = a.chars().count() == 1 && b.chars().count() == 1;
                    assert!(letters || !ra.shrink(1.0).intersects(rb.shrink(1.0)), "{size:?}: '{a}' {ra:?} overlaps '{b}' {rb:?}");
                }
            }
        }
    }

    #[test]
    fn show_mode_narrow_bottom_bar_and_indicators_fit_without_overlap() {
        let size = Vec2::new(760.0, 520.0);
        let mut app = gig();
        let ctx = egui::Context::default();
        app.playing = true;
        app.player.playing = true;
        app.set_show_mode(true);
        settle(&mut app, &ctx, size);
        app.panic();
        if let Some(s) = &mut app.show_mode {
            s.esc_since = Some(app.ui_time - LEAVE_HOLD_SECS - 0.1);
        }
        let texts = frame(&mut app, &ctx, size, vec![]);
        let has = |want: &str| texts.iter().any(|(t, _)| t == want);
        for want in ["♫ TRACK", "CLICK", "Moonlight Drive", "Verse", "Chorus", "Riders on the Storm", "Master", "Panic", "All notes off", "Let go of Esc to leave"] {
            assert!(has(want), "narrow show mode shows {want}: {:?}", texts.iter().map(|t| &t.0).collect::<Vec<_>>());
        }
        let window = Rect::from_min_size(Pos2::ZERO, size);
        let inked: Vec<&(String, Rect)> = texts.iter().filter(|(t, _)| !t.trim().is_empty()).collect();
        for (i, (a, ra)) in inked.iter().enumerate() {
            assert!(window.contains_rect(*ra), "'{a}' at {ra:?} leaves the window");
            for (b, rb) in &inked[i + 1..] {
                let letters = a.chars().count() == 1 && b.chars().count() == 1;
                assert!(letters || !ra.shrink(1.0).intersects(rb.shrink(1.0)), "'{a}' {ra:?} overlaps '{b}' {rb:?}");
            }
        }
    }

    /// Rules 30 and 53: a rig whose level decays towards silence reads dark.
    #[test]
    fn a_silent_rig_reads_dark() {
        let mut app = gig();
        let ctx = egui::Context::default();
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        for u in &mut app.units {
            u.led = 0.0;
        }
        app.rig_levels = vec![1e-4, 0.0];
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, WIDE));
        let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
        out.textures_delta.clear();
        fn lit(shape: &Shape, n: &mut usize) {
            match shape {
                Shape::Rect(r) if r.rect.height() == 20.0 && [theme::CREAM, theme::ACCENT, theme::CLIP_RED].contains(&r.fill) => *n += 1,
                Shape::Vec(v) => v.iter().for_each(|s| lit(s, n)),
                _ => {}
            }
        }
        let mut n = 0;
        out.shapes.iter().for_each(|cs| lit(&cs.shape, &mut n));
        assert_eq!(n, 0, "no lit meter segment in silence");
    }

    #[test]
    fn page_keys_step_the_part_and_song_and_a_held_esc_leaves() {
        let mut app = gig();
        let ctx = egui::Context::default();
        app.stage_view = StageView::Setlist;
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        tap(&mut app, &ctx, Key::PageDown, Modifiers::NONE);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }));
        assert!(texts.iter().any(|(t, _)| t == "Chorus") && texts.iter().any(|(t, _)| t == "Organ"), "the chorus plays the organ");
        assert!(!texts.iter().any(|(t, _)| t == "Piano"), "the piano is out of the chorus");
        assert!((app.rig_mix[1].vol - 0.7).abs() < 1e-6, "the part's level is recalled");
        tap(&mut app, &ctx, Key::PageDown, Modifiers::SHIFT);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 1, part: 0 }), "Shift steps songs");
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t == "Light My Fire"), "and the next song follows");
        tap(&mut app, &ctx, Key::PageUp, Modifiers::NONE);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }));

        // 1/60 s a frame, with the OS repeating the held key: half the hold
        // does nothing; a full hold leaves when Esc is let go, and none of
        // its repeats reaches the editing frame.
        let frames = (LEAVE_HOLD_SECS * 60.0) as usize;
        let repeat = egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE };
        frame(&mut app, &ctx, WIDE, vec![key(Key::Escape, true, Modifiers::NONE)]);
        for _ in 0..frames / 2 {
            frame(&mut app, &ctx, WIDE, vec![repeat.clone()]);
        }
        frame(&mut app, &ctx, WIDE, vec![key(Key::Escape, false, Modifiers::NONE)]);
        assert!(app.show_mode.is_some(), "a short press does not leave");
        frame(&mut app, &ctx, WIDE, vec![key(Key::Escape, true, Modifiers::NONE)]);
        let mut texts = Vec::new();
        for _ in 0..frames * 2 {
            texts = frame(&mut app, &ctx, WIDE, vec![repeat.clone()]);
        }
        assert!(app.show_mode.is_some(), "still held: still on stage");
        assert!(texts.iter().any(|(t, _)| t == "Let go of Esc to leave"), "the screen says what leaves");
        frame(&mut app, &ctx, WIDE, vec![key(Key::Escape, false, Modifiers::NONE)]);
        assert!(app.show_mode.is_none(), "letting go after a full hold leaves");
        frame(&mut app, &ctx, WIDE, vec![]);
        assert_eq!(app.stage_view, StageView::Setlist, "back where Show mode was opened, not closed by the held Esc");
    }

    #[test]
    fn jump_previews_without_recall_and_commits_only_a_visible_song() {
        let mut app = gig();
        app.set_show_mode(true);
        let ctx = egui::Context::default();
        settle(&mut app, &ctx, WIDE);
        let initial = app.setlist.active;
        let before = protected(&mut app);
        for k in [Key::J, Key::ArrowDown, Key::ArrowUp, Key::ArrowRight, Key::PageDown, Key::Num9, Key::Enter] {
            tap(&mut app, &ctx, k, Modifiers::NONE);
            assert_eq!(app.setlist.active, initial);
        }
        assert_eq!(protected(&mut app), before);
        tap(&mut app, &ctx, Key::Backspace, Modifiers::NONE);
        tap(&mut app, &ctx, Key::Num3, Modifiers::NONE);
        assert!(frame(&mut app, &ctx, WIDE, vec![]).iter().any(|(t, _)| t == "Light My Fire"));
        tap(&mut app, &ctx, Key::Escape, Modifiers::NONE);
        assert!(app.show_mode.as_ref().unwrap().jump.is_none());
        assert_eq!(app.setlist.active, initial);
        tap(&mut app, &ctx, Key::J, Modifiers::NONE);
        tap(&mut app, &ctx, Key::Num3, Modifiers::NONE);
        tap(&mut app, &ctx, Key::Enter, Modifiers::NONE);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 2, part: 0 }));
        assert_eq!(app.bpm, 126.0);
        assert!(app.show_mode.as_ref().unwrap().jump.is_none());

        // A hardware step or remote selection wins over an open preview.
        tap(&mut app, &ctx, Key::J, Modifiers::NONE);
        app.select_setlist(0, 1).unwrap();
        tap(&mut app, &ctx, Key::Enter, Modifiers::NONE);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }));
        assert!(app.show_mode.as_ref().unwrap().jump.is_none());
    }

    #[test]
    fn beat_follows_engine_time_signature_and_count_in() {
        let mut app = gig();
        let clock = crate::clocksend::ClockPos::new();
        app.stage_clock = Some(clock.clone());
        app.time_sig = crate::transport::TimeSig::checked(6, 8).unwrap();
        app.playing = true;
        assert_eq!(app.stage_beat(), None);
        clock.publish_block(5.5, 120.0, true, false, 1);
        assert_eq!(app.stage_beat(), Some(6));
        clock.publish_block(6.0, 120.0, true, false, 2);
        assert_eq!(app.stage_beat(), Some(1));
        app.counting_in = true;
        app.count_in_beat = 8;
        assert_eq!(app.stage_beat(), Some(2));
        app.audio_backend_err = Some("device not found".into());
        assert!(app.board().indicators.iter().any(|(text, _)| *text == "NO AUDIO OUT"));
    }

    #[test]
    fn live_input_pedal_steps_once_per_press_in_rack_and_show() {
        use crate::setlist::SetlistPos;
        for show in [false, true] {
            for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
                let mut app = gig();
                let ctx = egui::Context::default();
                app.set_show_mode(show);
                settle(&mut app, &ctx, WIDE);
                let down = key(Key::PageDown, true, modifiers);
                frame(&mut app, &ctx, WIDE, vec![egui::Event::ModifiersChanged(modifiers), down]);
                let first = if modifiers.shift { SetlistPos { song: 1, part: 0 } } else { SetlistPos { song: 0, part: 1 } };
                assert_eq!(app.setlist.active, Some(first));
                // Releasing Shift before lifting the pedal must not step a part.
                for _ in 0..3 {
                    frame(&mut app, &ctx, WIDE, vec![egui::Event::ModifiersChanged(Modifiers::NONE),
                        key(Key::PageDown, true, Modifiers::NONE)]);
                    assert_eq!(app.setlist.active, Some(first), "show={show}, {modifiers:?}");
                }
                frame(&mut app, &ctx, WIDE, vec![key(Key::PageDown, false, Modifiers::NONE)]);
                tap(&mut app, &ctx, Key::PageDown, modifiers);
                assert_eq!(app.setlist.active, Some(SetlistPos { song: first.song + 1, part: 0 }));
            }
        }
    }

    #[test]
    fn live_input_show_entry_releases_a_laptop_note_and_allows_replay() {
        let mut app = gig();
        let ctx = egui::Context::default();
        settle(&mut app, &ctx, WIDE);
        frame(&mut app, &ctx, WIDE, vec![key(Key::A, true, Modifiers::NONE)]);
        let pitch = app.held_keys[0].1;
        tap(&mut app, &ctx, Key::F2, Modifiers::NONE);
        assert!(app.show_mode.is_some());
        assert!(app.held_keys.is_empty());
        assert_eq!(app.notes_down[pitch], 0);
        frame(&mut app, &ctx, WIDE, vec![key(Key::A, false, Modifiers::NONE)]);
        app.set_show_mode(false);
        frame(&mut app, &ctx, WIDE, vec![key(Key::A, true, Modifiers::NONE)]);
        assert_eq!(app.held_keys, vec![(Key::A, pitch)]);
    }

    #[test]
    fn held_navigation_and_space_do_not_repeat_on_stage() {
        let mut app = gig();
        app.set_show_mode(true);
        let ctx = egui::Context::default();
        settle(&mut app, &ctx, WIDE);
        for k in [Key::PageDown, Key::Space] {
            frame(&mut app, &ctx, WIDE, vec![key(k, true, Modifiers::NONE)]);
            for _ in 0..4 {
                frame(&mut app, &ctx, WIDE, vec![egui::Event::Key {
                    key: k, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE,
                }]);
            }
            frame(&mut app, &ctx, WIDE, vec![key(k, false, Modifiers::NONE)]);
        }
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }));
        assert!(app.playing);
    }

    #[test]
    fn musician_flows_to_a_second_column_and_controls_fit_at_minimum_size() {
        let ctx = egui::Context::default();
        let mut app = gig();
        app.setlist.songs[0].notes = (0..35).map(|i| format!("[C]Lyric {i}\n")).collect();
        app.setlist.songs[0].stage_layout = StageLayout::Musician;
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        let text = frame(&mut app, &ctx, WIDE, vec![]);
        let lyrics: Vec<_> = text.iter().filter(|(t, _)| t.contains("Lyric")).collect();
        assert!(lyrics.iter().any(|(_, r)| r.left() > WIDE.x * 0.5));
        for (i,(t,_)) in lyrics.iter().enumerate() {
            assert!(t.ends_with(&format!("Lyric {i}")), "{lyrics:?}");
        }
        tap(&mut app, &ctx, Key::C, Modifiers::NONE);
        for size in [Vec2::new(760.0,520.0), WIDE, TALL] {
            settle(&mut app,&ctx,size);
            let text = frame(&mut app,&ctx,size,vec![]);
            let window = Rect::from_min_size(Pos2::ZERO,size);
            for (s,r) in &text {
                assert!(window.contains_rect(*r),"{size:?} {s} {r:?}");
            }
            assert!(text.iter().any(|(s,_)|s=="PIANO"), "{text:?}");
        }
    }

    #[test]
    fn song_layout_survives_temporary_changes_and_controls_are_read_only() {
        let mut app = gig();
        app.setlist.songs[0].notes = "[Am]Play [G]now".into();
        app.setlist.songs[0].stage_layout = StageLayout::Musician;
        app.setlist.songs[1].stage_layout = StageLayout::Controls;
        let ctx = egui::Context::default();
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        let before = protected(&mut app);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t.contains("AmG\nPlay now")), "{texts:?}");
        tap(&mut app, &ctx, Key::R, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Rack);
        let rack_texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(!rack_texts.iter().any(|(t, _)| t.contains("Play now")));
        assert!(rack_texts.iter().any(|(t, _)| t == "SURGE XT"), "{rack_texts:?}");
        tap(&mut app, &ctx, Key::C, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Controls);
        click(&mut app, &ctx, WIDE, Pos2::new(340.0, 360.0), egui::PointerButton::Primary);
        assert_eq!(before, protected(&mut app));
        tap(&mut app, &ctx, Key::C, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Split);
        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Split);
        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Controls);
        tap(&mut app, &ctx, Key::ArrowLeft, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Musician);
    }

    #[test]
    fn chart_follows_named_parts_once_and_refreshes_in_place() {
        let mut app = gig();
        app.setlist.songs[0].notes = format!("{{c: Verse}}\n{}{{c: CHORUS}}\n[Am]Play now\n{}", "Verse line\n".repeat(60), "End\n".repeat(40));
        app.set_show_mode(true);
        app.master_mute = true;
        let ctx = egui::Context::default();
        settle(&mut app, &ctx, WIDE);
        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t.contains("Play now")));
        assert!(texts.iter().any(|(t, _)| t == "MASTER MUTED"));
        assert!(!texts.iter().any(|(t, _)| t == "Verse line"), "skip off-screen rows");
        let y = app.show_mode.as_ref().unwrap().notes_scroll_y;
        assert!(y > 500.0);
        tap(&mut app, &ctx, Key::ArrowUp, Modifiers::NONE);
        assert!(app.show_mode.as_ref().unwrap().notes_scroll_y < y);
        tap(&mut app, &ctx, Key::N, Modifiers::NONE);
        assert_eq!(app.stage_layout(), StageLayout::Musician);
        app.setlist.songs[0].notes = "[F]Revised".to_owned();
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t.contains("Revised")));
        assert_eq!(app.show_mode.as_ref().unwrap().notes_scroll_y, 0.0);
    }

    #[test]
    fn arrow_keys_step_the_part_and_song_in_show_mode() {
        let mut app = gig();
        app.setlist.songs[0].notes = (1..=40).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
        let ctx = egui::Context::default();
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);

        // Plain ArrowRight / ArrowLeft step parts across song boundaries.
        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }));
        assert!(texts.iter().any(|(t, _)| t == "Chorus") && texts.iter().any(|(t, _)| t == "Organ"), "ArrowRight steps to Chorus");
        assert!(!texts.iter().any(|(t, _)| t == "Piano"), "the piano is out of the chorus");
        assert!((app.rig_mix[1].vol - 0.7).abs() < 1e-6, "the part's level is recalled");

        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 1, part: 0 }), "ArrowRight crosses into next song");
        tap(&mut app, &ctx, Key::ArrowLeft, Modifiers::NONE);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }), "ArrowLeft crosses back into previous song's last part");

        // Up/Down scroll notes without changing active part.
        tap(&mut app, &ctx, Key::ArrowDown, Modifiers::NONE);
        assert!(app.show_mode.as_ref().is_some_and(|s| s.notes_scroll_y > 0.0), "ArrowDown scrolls notes");
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }), "ArrowDown does not step");

        // Shift+ArrowRight / Shift+ArrowLeft jump whole songs and reset scroll.
        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::SHIFT);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 1, part: 0 }), "Shift+ArrowRight jumps to next song");
        assert_eq!(app.show_mode.as_ref().map(|s| s.notes_scroll_y), Some(0.0), "song switch resets notes scroll");
        assert!(texts.iter().any(|(t, _)| t == "Light My Fire"), "next song preview updates");

        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::SHIFT);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 2, part: 0 }));
        tap(&mut app, &ctx, Key::ArrowLeft, Modifiers::SHIFT);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 1, part: 0 }));
        tap(&mut app, &ctx, Key::ArrowLeft, Modifiers::SHIFT);
        frame(&mut app, &ctx, WIDE, vec![]);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 0 }), "Shift+ArrowLeft jumps to song's first part");
        assert_eq!(app.show_mode.as_ref().map(|s| s.notes_scroll_y), Some(0.0), "returning to song 0 starts at top");

        // Extra modifiers on arrows never step.
        for m in [Modifiers::CTRL, Modifiers::ALT, Modifiers::COMMAND, Modifiers::CTRL | Modifiers::SHIFT, Modifiers::ALT | Modifiers::SHIFT] {
            tap(&mut app, &ctx, Key::ArrowRight, m);
            tap(&mut app, &ctx, Key::ArrowLeft, m);
        }
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 0 }), "modified arrows stay locked");

        // Starting from an inactive setlist shows the arrow hint and starts on ArrowRight.
        app.step_setlist("clear").unwrap();
        assert_eq!(app.board().caption, "Setlist not started · → or PageDown starts");
        tap(&mut app, &ctx, Key::ArrowRight, Modifiers::NONE);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 0 }));
    }

    #[test]
    fn stage_keyboard_controls_space_tap_tempo_and_tuner_work_in_show_mode() {
        let mut app = gig();
        let ctx = egui::Context::default();
        let (tx, mut drain) = crate::control::command_bus();
        app.bus = Some(Arc::new(Mutex::new(tx)));
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        drain.drain(|_| {});

        // Space toggles master transport (CLICK indicator) and emits TransportPlay / TransportStop.
        assert!(!app.playing);
        tap(&mut app, &ctx, Key::Space, Modifiers::NONE);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        let mut cmds = Vec::new();
        drain.drain(|c| cmds.push(c));
        assert!(app.playing, "Space starts transport in Show mode");
        assert!(texts.iter().any(|(t, _)| t == "CLICK"), "Show mode displays CLICK indicator");
        assert!(cmds.iter().any(|c| matches!(c, Command::TransportPlay)), "{cmds:?}");

        tap(&mut app, &ctx, Key::Space, Modifiers::NONE);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        cmds.clear();
        drain.drain(|c| cmds.push(c));
        assert!(!app.playing, "Space stops transport in Show mode");
        assert!(!texts.iter().any(|(t, _)| t == "CLICK"), "CLICK indicator disappears on stop");
        assert!(cmds.iter().any(|c| matches!(c, Command::TransportStop)), "{cmds:?}");

        // Modified Space stays locked.
        for m in [Modifiers::SHIFT, Modifiers::ALT, Modifiers::CTRL] {
            tap(&mut app, &ctx, Key::Space, m);
        }
        assert!(!app.playing, "modified Space does not toggle transport");

        // Shift+T taps tempo without wall-clock races (rule 184).
        app.bpm = 90.0;
        app.tap_tempo.reset();
        let first_tap = app.tap_origin.elapsed().as_secs_f64() - 0.5;
        assert_eq!(app.tap_tempo.tap(first_tap), None);
        drain.drain(|_| {});
        tap(&mut app, &ctx, Key::T, Modifiers::SHIFT);
        cmds.clear();
        drain.drain(|c| cmds.push(c));
        assert!(app.tap_flash_t > 0.0, "Shift+T flashes tap tempo");
        assert!((110.0..=125.0).contains(&app.bpm), "Shift+T updates BPM from interval (~120 BPM), got {}", app.bpm);
        assert!(cmds.iter().any(|c| matches!(c, Command::SetBpm { bpm } if (110.0..=125.0).contains(bpm))), "{cmds:?}");

        // Ctrl+T toggles the tuner overlay, and a short Esc closes it without leaving Show mode.
        assert!(!app.tuner_on);
        tap(&mut app, &ctx, Key::T, Modifiers::COMMAND);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(app.tuner_on, "Ctrl+T opens tuner in Show mode");
        assert!(texts.iter().any(|(t, _)| t == "click to close"), "tuner overlay renders in Show mode");

        tap(&mut app, &ctx, Key::Escape, Modifiers::NONE);
        assert!(!app.tuner_on, "short Esc closes tuner in Show mode");
        assert!(app.show_mode.is_some(), "short Esc stays in Show mode");

        tap(&mut app, &ctx, Key::T, Modifiers::COMMAND);
        assert!(app.tuner_on, "Ctrl+T opens tuner again");
        tap(&mut app, &ctx, Key::T, Modifiers::COMMAND);
        assert!(!app.tuner_on, "Ctrl+T closes tuner");

        // Plain T, Ctrl+Shift+T, and Alt+T variants stay locked.
        let prev_bpm = app.bpm;
        for m in [Modifiers::NONE, Modifiers::COMMAND | Modifiers::SHIFT, Modifiers::ALT | Modifiers::SHIFT, Modifiers::ALT | Modifiers::COMMAND] {
            tap(&mut app, &ctx, Key::T, m);
        }
        assert!(!app.tuner_on, "plain/Shift/Alt T variants do not open tuner");
        assert!((app.bpm - prev_bpm).abs() < 1e-6, "non-Shift+T variants do not tap tempo");
    }

    #[test]
    fn panic_sends_all_notes_off_and_says_so() {
        let mut app = gig();
        let ctx = egui::Context::default();
        let (tx, mut drain) = crate::control::command_bus();
        app.bus = Some(Arc::new(Mutex::new(tx)));
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        app.notes_down[60] = 1;
        drain.drain(|_| {});
        let panic = app.show_mode.as_ref().and_then(|s| s.panic_rect).expect("Panic is on screen");
        click(&mut app, &ctx, WIDE, panic.center(), egui::PointerButton::Primary);
        let mut sent = Vec::new();
        drain.drain(|c| sent.push(c));
        assert!(sent.iter().any(|c| matches!(c, Command::Panic)), "{sent:?}");
        assert_eq!(app.notes_down[60], 0, "the key goes dark");
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert!(texts.iter().any(|(t, _)| t == "All notes off"));

        let v: serde_json::Value = serde_json::from_str(&app.exec_tool("panic", &serde_json::json!({}))).unwrap();
        assert_eq!(v["panic"], true);
        drain.drain(|c| sent.push(c));
        assert_eq!(sent.iter().filter(|c| matches!(c, Command::Panic)).count(), 2, "the agent's panic too");
    }

    /// A foot switch (hardware MIDI) still steps the part: the lock is for
    /// the screen. The CC reaches the engine and the app, as `hw_direct` and
    /// the MIDI thread deliver it.
    #[test]
    fn a_foot_switch_steps_the_part_under_show_mode_and_the_screen_follows() {
        let mut app = gig();
        let ctx = egui::Context::default();
        let (tx, drain) = crate::control::command_bus();
        let mut engine = crate::engine::GraphEngine::new(app.base_graph.clone(), drain, 48000.0, vec![]);
        let pub_ = Arc::new(Mutex::new(crate::engine::GraphPub::default()));
        engine.set_graph_pub(pub_.clone());
        let bus = Arc::new(Mutex::new(tx));
        app.bus = Some(bus.clone());
        app.graph_pub = Some(pub_);
        app.exec_tool("set_show_control", &serde_json::json!({"action": "next_part", "cc": 80}));
        app.select_setlist(0, 0).unwrap();
        app.set_show_mode(true);
        let mut buf = vec![0.0f32; 64 * 2];
        frame(&mut app, &ctx, WIDE, vec![]);
        engine.render(&mut buf, 2);
        for value in [127, 0] {
            let (source, channel, cc) = (SourceId::Hardware(0), 0, 80);
            assert!(bus.lock().unwrap().send(Command::Cc { source, channel, cc, value }));
            app.hw_cc_queue.lock().unwrap().push_back((source, channel, cc, value));
            engine.render(&mut buf, 2);
            frame(&mut app, &ctx, WIDE, vec![]);
        }
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        assert_eq!(app.setlist.active, Some(crate::setlist::SetlistPos { song: 0, part: 1 }), "one press, one step");
        assert!(texts.iter().any(|(t, _)| t == "Chorus"), "the screen shows the part the pedal stepped to");
    }

    #[test]
    fn the_show_tools_are_in_every_table() {
        for name in ["manage_setlist", "play_notes"] {
            assert!(UI_BRIDGE_TOOLS.contains(&name), "UI_BRIDGE_TOOLS miss {name}");
            assert!(include_str!("../mcp.rs").contains(&format!("#[tool(name = \"{name}\"")), "MCP misses {name}");
        }
        assert!(tool_action_changes_only_system("manage_setlist", &serde_json::json!({"action": "set_show_mode"})));
        assert!(tool_action_changes_only_system("play_notes", &serde_json::json!({"action": "panic"})));
        let mut app = gig();
        let v: serde_json::Value = serde_json::from_str(&app.exec_tool("manage_setlist", &serde_json::json!({"action": "set_show_mode", "on": true}))).unwrap();
        assert_eq!((v["show_mode"].as_bool(), v["song"].as_str(), v["part"].as_str(), v["next_song"].as_str()), (Some(true), Some("Moonlight Drive"), Some("Verse"), Some("Riders on the Storm")), "{v}");
        let v: serde_json::Value = serde_json::from_str(&app.exec_tool("set_show_mode", &serde_json::json!({"on": false}))).unwrap();
        assert_eq!(v["show_mode"], false);
        assert!(app.exec_tool("set_show_mode", &serde_json::json!({})).starts_with("error"));
    }

    #[test]
    fn show_mode_renders_song_notes_and_chordpro_without_overlap() {
        for size in [WIDE, TALL] {
            let mut app = gig();
            app.setlist.songs[0].notes = "{c: Verse 1}\n[Am]Let's swim to the [G]moon\n{c: Chorus}\n[F]Tonight we [E7]drive".into();
            let ctx = egui::Context::default();
            app.set_show_mode(true);
            settle(&mut app, &ctx, size);
            let texts = frame(&mut app, &ctx, size, vec![]);
            let has_substr = |want: &str| texts.iter().any(|(t, _)| t.contains(want));
            assert!(!has_substr("[Am]") && !has_substr("[G]"));
            for want in ["Moonlight Drive", "Verse", "Riders on the Storm", "Panic", "Verse 1", "Am", "swim to the", "G", "Chorus"] {
                assert!(has_substr(want), "{size:?}: show mode with notes should show {want:?}, got {:?}", texts.iter().map(|t| &t.0).collect::<Vec<_>>());
            }
            let window = Rect::from_min_size(Pos2::ZERO, size);
            let inked: Vec<&(String, Rect)> = texts.iter().filter(|(t, _)| !t.trim().is_empty()).collect();
            for (i, (a, ra)) in inked.iter().enumerate() {
                assert!(window.contains_rect(*ra), "{size:?}: '{a}' at {ra:?} leaves the window");
                for (b, rb) in &inked[i + 1..] {
                    let letters = a.chars().count() == 1 && b.chars().count() == 1;
                    assert!(letters || !ra.shrink(1.0).intersects(rb.shrink(1.0)), "{size:?}: '{a}' {ra:?} overlaps '{b}' {rb:?}");
                }
            }
            assert_eq!(app.show_mode_json()["notes"].as_str(), Some(app.setlist.songs[0].notes.as_str()));
        }
    }

    #[test]
    #[ignore = "writes PNGs: KABELSALAT_SHOTS=<dir> cargo test --bin kabelsalat show_mode_shots -- --ignored"]
    fn show_mode_shots() {
        let dir = std::path::PathBuf::from(std::env::var("KABELSALAT_SHOTS").expect("KABELSALAT_SHOTS=<dir>"));
        std::fs::create_dir_all(&dir).unwrap();
        for size in [WIDE, TALL] {
            // Rule 148: a fresh app per image.
            let mut app = gig();
            app.select_setlist(0, 1).unwrap();
            app.set_show_mode(true);
            // The organ plays the chorus at about −10 dBFS on the master.
            app.out_level = Some(Arc::new(std::sync::atomic::AtomicU32::new(0.32f32.to_bits())));
            let path = dir.join(format!("show-mode-{}x{}.png", size.x, size.y));
            super::super::offline_shots::shot_with(&mut app, size, &path, |a, _| {
                a.rig_levels = vec![0.0, 0.85];
                Vec::new()
            });
        }
    }

    #[test]
    fn show_mode_config_customizes_hold_time_clock_notes_and_rig_meters() {
        let ctx = egui::Context::default();
        // 1. Custom hold time: 0.5 s leaves after ~0.55 s, while 2.0 s stays open at ~1.2 s.
        let repeat = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: Modifiers::NONE,
        };
        for (hold_secs, elapsed, should_leave) in [(0.5_f32, 0.55_f64, true), (2.0_f32, 1.2_f64, false)] {
            let mut app = gig();
            app.show_mode_cfg.leave_hold_secs = hold_secs;
            app.set_show_mode(true);
            settle(&mut app, &ctx, WIDE);
            frame(&mut app, &ctx, WIDE, vec![key(Key::Escape, true, Modifiers::NONE)]);
            let frames = (elapsed * 60.0).round() as usize;
            for _ in 0..frames {
                frame(&mut app, &ctx, WIDE, vec![repeat.clone()]);
            }
            frame(&mut app, &ctx, WIDE, vec![key(Key::Escape, false, Modifiers::NONE)]);
            assert_eq!(app.show_mode.is_none(), should_leave, "hold={hold_secs} elapsed={elapsed}");
        }

        // 2. 12-hour clock, hidden song notes, and hidden rig meters.
        let mut app = gig();
        app.setlist.songs[0].notes = "{c: Bridge}\n[G]Wait for cue".into();
        app.show_mode_cfg.clock_24h = false;
        app.show_mode_cfg.show_notes = false;
        app.show_mode_cfg.show_rig_meters = false;
        app.set_show_mode(true);
        settle(&mut app, &ctx, WIDE);
        let texts = frame(&mut app, &ctx, WIDE, vec![]);
        let joined: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
        assert!(joined.iter().any(|t| *t == "Master"), "Master meter stays visible: {joined:?}");
        assert!(!joined.iter().any(|t| *t == "Organ" || *t == "Piano"), "per-rig meters hidden: {joined:?}");
        assert!(!joined.iter().any(|t| t.contains("Bridge") || t.contains("Wait for cue")), "song notes hidden: {joined:?}");
        assert!(joined.iter().any(|t| t.ends_with(" AM") || t.ends_with(" PM")), "12h clock formats AM/PM: {joined:?}");
    }
}

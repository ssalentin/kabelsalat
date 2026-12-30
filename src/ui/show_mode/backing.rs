//! Performance controls for the one file player. Scope chart gestures to the
//! active song and decoded file. None of this state belongs to a session.
use super::*;
use crate::{control::PlayerAction, engine::PlayerPub};

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) enum Pick {
    #[default]
    Idle,
    A,
    B {
        first: usize,
    },
}

impl ShowMode {
    pub(super) fn cancel_pick(&mut self) {
        if self.pick != Pick::Idle && self.pick_was_following {
            self.chart.resume_follow();
        }
        self.pick = Pick::Idle;
    }
}

impl DemoApp {
    pub(in crate::ui) fn send_player(&self, command: Command) -> Result<(), String> {
        let bus = self.bus.as_ref().ok_or("File player unavailable.")?;
        if !bus.lock().unwrap_or_else(|e| e.into_inner()).send(command) {
            return Err("Player busy. Try again.".into());
        }
        Ok(())
    }

    pub(in crate::ui) fn player_action(
        &self,
        file: u64,
        action: PlayerAction,
    ) -> Result<(), String> {
        if !self.player.loaded
            || file == 0
            || self.player.file != file
            || self
                .player_request
                .as_ref()
                .is_some_and(|(requested, _)| *requested != file)
        {
            return Err("The backing track changed or is still loading.".into());
        }
        if let PlayerAction::SetLoop { start, end } = action {
            if !crate::player::loop_fits(
                start,
                end,
                self.player.duration,
                f64::from(self.player.source_sample_rate),
            ) {
                return Err("Choose A before B inside the track.".into());
            }
        }
        self.send_player(Command::PlayerTransport { file, action })
    }

    /// Keep a permission across part and layout changes, never across songs,
    /// decoder requests, a new performance or a restored session.
    pub(in crate::ui) fn sync_show_backing(&mut self) {
        let key = self
            .song_player()
            .zip(self.setlist.active)
            .map(|(p, pos)| (pos.song, p.file));
        let Some(show) = &mut self.show_mode else {
            return;
        };
        if show.file_song == key {
            return;
        }
        let previous = show.file_song;
        let enabled = std::mem::take(&mut show.jumps_enabled);
        show.file_song = key;
        show.pick = Pick::Idle;
        if let Some((_, file)) = previous.filter(|_| enabled) {
            let _ = self.player_action(file, PlayerAction::SetJumps { enabled: false });
        }
    }

    pub(in crate::ui) fn set_show_jumps(
        &mut self,
        song: usize,
        file: u64,
        enabled: bool,
    ) -> Result<(), String> {
        self.sync_show_backing();
        if self.show_mode.as_ref().and_then(|s| s.file_song) != Some((song, file)) {
            return Err("Open Show mode with the requested song and backing first.".into());
        }
        self.player_action(file, PlayerAction::SetJumps { enabled })?;
        if let Some(show) = &mut self.show_mode {
            show.jumps_enabled = enabled;
            show.cancel_pick();
        }
        Ok(())
    }

    /// Only pointer gestures enter A/B selection. An explicit controller
    /// request cannot accidentally become the second half of a local loop.
    pub(super) fn chart_gesture(
        &mut self,
        song: usize,
        file: u64,
        index: usize,
    ) -> Result<(), String> {
        self.sync_show_backing();
        let show = self
            .show_mode
            .as_ref()
            .filter(|s| s.file_song == Some((song, file)))
            .ok_or("The active song changed.")?;
        match show.pick {
            Pick::Idle => self.seek_chord(song, file, index).map(|_| ()),
            Pick::A => {
                if index >= self.setlist.songs[song].chart_timing.len() {
                    return Err("The chart changed.".into());
                }
                let show = self.show_mode.as_mut().unwrap();
                show.pick = Pick::B { first: index };
                show.chart.manual_scroll();
                Ok(())
            }
            Pick::B { first } => {
                let score = &self.setlist.songs[song].chart_timing;
                let end = score.get(index).ok_or("The chart changed.")?.seconds;
                self.finish_loop(song, file, first, end)
            }
        }
    }

    fn finish_loop(
        &mut self,
        song: usize,
        file: u64,
        first: usize,
        end: f64,
    ) -> Result<(), String> {
        let start = self
            .setlist
            .songs
            .get(song)
            .and_then(|s| s.chart_timing.get(first))
            .ok_or("The chart changed.")?
            .seconds;
        self.player_action(file, PlayerAction::SetLoop { start, end })?;
        if let Some(show) = &mut self.show_mode {
            show.pick = Pick::Idle;
            show.error = None;
            show.chart.resume_follow();
        }
        Ok(())
    }

    pub(super) fn backing_bar(&mut self, ui: &mut egui::Ui, hero: &mut Rect, timed: bool) {
        let preparing = self.practice_pending();
        let song = self
            .setlist
            .current()
            .and_then(|(s, _, _)| s.backing.as_deref());
        let request = self.player_request.as_ref();
        if song.is_none() && request.is_none() && !self.player.loaded {
            return;
        }
        let player = self.player;
        let current =
            player.loaded && player.file != 0 && request.is_none_or(|(id, _)| *id == player.file);
        let path = request
            .map(|(_, path)| path.as_str())
            .or(song)
            .unwrap_or("Backing");
        let filename = std::path::Path::new(path)
            .file_name()
            .and_then(|p| p.to_str())
            .unwrap_or("Backing");
        let narrow = hero.width() < 675.0;
        let compact = hero.width() < 1010.0 || hero.height() < 330.0;
        let row_h: f32 = if narrow {
            86.0
        } else if compact {
            50.0
        } else {
            64.0
        };
        let row_h = row_h.min((hero.height() - 55.0).max(0.0));
        if row_h < 32.0 {
            return;
        }
        let row = hero.with_max_y(hero.top() + row_h);
        hero.min.y = row.bottom() + if compact { 7.0 } else { 10.0 };
        let p = ui.painter().clone();
        p.rect_filled(row, 12.0, theme::DARK_PANEL);
        p.rect_stroke(
            row,
            12.0,
            Stroke::new(1.0, theme::HAIRLINE),
            egui::StrokeKind::Inside,
        );
        let inner = row.shrink2(Vec2::new(
            if compact { 7.0 } else { 12.0 },
            if compact { 6.0 } else { 9.0 },
        ));
        if !current {
            let failed = request
                .is_some_and(|(id, _)| self.player_ctrl.as_ref().is_some_and(|pc| pc.failed(*id)));
            let state = if failed {
                "Cannot open audio"
            } else if request.is_none() {
                "Backing unavailable"
            } else {
                "Loading backing…"
            };
            let text = format!("{state}    ·    {filename}");
            let color = if failed {
                theme::CABLE_AMBER
            } else {
                theme::INK_2
            };
            let g = fitted(
                &p,
                &text,
                18.0,
                12.0,
                (inner.width() - 108.0).max(50.0),
                color,
            );
            p.galley(
                inner.left_center() + Vec2::new(8.0, -g.size().y * 0.5),
                g,
                color,
            );
            if failed
                && button(
                    ui,
                    inner.with_min_x(inner.right() - 84.0),
                    "retry",
                    "Retry",
                    State::Primary,
                    "Reload the track without starting playback",
                )
            {
                if let (Some((_, path)), Some(pc)) = (request, self.player_ctrl.as_ref()) {
                    self.player_request = Some((pc.prepare(path), path.clone()));
                }
            }
            return;
        }
        let (top, lower) = if narrow {
            (
                inner.with_max_y(inner.center().y - 2.0),
                inner.with_min_y(inner.center().y + 2.0),
            )
        } else {
            (inner, inner)
        };
        let gap = if compact { 5.0 } else { 8.0 };
        let width = if narrow {
            (inner.width() / 5.85).clamp(40.0, 72.0)
        } else if compact {
            60.0
        } else {
            83.0
        };
        let mut left = top.left();
        let mut take = |width: f32| {
            let rect = top.with_min_x(left).with_max_x(left + width);
            left += width + gap;
            rect
        };
        let mut command = None;
        let playing = player.playing || player.pending;
        let play_label = if playing {
            "Pause"
        } else if player.paused {
            "Resume"
        } else {
            "Play"
        };
        if button(
            ui,
            take(width),
            "play",
            play_label,
            State::Primary,
            "Play or pause here. Space starts or stops the backing.",
        ) {
            command = Some(if playing {
                PlayerAction::Pause
            } else {
                PlayerAction::Play
            });
        }
        if button(
            ui,
            take(width * 0.75),
            "stop",
            "Stop",
            State::Normal,
            "Stop at the beginning of the track or A/B range",
        ) {
            command = Some(PlayerAction::Stop);
        }
        if button(
            ui,
            take(width),
            "restart",
            "Restart",
            State::Normal,
            "Play again from the beginning or A",
        ) {
            command = Some(PlayerAction::Restart);
        }
        let edited = player.practice != Default::default();
        let rehearsal = if preparing {
            "Preparing…".to_string()
        } else if edited {
            format!("{}%  {:+}", player.practice.speed_percent, player.practice.semitones)
        } else {
            "Practice".to_string()
        };
        let open_practice = button(ui, take(width * 1.12), "practice", &rehearsal, State::toggle(edited),
            "Practice at a different speed or key (P). The original recording stays unchanged.");
        let mut right = lower.right();
        let mut from_right = |width: f32| {
            let rect = lower.with_min_x(right - width).with_max_x(right);
            right -= width + gap;
            rect
        };
        let show = self.show_mode.as_ref().unwrap();
        let jumps = show.jumps_enabled;
        let pick = show.pick;
        let key = show.file_song;
        let mut toggle_jumps = false;
        let mut to_end = None;
        let mut picking = None;
        if let (Pick::B { first }, Some((song, file))) = (pick, key) {
            if button(
                ui,
                from_right(width * 1.15),
                "end",
                "B at end",
                State::Normal,
                "Repeat from A to the end of the recording, including the final rest.",
            ) {
                to_end = Some((song, file, first));
            }
        } else if timed {
            let label = if jumps { "Jumps on" } else { "Jumps off" };
            toggle_jumps = button(
                ui,
                from_right(width * 1.15),
                "jumps",
                label,
                State::toggle(jumps),
                "Allow direct chord and bar jumps for this song. A song change locks them again.",
            );
        }
        if timed || player.ab.is_some() {
            let label = match pick {
                Pick::A => "Pick A",
                Pick::B { .. } => "Pick B",
                Pick::Idle if player.ab.is_some() => "A/B on",
                Pick::Idle => "A/B loop",
            };
            let lit = player.ab.is_some() || pick != Pick::Idle;
            if button(ui, from_right(width * 1.05), "ab", label, State::toggle(lit),
                "Choose A, then the first chord or bar after the repeat. Click again to cancel or release the loop.") {
                if player.ab.is_some() {
                    command = Some(PlayerAction::ClearLoop);
                } else {
                    picking = Some(if pick == Pick::Idle { Pick::A } else { Pick::Idle });
                }
            }
        }
        let loop_clicked = button(
            ui,
            from_right(width * 1.05),
            "loop",
            "File loop",
            State::toggle(player.loop_on),
            "Repeat the entire file. A/B temporarily takes precedence.",
        );
        let volume_width = if narrow {
            (right - lower.left()).clamp(0.0, 200.0)
        } else if compact {
            92.0
        } else {
            158.0
        };
        let vol = lower.with_min_x(right - volume_width).with_max_x(right);
        right -= volume_width + gap;
        let gain = volume(ui, vol, player.gain);
        let clock_right = if narrow { top.right() } else { right };
        let clock = top.with_min_x(left + gap).with_max_x(clock_right - gap);
        paint_position(&p, clock, filename, player, compact);

        if open_practice { self.open_practice(); }
        let result = if let Some(action) = command {
            self.player_action(player.file, action)
        } else if let Some((song, file, first)) = to_end {
            self.finish_loop(song, file, first, player.duration)
        } else if let Some(pick) = picking {
            let show = self.show_mode.as_mut().unwrap();
            if pick == Pick::A {
                show.pick_was_following = !show.chart.detached;
                show.pick = pick;
                show.chart.manual_scroll();
            } else {
                show.cancel_pick();
            }
            Ok(())
        } else if let Some((song, file)) = key.filter(|_| toggle_jumps) {
            self.set_show_jumps(song, file, !jumps)
        } else if loop_clicked {
            self.send_player(Command::SetPlayerCfg {
                loop_on: Some(!player.loop_on),
                sync: None,
                beats: None,
                offset: None,
                bpm: None,
            })
        } else if let Some(gain) = gain {
            let result = self.send_player(Command::SetPlayer { gain });
            if result.is_ok() && self.song_player().is_some() {
                if let Some(pos) = self.setlist.active {
                    self.setlist.songs[pos.song].backing_gain = Some(gain);
                }
            }
            result
        } else {
            Ok(())
        };
        if let Err(message) = result {
            self.show_error(message);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Normal,
    Primary,
    Selected,
}

impl State {
    fn toggle(on: bool) -> Self {
        if on {
            Self::Selected
        } else {
            Self::Normal
        }
    }
}

/// Fixed hit targets keep Stop under the same finger when Play becomes Pause.
fn button(ui: &mut egui::Ui, rect: Rect, key: &str, text: &str, state: State, help: &str) -> bool {
    if !rect.is_positive() {
        return false;
    }
    let response = ui
        .interact(
            rect,
            ui.scope_id().with(("show_player", key)),
            egui::Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(help);
    accessibility::button(&response, help);
    let p = ui.painter();
    let (fill, ink) = match state {
        State::Primary => (
            if response.hovered() {
                theme::CHIP_ON
            } else {
                theme::CREAM
            },
            theme::PAPER_SINK,
        ),
        State::Selected => (theme::DARK_PANEL_HI, theme::CABLE_AMBER),
        _ => (
            if response.hovered() {
                theme::HAIRLINE
            } else {
                theme::DARK_PANEL_HI
            },
            theme::CREAM,
        ),
    };
    p.rect_filled(rect, 5.0, fill);
    if state != State::Primary {
        let line = if state == State::Selected {
            Stroke::new(1.8, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::CONTROL_EDGE)
        };
        p.rect_stroke(rect, 5.0, line, egui::StrokeKind::Inside);
    }
    let g = fitted(
        p,
        text,
        (rect.height() * 0.46).min(18.0),
        11.0,
        rect.width() - 8.0,
        ink,
    );
    p.galley(rect.center() - g.size() * 0.5, g, ink);
    response.clicked()
}

fn volume(ui: &mut egui::Ui, rect: Rect, value: f32) -> Option<f32> {
    if rect.width() < 40.0 || rect.height() < 14.0 {
        return None;
    }
    let r = rect.shrink2(Vec2::new(8.0, 2.0));
    let response = ui
        .interact(
            rect,
            ui.scope_id().with("show_backing_volume"),
            egui::Sense::click_and_drag(),
        )
        .on_hover_cursor(CursorIcon::ResizeHorizontal)
        .on_hover_text("Backing volume only");
    let new = response
        .interact_pointer_pos()
        .filter(|_| response.clicked() || response.dragged())
        .map(|pos| ((pos.x - r.left()) / r.width()).clamp(0.0, 1.0))
        .or_else(|| accessibility::adjust(&response, "Backing volume", value, 0.0, 1.0, 0.01));
    let gain = new.unwrap_or(value);
    let p = ui.painter();
    let label = format!("Vol  {:.0}%", gain * 100.0);
    let g = fitted(p, &label, 15.0, 10.0, r.width(), theme::CREAM_META);
    p.galley(r.left_top(), g, theme::CREAM_META);
    let track = r.with_min_y(r.bottom() - 9.0).with_max_y(r.bottom() - 5.0);
    let end = track.left() + track.width() * gain;
    p.rect_filled(track, 2.0, theme::CONTROL_EDGE);
    p.rect_filled(track.with_max_x(end), 2.0, theme::CREAM_MID);
    p.circle_filled(Pos2::new(end, track.center().y), 5.5, theme::CREAM);
    new
}

fn paint_position(p: &egui::Painter, rect: Rect, name: &str, player: PlayerPub, compact: bool) {
    if rect.width() < 40.0 {
        return;
    }
    let text = format!(
        "{} / {}",
        timeline::clock(player.pos),
        timeline::clock(player.duration)
    );
    let time = fitted(
        p,
        &text,
        if compact { 16.0 } else { 19.0 },
        11.0,
        rect.width(),
        theme::CREAM,
    );
    let end = rect.right() - time.size().x;
    p.galley(Pos2::new(end, rect.top()), time, theme::CREAM);
    if end - rect.left() > 55.0 {
        let title = if let Some((a, b)) = player.ab {
            let cue = |s: f64| {
                let ms = (s * 1000.0).round() as u64;
                format!("{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
            };
            if end - rect.left() > 162.0 {
                format!("A/B    {} – {}", cue(a), cue(b))
            } else if end - rect.left() > 90.0 {
                format!("A/B  {:.3} s", b - a)
            } else {
                format!("{:.2} s", b - a)
            }
        } else if end - rect.left() > 150.0 {
            format!("Backing    ·    {name}")
        } else {
            "Backing".to_owned()
        };
        let g = fitted(
            p,
            &title,
            if compact { 15.0 } else { 18.0 },
            12.0,
            end - rect.left() - 12.0,
            theme::INK_2,
        );
        if g.elided && player.ab.is_some() {
            // A partial time like “1:2…” is ambiguous at a glance.
            let g = fitted(p, "A/B", 15.0, 12.0, end - rect.left() - 12.0, theme::INK_2);
            p.galley(rect.left_top(), g, theme::INK_2);
        } else {
            p.galley(rect.left_top(), g, theme::INK_2);
        }
    }
    let track = rect
        .with_min_y(rect.bottom() - 11.0)
        .with_max_y(rect.bottom() - 6.0);
    let point = |s: f64| {
        track.left() + track.width() * (s / player.duration.max(0.001)).clamp(0.0, 1.0) as f32
    };
    p.rect_filled(track, 2.0, theme::CONTROL_EDGE);
    p.rect_filled(track.with_max_x(point(player.pos)), 2.0, theme::LIVE_TEAL);
    if let Some((a, b)) = player.ab {
        let range = track.with_min_x(point(a)).with_max_x(point(b));
        p.rect_filled(range, 1.0, theme::CABLE_AMBER);
        for x in [point(a), point(b)] {
            p.vline(
                x,
                track.top() - 4.0..=track.bottom() + 4.0,
                Stroke::new(2.0, theme::CABLE_AMBER),
            );
        }
    }
    p.circle_filled(
        Pos2::new(point(player.pos), track.center().y),
        4.0,
        theme::CREAM,
    );
}

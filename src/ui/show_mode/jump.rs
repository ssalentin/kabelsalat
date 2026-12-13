//! Preview a destination without recalling intermediate songs or changing
//! the audio graph. Only Enter commits, through the normal recall path.
use super::*;
use crate::setlist::{Setlist, SetlistPos};

pub(super) struct Jump {
    from: Option<SetlistPos>,
    cursor: usize,
    digits: String,
    /// Never commit an unseen selection after a remote edit or a fast key chord.
    preview: Option<(usize, String)>,
}

impl Jump {
    fn new(sl: &Setlist) -> Self {
        Self {
            from: sl.active,
            cursor: sl.upcoming_song().or_else(|| sl.active.map(|p| p.song)).unwrap_or(0),
            digits: String::new(),
            preview: None,
        }
    }

    fn target(&self, sl: &Setlist) -> Option<usize> {
        let i = if self.digits.is_empty() {
            self.cursor
        } else {
            self.digits.parse::<usize>().ok()?.checked_sub(1)?
        };
        sl.songs.get(i).filter(|s| !s.parts.is_empty()).map(|_| i)
    }

    fn browse(&mut self, sl: &Setlist, forward: bool) {
        let start = self.target(sl).unwrap_or(self.cursor);
        self.digits.clear();
        let playable = |&i: &usize| !sl.songs[i].parts.is_empty();
        let dest = if forward {
            (start + 1..sl.songs.len()).find(playable)
        } else {
            (0..start).rev().find(playable)
        };
        self.cursor = dest.unwrap_or(start);
    }

    pub(super) fn paint(&mut self, p: &egui::Painter, rect: Rect, sl: &Setlist) {
        if rect.height() < 88.0 || rect.width() < 180.0 {
            self.preview = None;
            return;
        }
        p.rect_filled(rect, 24.0, theme::DARK_PANEL);
        let r = rect.shrink(if rect.height() < 240.0 { 12.0 } else { 22.0 });
        let target = self.target(sl);
        let title = if self.digits.is_empty() {
            "Jump to song".to_owned()
        } else {
            format!("Song {}", self.digits)
        };
        caption(p, r.min, &title, 14.0, theme::CREAM_MID);
        self.preview = target.map(|i| (i, sl.songs[i].name.clone()));
        let body = Rect::from_min_max(r.min + Vec2::new(0.0, 28.0), r.max);
        let Some(i) = target else {
            let g = fitted(
                p,
                "No playable song · Backspace to correct",
                22.0,
                14.0,
                r.width(),
                theme::CABLE_AMBER,
            );
            p.galley(body.left_center() - Vec2::new(0.0, g.size().y / 2.0), g, theme::CABLE_AMBER);
            return;
        };
        let rows = ((body.height() / 52.0) as usize).clamp(1, 9).min(sl.songs.len());
        let start = i.saturating_sub(rows / 2).min(sl.songs.len() - rows);
        let height = (body.height() / rows as f32).min(74.0);
        for (row, idx) in (start..start + rows).enumerate() {
            let song = &sl.songs[idx];
            let cell = Rect::from_min_size(
                body.min + Vec2::new(0.0, row as f32 * height),
                Vec2::new(body.width(), height - 4.0),
            );
            let selected = idx == i;
            let live = sl.active.is_some_and(|p| p.song == idx);
            if selected {
                p.rect_filled(cell, 8.0, theme::DARK_PANEL_HI);
                p.rect_filled(
                    Rect::from_min_size(cell.min, Vec2::new(4.0, cell.height())),
                    2.0,
                    theme::ACCENT,
                );
            }
            let ink = if selected { theme::CREAM } else { theme::CREAM_MID };
            let label = if live {
                "Live".into()
            } else {
                song.bpm.map_or(String::new(), |v| format!("{v:.0} BPM"))
            };
            let meta = if live { theme::LIVE_TEAL } else { theme::CREAM_MID };
            let right = if cell.width() > 350.0 { 102.0 } else { 12.0 };
            if right > 12.0 {
                p.text(
                    cell.right_center() - Vec2::new(12.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    theme::medium_font(16.0),
                    meta,
                );
            }
            let num = fitted(p, &format!("{:02}", idx + 1), 18.0, 12.0, 42.0, theme::CREAM_MID);
            p.galley(
                cell.left_center() + Vec2::new(14.0, -num.size().y / 2.0),
                num,
                theme::CREAM_MID,
            );
            let name = fitted(
                p,
                &song.name,
                (height * 0.46).min(31.0),
                16.0,
                cell.width() - 62.0 - right,
                ink,
            );
            p.galley(cell.left_center() + Vec2::new(62.0, -name.size().y / 2.0), name, ink);
        }
    }
}

impl DemoApp {
    pub(super) fn show_shortcuts(&mut self, ctx: &egui::Context) {
        let Some(show) = &mut self.show_mode else { return };
        let sl = &self.setlist;
        if show
            .jump
            .as_ref()
            .is_some_and(|j| j.from != sl.active || j.cursor >= sl.songs.len())
        {
            show.jump = None;
        }
        let mut recall = None;
        ctx.input_mut(|input| {
            if !input.focused {
                show.jump = None;
            }
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                // A held pedal emulating a key must never race through the set.
                if *repeat
                    && matches!(
                        key,
                        Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::PageUp
                            | Key::PageDown
                            | Key::Space
                            | Key::T
                            | Key::J
                            | Key::N
                            | Key::P
                            | Key::C
                            | Key::Enter
                    )
                {
                    return false;
                }
                if !modifiers.is_none() {
                    return true;
                }
                if *key == Key::J && !sl.songs.is_empty() {
                    show.jump = show.jump.is_none().then(|| Jump::new(sl));
                    return false;
                }
                let Some(j) = &mut show.jump else {
                    let requested = match key {
                        Key::P => StageLayout::Performance,
                        Key::N
                            if self.show_mode_cfg.show_notes
                                && sl.current().is_some_and(|(s, _, _)| !s.notes.trim().is_empty()) =>
                        {
                            StageLayout::Musician
                        }
                        Key::C => StageLayout::Controls,
                        _ => return true,
                    };
                    let saved = sl.current().map(|(s, _, _)| s.stage_layout).unwrap_or_default();
                    let current = show.layout_override.unwrap_or(saved);
                    show.layout_override = Some(if current == requested { StageLayout::Split } else { requested });
                    return false;
                };
                match key {
                    Key::Escape => {
                        show.jump = None;
                        return true;
                    }
                    Key::ArrowUp | Key::ArrowDown => j.browse(sl, *key == Key::ArrowDown),
                    Key::Backspace => {
                        j.digits.pop();
                    }
                    Key::Enter => {
                        if let Some(i) = j.target(sl).filter(|&i| {
                            j.preview
                                .as_ref()
                                .is_some_and(|(idx, name)| *idx == i && name == &sl.songs[i].name)
                        }) {
                            recall = Some(i);
                            show.jump = None;
                        }
                    }
                    _ => {
                        let digit = key.name();
                        if digit.len() != 1 || !digit.as_bytes()[0].is_ascii_digit() {
                            return true;
                        }
                        if !*repeat && j.digits.len() < 6 {
                            j.digits.push_str(digit);
                        }
                    }
                }
                false
            });
        });
        if let Some(i) = recall {
            let _ = self.select_setlist(i, 0);
        }
    }
}

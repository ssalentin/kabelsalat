//! Setlist import. Read a user-chosen TSV once and embed its validated cues.
//! Neither Show mode nor a subsequent session load needs the original file.
use super::*;
use crate::setlist::{ChartTimingInput, Song};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct TimingEditor {
    pub(super) path: Option<(usize, String)>,
    pub(super) pending: Option<(usize, Option<PathBuf>)>,
}

impl TimingEditor {
    pub(super) fn buttons(&mut self, ui: &mut egui::Ui, index: usize, song: &Song) {
        if song.notes.trim().is_empty() && song.chart_timing.is_empty() {
            return;
        }
        let open = self.path.as_ref().is_some_and(|(i, _)| *i == index);
        if theme::wrapped_chip_button(ui, if open { "Import TSV ▴" } else { "Import TSV…" }, open)
            .on_hover_text("Drop a .tsv file here or enter its path. One timestamp per chord, including repeats and rests.")
            .clicked()
        {
            self.path = (!open).then(|| (index, String::new()));
        }
        if !song.chart_timing.is_empty() {
            let count = song.chart_timing.len();
            ui.label(egui::RichText::new(format!("{count} timed")).size(12.0).color(theme::CABLE_AMBER));
            if theme::wrapped_chip_button(ui, "Clear timing", false).clicked() {
                self.pending = Some((index, None));
            }
        }
    }

    pub(super) fn input(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some((_, path)) = self.path.as_mut().filter(|(i, _)| *i == index) else { return };
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 84.0).clamp(100.0, 420.0);
            let edit = DemoApp::recessed_input(ui, path, width, "/path/to/timing.tsv");
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (theme::chip_button(ui, "Import", false).clicked() || enter) && !path.trim().is_empty() {
                self.pending = Some((index, Some(path.trim().into())));
            }
        });
    }
}

impl DemoApp {
    pub(super) fn set_chart_timing(&mut self, index: usize, path: Option<&Path>) {
        let Some(song) = self.setlist.songs.get(index) else { return };
        let cues = match path {
            None => Vec::new(),
            Some(path) => {
                if !path.is_file() {
                    self.notify_patch("Choose a timing TSV file.");
                    return;
                }
                let result = std::fs::read_to_string(path)
                    .map_err(|e| format!("Cannot read timing TSV: {e}"))
                    .and_then(|text| ChartTimingInput::Tsv(text).resolve(&song.notes));
                match result {
                    Ok(cues) => cues,
                    Err(message) => {
                        self.notify_patch(&message);
                        return;
                    }
                }
            }
        };
        let count = cues.len();
        self.push_user_undo();
        self.setlist.songs[index].chart_timing = cues;
        self.setlist_timing.path = None;
        if count == 0 {
            self.notify_patch("Cleared chord timing");
        } else {
            self.notify_patch(&format!("Imported timing for {count} chords"));
        }
    }
}

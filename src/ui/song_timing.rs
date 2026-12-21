//! Import and export a time track without changing the song text.
//! Neither Show mode nor a subsequent session load needs the original file.
use super::*;
use crate::setlist::{ChartTimingInput, Song};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct TimingEditor {
    pub(super) path: Option<(usize, String)>,
    exporting: bool,
    focus: bool,
    pub(super) pending: Option<(usize, TimingAction)>,
}

pub(super) enum TimingAction {
    Import(Option<PathBuf>),
    Export(PathBuf),
}

impl TimingEditor {
    pub(super) fn buttons(&mut self, ui: &mut egui::Ui, index: usize, song: &Song) {
        if song.notes.trim().is_empty() && song.chart_timing.is_empty() {
            return;
        }
        let open = self.path.as_ref().is_some_and(|(i, _)| *i == index);
        let importing = open && !self.exporting;
        if theme::wrapped_chip_button(ui, "Import timing…", importing)
            .on_hover_text("Drop a .tsv or .json time track here or enter its path. Include each printed chord in order.")
            .clicked()
        {
            self.path = (!importing).then(|| (index, String::new()));
            self.exporting = false;
            self.focus = true;
        }
        if !song.chart_timing.is_empty() {
            let count = song.chart_timing.len();
            ui.label(
                egui::RichText::new(format!("{count} timed"))
                    .size(12.0)
                    .color(theme::CABLE_AMBER),
            );
            let exporting = open && self.exporting;
            if theme::wrapped_chip_button(ui, "Export…", exporting)
                .on_hover_text(
                    "Write a new .tsv or .json time track. Existing files are never replaced.",
                )
                .clicked()
            {
                self.path = (!exporting).then(|| (index, String::new()));
                self.exporting = true;
                self.focus = true;
            }
            if theme::wrapped_chip_button(ui, "Clear timing", false).clicked() {
                self.pending = Some((index, TimingAction::Import(None)));
            }
        }
    }

    pub(super) fn input(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some((_, path)) = self.path.as_mut().filter(|(i, _)| *i == index) else {
            return;
        };
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 84.0).clamp(100.0, 420.0);
            let edit = DemoApp::recessed_input(ui, path, width, "/path/to/timing.tsv or .json");
            if std::mem::take(&mut self.focus) {
                edit.request_focus();
            }
            let label = if self.exporting { "Export" } else { "Import" };
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (theme::chip_button(ui, label, false).clicked() || enter) && !path.trim().is_empty()
            {
                let file = PathBuf::from(path.trim());
                self.pending = Some((
                    index,
                    if self.exporting {
                        TimingAction::Export(file)
                    } else {
                        TimingAction::Import(Some(file))
                    },
                ));
            }
        });
    }
}

impl DemoApp {
    pub(super) fn apply_timing_action(&mut self, index: usize, action: TimingAction) {
        match action {
            TimingAction::Import(path) => self.set_chart_timing(index, path.as_deref()),
            TimingAction::Export(path) => {
                let Some(song) = self.setlist.songs.get(index) else {
                    return;
                };
                match ChartTimingInput::export(&path, &song.notes, &song.chart_timing) {
                    Ok(()) => {
                        self.setlist_timing.path = None;
                        self.notify_patch(&format!("Saved timing to {}", path.display()));
                    }
                    Err(e) => self.notify_patch(&e),
                }
            }
        }
    }

    pub(super) fn set_chart_timing(&mut self, index: usize, path: Option<&Path>) {
        let Some(song) = self.setlist.songs.get(index) else {
            return;
        };
        let cues = match path {
            None => Vec::new(),
            Some(path) => match ChartTimingInput::from_file(path, &song.notes) {
                Ok(cues) => cues,
                Err(message) => {
                    self.notify_patch(&message);
                    return;
                }
            },
        };
        let count = cues.len();
        self.push_user_undo();
        self.setlist.songs[index].chart_timing = cues;
        self.setlist_timing.path = None;
        if count == 0 {
            self.notify_patch("Cleared chord timing");
        } else {
            self.notify_patch(&format!("Imported {count} timing events"));
        }
    }
}

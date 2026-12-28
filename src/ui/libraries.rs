//! Settings → Session. The library used for browsing can change without
//! moving the open document, even when both roots contain a namesake.
use super::*;
use crate::config::libraries::{self, Library};
use std::path::{Path, PathBuf};

impl DemoApp {
    pub(super) fn undo_songs(&self) -> impl Iterator<Item = &crate::setlist::Song> {
        self.undo_past
            .iter()
            .chain(&self.undo_future)
            .filter_map(|step| match step { UndoStep::Rack(snap) => Some(snap), UndoStep::Groups(_) => None })
            .flat_map(|snap| snap.session.setlist.songs.iter())
    }

    pub(super) fn apply_library_folders(
        &mut self,
        obj: &serde_json::Map<String, serde_json::Value>,
        changed: &mut Vec<&'static str>,
    ) -> Result<(), String> {
        for (lib, path) in libraries::apply(obj)? {
            match lib {
                Library::Sessions => {
                    self.sessions_dir_override = Some(path);
                    self.confirm_session = None;
                }
                Library::Songs => {
                    self.songs.dir = path;
                    self.songs.refresh();
                }
                Library::Racks => {
                    self.rig_presets_dir = path;
                    self.confirm_delete_rig_preset = None;
                }
                Library::Fx => {
                    self.fx_chains_dir = path;
                    self.fx_chains_count = None;
                    self.fx_chain_delete_armed = None;
                }
            }
            changed.push(lib.field());
        }
        Ok(())
    }

    pub(super) fn settings_libraries(&mut self, ui: &mut egui::Ui) {
        Self::settings_gap(ui);
        theme::section_label(ui, "Libraries");
        ui.label(
            egui::RichText::new(
                "Choose existing folders. The open session keeps its save location.",
            )
            .size(11.5)
            .color(theme::INK_2),
        );
        for lib in Library::ALL {
            let dir = match lib {
                Library::Sessions => self.effective_sessions_dir(),
                Library::Songs => self.songs.dir.clone(),
                Library::Racks => self.rig_presets_dir.clone(),
                Library::Fx => self.fx_chains_dir.clone(),
            };
            ui.add_space(8.0);
            ui.push_id(lib.field(), |ui| {
                let mut next = None;
                let mut focus = false;
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(lib.label())
                            .font(theme::medium_font(13.5))
                            .color(theme::INK),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::chip_button(ui, "Default", false).clicked() {
                            next = Some(serde_json::Value::Null);
                        }
                        let open = self
                            .library_edit
                            .as_ref()
                            .is_some_and(|(key, _)| *key == lib);
                        if theme::chip_button(ui, if open { "Cancel" } else { "Change…" }, open)
                            .clicked()
                        {
                            self.library_edit = (!open).then(|| (lib, dir.display().to_string()));
                            focus = !open;
                            self.settings_msg.clear();
                        }
                    });
                });
                if let Some((_, text)) = self.library_edit.as_mut().filter(|(key, _)| *key == lib) {
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 86.0).max(64.0);
                        let entry = Self::recessed_input(ui, text, width, "/path/to/library");
                        if focus {
                            use egui::text::{CCursor, CCursorRange};
                            entry.request_focus();
                            let mut state =
                                egui::TextEdit::load_state(ui.ctx(), entry.id).unwrap_or_default();
                            state.cursor.set_char_range(Some(CCursorRange::two(
                                CCursor::new(0),
                                CCursor::new(text.chars().count()),
                            )));
                            egui::TextEdit::store_state(ui.ctx(), entry.id, state);
                        }
                        if theme::chip_button(ui, "Apply", false).clicked()
                            || entry.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
                        {
                            next = Some(serde_json::json!(text));
                        }
                    });
                } else {
                    let path = crate::plugin_dirs::display(&dir);
                    ui.add(
                        egui::Label::new(egui::RichText::new(&path).size(12.0).color(theme::INK_2))
                            .truncate(),
                    )
                    .on_hover_text(&path);
                }
                if let Some(v) = next {
                    let args = serde_json::json!({(lib.field()): v});
                    self.settings_msg = match self
                        .apply_library_folders(args.as_object().unwrap(), &mut Vec::new())
                    {
                        Ok(()) => {
                            self.library_edit = None;
                            format!("{} folder updated", lib.label())
                        }
                        Err(e) => e,
                    };
                }
            });
        }
    }

    pub(super) fn save_root<'a>(&'a self, dir: &'a Path, name: &str) -> &'a Path {
        self.open_session_dir
            .as_deref()
            .filter(|_| self.open_session.as_deref() == Some(name))
            .unwrap_or(dir)
    }

    pub(super) fn remember_session(&mut self, dir: &Path, name: &str) {
        self.open_session = Some(name.to_string());
        self.open_session_dir = Some(dir.to_path_buf());
        if name != AUTOSAVE_NAME && !cfg!(test) {
            let _ = crate::config::save_config_values_to(
                &crate::config::config_path(),
                &[
                    (crate::config::LAST_SESSION_FIELD, serde_json::json!(name)),
                    ("last_session_dir", serde_json::json!(dir)),
                ],
            );
        }
    }

    pub(super) fn startup_session_dir(&self) -> PathBuf {
        crate::config::load_config_str("last_session_dir")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| self.effective_sessions_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_backings_remain_undoable_after_clear_autosave_and_same_name_replacement() {
        let dir = std::env::temp_dir().join(format!("ksalat-undo-audio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("song.wav");
        let wave = |v| {
            crate::analysis::Clip {
                channels: 1,
                sample_rate: 48000,
                samples: vec![v; 480],
            }
            .wav()
        };
        std::fs::write(&track, wave(0.1)).unwrap();
        let mut app = DemoApp::new_with_sink(None);
        let mut song =
            crate::setlist::Song::new("Live", vec![crate::setlist::Part::new("Intro", vec![])]);
        song.backing = Some(track.display().to_string());
        app.setlist.songs.push(song);
        app.setlist.select(0, 0).unwrap();
        app.save_session_backings(&dir, "Live", true).unwrap();
        let original = dir.join("Live.ksalat/audio/song.flac");
        let original_bytes = std::fs::read(&original).unwrap();
        app.push_user_undo();
        app.setlist.songs[0].backing = None;
        app.setlist.songs[0].backing_package = None;
        app.autosave_now(&dir);
        assert!(crate::session::Session::load(&dir.join("Live.ksalat"))
            .unwrap()
            .setlist
            .songs[0]
            .backing
            .is_none());
        assert_eq!(std::fs::read(&original).unwrap(), original_bytes);
        app.undo_agent(true).unwrap();
        assert_eq!(
            app.active_backing().unwrap().1,
            original.display().to_string()
        );
        app.push_user_undo();
        std::fs::write(&track, wave(0.8)).unwrap();
        app.setlist.songs[0].backing = Some(track.display().to_string());
        app.setlist.songs[0].backing_package = None;
        app.save_session_backings(&dir, "Live", true).unwrap();
        let replacement = app.active_backing().unwrap().1;
        assert!(replacement.ends_with("audio/song-2.flac"));
        let replacement_bytes = std::fs::read(&replacement).unwrap();
        app.undo_agent(true).unwrap();
        assert_eq!(
            std::fs::read(app.active_backing().unwrap().1).unwrap(),
            original_bytes
        );
        app.autosave_now(&dir);
        app.undo_agent(false).unwrap();
        assert_eq!(
            std::fs::read(app.active_backing().unwrap().1).unwrap(),
            replacement_bytes
        );
        app.save_session_as(&dir, "Tour").unwrap();
        assert_eq!(
            std::fs::read_dir(dir.join("Tour.ksalat/audio"))
                .unwrap()
                .count(),
            1
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ui_portable_backings_survive_save_as_and_unavailable_libraries() {
        let dir = std::env::temp_dir().join(format!("ksalat-portable-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let track = dir.join("song.wav");
        std::fs::write(
            &track,
            crate::analysis::Clip {
                channels: 1,
                sample_rate: 48000,
                samples: vec![0.1; 480],
            }
            .wav(),
        )
        .unwrap();
        let mut app = DemoApp::new_with_sink(None);
        app.sessions_dir_override = Some(dir.clone());
        let mut song =
            crate::setlist::Song::new("Jam", vec![crate::setlist::Part::new("Main", vec![])]);
        song.backing = Some(track.display().to_string());
        app.setlist.songs.push(song);
        app.session_name = "Gig".into();
        // A previous selection may still be playing while a new backing is
        // assigned to this song. Saving must not relabel the old playback.
        let previous = dir.join("old.wav").display().to_string();
        app.setlist_backing_song = Some((0, previous.clone()));
        app.player_request = Some((17, previous.clone()));
        app.save_portable_session(&dir);
        assert_eq!(app.setlist_backing_song, Some((0, previous.clone())));
        assert_eq!(app.player_request, Some((17, previous)));
        assert!(app.setlist.songs[0].is_embedded(), "{}", app.session_msg);
        std::fs::remove_file(track).unwrap();
        app.master_mute = true;
        app.autosave_now(&dir);
        assert!(
            crate::session::Session::load(&dir.join("Gig.ksalat"))
                .unwrap()
                .master_mute
        );
        let saved = app.exec_tool(
            "manage_session",
            &serde_json::json!({"action":"save","name":"Copy"}),
        );
        assert!(saved.starts_with("saved"), "{saved}");
        std::fs::remove_dir_all(dir.join("Gig.ksalat")).unwrap();
        app.open_saved_session(&dir, "Copy").unwrap();
        crate::player::load_file(&app.setlist.songs[0].backing_file().unwrap().unwrap()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        app.save_current_session(&dir);
        assert!(app.session_msg.contains("failed"), "{}", app.session_msg);
        assert!(!dir.exists());
    }

    #[test]
    fn changing_libraries_keeps_the_open_session_and_autosave_in_their_original_directory() {
        let parent =
            std::env::temp_dir().join(format!("ksalat-library-test-{}", std::process::id()));
        let [a, b, racks, fx] = ["A", "B", "Racks", "FX"].map(|s| parent.join(s));
        for dir in [&a, &b, &racks, &fx] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut app = DemoApp::new_with_sink(None);
        app.save_session_as(&a, "Rehearsal").unwrap();
        let namesake = b.join("Rehearsal.ksalat");
        std::fs::create_dir(&namesake).unwrap();
        std::fs::write(namesake.join("untouched"), "different session").unwrap();
        let args =
            serde_json::json!({"sessions_dir": b, "rig_presets_dir": racks, "fx_chains_dir": fx});
        app.exec_set_config(&args).unwrap();
        assert_eq!(app.effective_sessions_dir(), b);
        assert_eq!(app.rig_presets_dir, racks);
        assert_eq!(app.fx_chains_dir, fx);
        assert_eq!(
            app.config_json()["session"]["sessions_dir"],
            serde_json::json!(b)
        );
        app.master_mute = true;
        app.autosave_now(&b);
        let pkg = a.join("Rehearsal.ksalat");
        assert!(crate::session::Session::load(&pkg).unwrap().master_mute);
        app.master_mute = false;
        app.save_current_session(&b);
        assert!(!crate::session::Session::load(&pkg).unwrap().master_mute);
        assert_eq!(
            std::fs::read(namesake.join("untouched")).unwrap(),
            b"different session"
        );
        app.save_session_as(&b, "Copy").unwrap();
        assert!(b.join("Copy.ksalat").exists());
        std::fs::remove_dir_all(parent).unwrap();
    }
}

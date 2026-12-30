//! Song library and the part-to-rack map. A song is a self-contained
//! snapshot. Library paths and browsing state never enter the audio graph.
use super::*;
use crate::config::libraries;
use crate::session::Session;
use crate::setlist::{Part, PartRig, Setlist, SetlistPos, Song};
use crate::song_file::groups::{self, Catalog};
use std::path::PathBuf;

pub(super) mod package;
pub(super) use package::append_state;
pub(crate) use package::assemble_song;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditBy {
    User,
    /// The bridge has already recorded a single snapshot for the job.
    Agent,
}
mod browser;
mod check;
mod group_editor;
mod review;
mod sets;
pub(super) mod structure;

/// Opening a file creates an untitled working copy. Carry the original
/// document through that undo step without redirecting ordinary edits
/// back to a previous Save As target.
pub(super) struct OpenContext {
    session: Option<String>,
    dir: Option<PathBuf>,
    name: String,
    focus: bool,
    bpm: f32,
    file: Option<PathBuf>,
}

impl OpenContext {
    pub(super) fn capture(app: &DemoApp) -> Self {
        Self {
            session: app.open_session.clone(),
            dir: app.open_session_dir.clone(),
            name: app.session_name.clone(),
            focus: app.only_shown_rig,
            bpm: app.bpm,
            file: app.songs.selected.clone().filter(|_| app.songs.preview.is_none()),
        }
    }

    pub(super) fn restore(self, app: &mut DemoApp) {
        app.open_session = self.session;
        app.open_session_dir = self.dir;
        app.session_name = self.name;
        app.only_shown_rig = self.focus;
        app.publish_focus();
        app.set_bpm(self.bpm);
        app.songs.refresh();
        app.songs.selected = self.file;
        app.autosave_rebase();
    }
}

pub(super) struct Library {
    pub(super) dir: PathBuf,
    catalog: Option<Catalog>,
    group: Option<String>,
    // Session-local disclosure state. An empty key denotes unassigned songs
    // (library group names cannot be empty).
    folded: std::collections::BTreeSet<String>,
    browser_focus: Option<egui::Id>,
    sets: sets::SetBrowser,
    pub(super) editor: Option<group_editor::Editor>,
    refresh_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    query: String,
    selected: Option<PathBuf>,
    preview: Option<Result<review::Preview, String>>,
    reader: review::Reader,
    current: Option<usize>,
    pub(super) setup: bool,
    pub(super) checks: Option<Vec<String>>,
    awaiting_plugins: bool,
}

impl Default for Library {
    fn default() -> Self {
        let dir = if cfg!(test) { libraries::Library::Songs.default_dir() } else { libraries::Library::Songs.load() };
        Self {
            dir,
            catalog: None,
            group: None,
            folded: Default::default(),
            browser_focus: None,
            sets: Default::default(),
            editor: None,
            refresh_pending: Default::default(),
            query: String::new(),
            selected: None,
            preview: None,
            reader: Default::default(),
            current: None,
            setup: false,
            checks: None,
            awaiting_plugins: false,
        }
    }
}

impl Library {
    pub(super) fn dialog_open(&self) -> bool {
        self.editor.is_some() || self.sets.dialog.is_some()
    }

    pub(super) fn show_library(&mut self) {
        self.sets = Default::default();
        self.refresh();
    }

    fn leave_preview(&mut self) {
        if self.preview.take().is_some() {
            self.selected = None;
            self.current = None;
        }
    }

    pub(super) fn refresh(&mut self) {
        self.catalog = None;
        self.editor = None;
        self.sets.dialog = None;
        self.selected = None;
        self.preview = None;
        self.current = None;
        self.checks = None;
        self.awaiting_plugins = false;
    }

    pub(super) fn change_dir(&mut self, path: PathBuf) {
        self.dir = path;
        self.group = None;
        self.folded.clear();
        self.query.clear();
        self.refresh();
    }

    fn save_group(&mut self, edit: &groups::Edit, by: EditBy) -> anyhow::Result<&Catalog> {
        let catalog = edit.save(&self.dir)?;
        // An agent can organize other groups during a show. Keep the musician's
        // folds and filter across renames, returning to All on removal.
        let editing_current = match edit {
            groups::Edit::Create { .. } => false,
            groups::Edit::Update { name, .. } | groups::Edit::Remove { name } => {
                if self.folded.remove(name) {
                    self.folded.extend(edit.target().map(str::to_owned));
                }
                self.group.as_ref() == Some(name)
            }
        };
        if by == EditBy::User || editing_current {
            self.group = edit.target().map(str::to_owned);
        }
        if by == EditBy::User && matches!(edit, groups::Edit::Create { .. }) {
            self.query.clear();
        }
        Ok(self.catalog.insert(catalog))
    }

    pub(super) fn review_drop(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        let path = groups::dropped_package(&self.dir, path)?;
        self.sets = Default::default();
        self.group = None;
        self.catalog = None;
        if path.parent() != Some(&self.dir) {
            self.query.clear();
        }
        self.review_file(path);
        Ok(())
    }
}

impl DemoApp {
    pub(super) fn save_library_song(&mut self, index: usize, name: &str, replace: bool) -> anyhow::Result<PathBuf> {
        libraries::check_folder(&self.songs.dir).map_err(anyhow::Error::msg)?;
        let path = Session::song_path(&self.songs.dir, name)?;
        anyhow::ensure!(
            replace || !path.try_exists()?,
            "A song with this name already exists. Choose a new name or confirm replacement."
        );
        let session = self.capture_session(name)?;
        let song = package::extract(session, index, name)?;
        // Keep audio backing other copies in this setlist and undo history
        // intact when overwriting a library entry with a newer recording.
        song.save_with_history(&path, true, self.setlist.songs.iter().chain(self.undo_songs()))?;
        self.songs.catalog = None;
        Ok(path)
    }

    /// Keep the user's default on disk. A live song can use several
    /// keyboards at once, independently of the rack visible for editing.
    pub(super) fn enable_song_racks(&mut self) {
        self.only_shown_rig = false;
        self.publish_focus();
    }

    /// Recall sounds and clocks at zero, even for an old song whose normal
    /// live setlist action is autoplay.
    pub(super) fn prepare_song(&mut self, index: usize) -> anyhow::Result<()> {
        self.setlist.select(index, 0).ok_or_else(|| anyhow::anyhow!("Choose a song with at least one part."))?;
        self.setlist_edit_song = Some(index);
        self.songs.leave_preview();
        self.songs.current = None;
        self.enable_song_racks();
        if self.playing && self.setlist.songs[index].backing.is_some() {
            self.toggle_master();
        }
        self.load_song_backing(SongStart::Prepare);
        self.apply_setlist_part();
        Ok(())
    }

    fn open_library_song(&mut self, name: &str, by: EditBy) -> anyhow::Result<()> {
        self.open_song_file(&Session::song_path(&self.songs.dir, name)?, by)
    }

    fn open_song_file(&mut self, path: &std::path::Path, by: EditBy) -> anyhow::Result<()> {
        let session = Session::load_song_file(path)?;
        let context = OpenContext::capture(self);
        match by {
            EditBy::User => {
                let mut snap =
                    self.capture_undo().ok_or_else(|| anyhow::anyhow!("Could not capture the current racks."))?;
                snap.song_open = Some(context);
                self.record_user_undo(snap);
            }
            EditBy::Agent => {
                if let Some(UndoStep::Rack(step)) = self.undo_past.last_mut() {
                    if step.is_agent { step.song_open.get_or_insert(context); }
                }
            }
        }
        if self.playing {
            self.toggle_master();
        }
        self.apply_session(&session)?;
        // Opening a library item creates a working copy. A previous gig must
        // never be the target of an autosave or quick save from this copy.
        self.open_session = None;
        self.open_session_dir = None;
        self.session_name.clear();
        self.autosave_rebase();
        self.songs.setup = false;
        self.songs.sets = Default::default();
        self.songs.checks = None;
        self.prepare_song(0)?;
        self.songs.selected = Some(path.to_owned());
        if !self.unrestored_patches.is_empty() {
            self.notify_patch("Some saved sounds could not be restored. Check the setlist.");
        }
        Ok(())
    }

    fn add_library_song(&mut self, name: &str, share: bool, by: EditBy) -> anyhow::Result<package::Import> {
        self.add_song_file(&Session::song_path(&self.songs.dir, name)?, share, by)
    }

    fn add_song_file(&mut self, path: &std::path::Path, share: bool, by: EditBy) -> anyhow::Result<package::Import> {
        let mut source = Session::load_song_file(path)?;
        let map = self.hw_index_map(source.hw_ports());
        map_session_hw(&mut source, &map);
        let snap = self.capture_undo().ok_or_else(|| anyhow::anyhow!("Could not capture the current racks."))?;
        let merged = package::merge(&snap.session, &source, share)?;
        let index = self.setlist.songs.len();
        self.apply_import(&snap, &merged.session, merged.added)?;
        if by == EditBy::User {
            self.record_user_undo(snap);
        }
        self.songs.refresh();
        self.songs.setup = false;
        self.setlist_edit_song = Some(index);
        self.publish_show();
        Ok(merged)
    }

    /// Rebuild only when new sounds were added. Keep every pre-existing
    /// voice, mixer level and selection across node-id rebasing.
    pub(super) fn apply_import(&mut self, snap: &UndoSnap, session: &Session, added: usize) -> anyhow::Result<()> {
        if added == 0 {
            self.setlist = session.setlist.clone();
        } else {
            let count = self.rig_count();
            let (_, old) = crate::control::split_rigs(&snap.session.graph);
            let (_, bases) = crate::control::split_rigs(&session.graph);
            let mut rows = snap.voices.clone();
            for voice in &mut rows {
                if let Some(node) = snap.session.graph.node(voice.node) {
                    let r = node.rig as usize;
                    voice.node = bases[r] + (voice.node - old[r]);
                }
            }
            self.apply_session(session)?;
            self.restore_voice_rows(&rows);
            for i in 0..count {
                self.rig_mix[i] = snap.mix[i];
                self.ui_mix_grace[i] = self.ui_time + 0.6;
                self.send_rig_mix(i);
            }
            self.set_active_rig(snap.active);
        }
        Ok(())
    }

    fn assign_saved_rack(&mut self, index: usize, part: usize, name: &str) -> anyhow::Result<usize> {
        anyhow::ensure!(
            self.setlist.songs.get(index).and_then(|song| song.parts.get(part)).is_some(),
            "Choose a song part first."
        );
        let preset =
            crate::session::RigPreset::load(&crate::session::RigPreset::package_path(&self.rig_presets_dir, name)?)?;
        let r = self.apply_rig_preset(&preset, None)?;
        let pr = PartRig { level: preset.mix.vol, pan: Some(preset.mix.pan), ..PartRig::new(r as u8) };
        let (params, plugin_params, fx) = self.capture_part_state(&[pr]);
        let dest = &mut self.setlist.songs[index].parts[part];
        dest.set_rig(pr);
        dest.params.extend(params);
        dest.plugin_params.extend(plugin_params);
        dest.fx.extend(fx);
        self.songs.checks = None;
        self.setlist_edit_song = Some(index);
        if self.setlist.active == Some(SetlistPos { song: index, part }) {
            self.apply_setlist_part();
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests;

impl DemoApp {
    // The bridge has already applied the pause guard. A file build changes
    // neither the patch nor agent undo history, even while the rack is locked.
    pub(super) fn build_song_request(&self, args: serde_json::Value, reply: std::sync::mpsc::Sender<String>) {
        let job = self.song_build_job(args);
        let pending = self.songs.refresh_pending.clone();
        let fallback = reply.clone();
        if let Err(e) = std::thread::Builder::new().name("song-build".into()).spawn(move || {
            let text = match job() {
                Ok(data) => {
                    if data["written"] == true {
                        pending.store(true, std::sync::atomic::Ordering::Release);
                        crate::bridge::wake_ui();
                    }
                    data.to_string()
                }
                Err(e) => format!("error: {e:#}"),
            };
            let _ = reply.send(text);
        }) {
            let _ = fallback.send(format!("error: {e}"));
        }
    }

    fn song_build_job(
        &self,
        args: serde_json::Value,
    ) -> impl FnOnce() -> anyhow::Result<serde_json::Value> + Send + 'static {
        let racks = self.rig_presets_dir.clone();
        let songs = self.songs.dir.clone();
        let target = args["spec"]["name"].as_str().and_then(|name| Session::song_path(&songs, name).ok());
        let history: Vec<_> = self
            .setlist
            .songs
            .iter()
            .chain(self.undo_songs())
            .filter(|s| s.is_embedded() && s.backing_package == target)
            .cloned()
            .collect();
        move || {
            let flag = |key: &str| {
                args.get(key)
                    .map_or(Ok(false), |v| v.as_bool().ok_or_else(|| anyhow::anyhow!("{key} must be a boolean.")))
            };
            let spec: crate::song_file::SongSpec = serde_json::from_value(args["spec"].clone())?;
            spec.build(None, &racks, &songs, flag("replace")?, flag("check_only")?, &history)
        }
    }

    pub(super) fn library_song_tool(&mut self, args: &serde_json::Value) -> anyhow::Result<serde_json::Value> {
        use serde_json::json;
        let name = || {
            args["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("A library name is required."))
        };
        let index = || {
            args["song"].as_u64().map(|n| n as usize).ok_or_else(|| anyhow::anyhow!("Choose a zero-based song index."))
        };
        let flag = |key: &str, default| {
            args.get(key)
                .map_or(Ok(default), |v| v.as_bool().ok_or_else(|| anyhow::anyhow!("{key} must be a boolean.")))
        };
        match args["action"].as_str().unwrap_or_default() {
            "edit_song_group" => {
                let edit: groups::Edit = serde_json::from_value(args["group"].clone())?;
                let dir = self.songs.dir.clone();
                let catalog = self.songs.save_group(&edit, EditBy::Agent)?;
                Ok(catalog.listing(&dir, edit.target(), None))
            }
            "build_song" => {
                let info = self.song_build_job(args.clone())()?;
                if info["written"] == true {
                    self.songs.catalog = None;
                }
                Ok(info)
            }
            "save_song" => {
                let i = index()?;
                let song = self.setlist.songs.get(i).ok_or_else(|| anyhow::anyhow!("No song at index {i}."))?;
                let title = if args.get("name").is_some() { name()? } else { &song.name }.to_owned();
                let path = self.save_library_song(i, &title, flag("replace", false)?)?;
                Ok(json!({"name": title, "path": path}))
            }
            "open_song" => {
                self.open_library_song(name()?, EditBy::Agent)?;
                self.stage_view = StageView::Songs;
                Ok(self.setlist_json())
            }
            "prepare_song" => {
                self.prepare_song(index()?)?;
                Ok(self.setlist_json())
            }
            "add_song" => {
                let imported = self.add_library_song(name()?, flag("share", true)?, EditBy::Agent)?;
                Ok(json!({"added": imported.added, "shared": imported.shared, "setlist": self.setlist_json()}))
            }
            "assign_rig" => {
                let p = args["part"].as_u64().ok_or_else(|| anyhow::anyhow!("Choose a zero-based part index."))?;
                let rig = self.assign_saved_rack(index()?, p as usize, name()?)?;
                Ok(json!({"rig": rig, "setlist": self.setlist_json()}))
            }
            _ => anyhow::bail!("Unknown song action."),
        }
    }
}

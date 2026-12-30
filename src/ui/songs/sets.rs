//! Songs offers a filtered view of saved sessions. Only an explicit Open
//! loads racks or cues a backing. The menu reads titles, never plugin state.
use super::*;
use crate::session::SESSION_FILE;
use anyhow::{bail, ensure, Context, Result};
use egui::{RichText, Ui};
use std::path::Path;

#[derive(Default)]
pub(super) struct SetBrowser {
    pub(super) order: bool,
    pub(super) reveal_selection: bool,
    menu: Option<Menu>,
    pub(super) dialog: Option<Dialog>,
}

impl SetBrowser {
    fn show_order(&mut self) {
        self.order = true;
        self.reveal_selection = true;
    }
}

#[derive(Default)]
struct Menu {
    choices: Vec<SavedSet>,
    warning: Option<String>,
}

#[derive(Clone)]
struct SavedSet {
    package: PathBuf,
    name: String,
    titles: Vec<String>,
}

fn song_count(n: usize) -> String {
    format!("{n} song{}", if n == 1 { "" } else { "s" })
}

fn manifest(package: &Path) -> Result<PathBuf> {
    let path = package.join(SESSION_FILE);
    ensure!(
        package.symlink_metadata()?.is_dir() && path.symlink_metadata()?.is_file(),
        "Choose an original session package."
    );
    Ok(path)
}

fn titles(package: &Path) -> Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Header {
        #[serde(default)]
        setlist: Order,
    }
    #[derive(Default, serde::Deserialize)]
    struct Order {
        #[serde(default)]
        songs: Vec<Title>,
    }
    #[derive(serde::Deserialize)]
    struct Title {
        name: String,
    }
    let data: Header = serde_json::from_slice(&std::fs::read(manifest(package)?)?)?;
    Ok(data.setlist.songs.into_iter().map(|s| s.name).collect())
}

impl Menu {
    fn read(dir: &Path) -> Self {
        let mut menu = Self::default();
        if let Err(e) = libraries::check_folder(dir) {
            menu.warning = Some(e);
            return menu;
        }
        for name in DemoApp::list_saved_sessions(dir) {
            if name.eq_ignore_ascii_case(AUTOSAVE_NAME) || name.trim() != name {
                continue;
            }
            let Ok(path) = Session::package_path(dir, &name) else { continue };
            match titles(&path) {
                Ok(titles) if !titles.is_empty() => menu.choices.push(SavedSet { package: path, name, titles }),
                Ok(_) => {}
                Err(_) => menu.warning = Some("Some sessions could not be read.".into()),
            }
        }
        menu
    }
}

pub(super) struct Dialog {
    request: Request,
    error: Option<String>,
}

enum Request {
    OpenSet(SavedSet),
    OpenSong(PathBuf),
    Save { name: String, focus: bool, replacing: Option<Replacement> },
}

struct Replacement {
    path: PathBuf,
    modified: std::time::SystemTime,
    collect: bool,
}

enum Action {
    Open,
    Save(bool),
}

impl Dialog {
    fn new(request: Request) -> Self {
        Self { request, error: None }
    }

    fn show(&mut self, app: &DemoApp, ui: &mut Ui) -> Option<Action> {
        ui.set_width((ui.ctx().content_rect().width() - 70.0).clamp(220.0, 420.0));
        ui.spacing_mut().item_spacing.y = 8.0;
        let heading = |ui: &mut Ui, title: &str| {
            ui.label(RichText::new(title).font(theme::medium_font(19.0)).color(theme::INK));
        };
        let note = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).size(13.0).color(theme::INK_2));
        };
        let songs = &app.setlist.songs;
        let mut submit = false;
        let mut back = false;
        if let Some(message) = &self.error {
            ui.label(RichText::new(message).color(theme::CABLE_AMBER));
        }
        match &mut self.request {
            Request::OpenSet(set) => {
                heading(ui, &set.name);
                note(ui, &song_count(set.titles.len()));
                egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() * 0.35).min(240.0)).show(
                    ui,
                    |ui| {
                        for (i, title) in set.titles.iter().enumerate() {
                            let text = format!("{:02}    {title}", i + 1);
                            ui.add(egui::Label::new(RichText::new(&text).color(theme::INK)).truncate())
                                .on_hover_text(text);
                        }
                    },
                );
            }
            Request::OpenSong(path) => {
                heading(ui, "Open one song?");
                note(
                    ui,
                    &format!(
                        "Open “{}” on its own. Use + Setlist to append it instead.",
                        path.file_stem().unwrap_or_default().to_string_lossy()
                    ),
                );
            }
            Request::Save { name, focus, replacing } => {
                if replacing.is_some() {
                    heading(ui, "Replace saved setlist?");
                    note(
                        ui,
                        &format!(
                            "Replace “{}” with the current {} and their racks?",
                            name.trim(),
                            song_count(songs.len())
                        ),
                    );
                } else {
                    heading(ui, "Save setlist");
                    note(ui, &format!("{} and all racks in the current session.", song_count(songs.len())));
                    if app.songs.preview.is_some() {
                        note(ui, "A library preview does not add a song to the set.");
                    }
                    let width = ui.available_width() - RECESSED_INPUT_CHROME;
                    let input =
                        DemoApp::recessed_input_with(ui, name, width, "Setlist name", Some("setlist_name"), None)
                            .accessible_name("Setlist name");
                    if std::mem::take(focus) {
                        input.request_focus();
                    }
                    if input.changed() {
                        self.error = None;
                    }
                    submit = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                }
            }
        }
        if !matches!(self.request, Request::Save { .. }) {
            if songs.is_empty() {
                note(ui, "Opening replaces the current racks and cues the saved set without starting playback.");
            } else {
                let name = app.open_session.as_deref().unwrap_or("Untitled");
                ui.label(
                    RichText::new(format!(
                        "This replaces “{name}” ({}). Unsaved changes will be lost. Cancel to save first.",
                        song_count(songs.len())
                    ))
                    .color(theme::CABLE_AMBER),
                );
            }
        }
        if app.rack_locked {
            note(ui, "Rack locked. Close this dialog and press Ctrl+L to unlock.");
        }
        DemoApp::stage_hairline(ui);
        ui.horizontal_wrapped(|ui| {
            let action = ui
                .add_enabled_ui(!app.rack_locked, |ui| match &self.request {
                    Request::Save { replacing: Some(target), .. } => {
                        let action = if target.collect { "Replace with audio" } else { "Replace setlist" };
                        let replace = theme::danger_button(ui, action, false).clicked();
                        back = theme::chip_button(ui, "Back", false).clicked();
                        replace.then_some(Action::Save(target.collect))
                    }
                    Request::Save { .. } => {
                        if theme::primary_button(ui, "Save").clicked() || (submit && ui.is_enabled()) {
                            Some(Action::Save(false))
                        } else if songs.iter().any(|s| s.backing.is_some()) && DemoApp::collect_audio_button(ui) {
                            Some(Action::Save(true))
                        } else {
                            None
                        }
                    }
                    Request::OpenSet(_) | Request::OpenSong(_) => {
                        let label =
                            if matches!(self.request, Request::OpenSet(_)) { "Open setlist" } else { "Open song" };
                        theme::primary_button(ui, label).clicked().then_some(Action::Open)
                    }
                })
                .inner;
            if theme::chip_button(ui, "Cancel", false).clicked() {
                ui.close();
            }
            if let Request::Save { replacing, .. } = &mut self.request {
                if back {
                    *replacing = None;
                    self.error = None;
                }
            }
            action
        })
        .inner
    }
}

impl DemoApp {
    pub(super) fn request_open_song(&mut self, path: PathBuf) {
        if !self.setlist.songs.is_empty() {
            self.songs.sets.dialog = Some(Dialog::new(Request::OpenSong(path)));
        } else if let Err(e) = self.open_song_file(&path, EditBy::User) {
            self.notify_patch(&format!("Cannot open song · {e:#}"));
        }
    }

    pub(in crate::ui) fn save_setlist_dialog(&mut self) {
        if self.rack_locked {
            self.notify_rack_locked();
            return;
        }
        let name = self.open_session.clone().filter(|n| !n.eq_ignore_ascii_case(AUTOSAVE_NAME)).unwrap_or_default();
        self.songs.sets.dialog = Some(Dialog::new(Request::Save { name, focus: true, replacing: None }));
    }

    pub(in crate::ui) fn setlist_file_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.songs.sets.dialog.take() else { return };
        if self.stage_view != StageView::Songs {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("setlist_file"))
            .frame(theme::dropdown_popup_frame().inner_margin(18))
            .show(ctx, |ui| dialog.show(self, ui));
        if let Some(action) = modal.inner {
            dialog.error = None;
            match self.submit_setlist(&mut dialog.request, action) {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => dialog.error = Some(format!("{e:#}")),
            }
        } else if modal.should_close() {
            return;
        }
        self.songs.sets.dialog = Some(dialog);
    }

    /// Validate again at the commit point. Neither a stale choice nor a
    /// replacement prompt grants permission to open a different document.
    fn submit_setlist(&mut self, request: &mut Request, action: Action) -> Result<bool> {
        ensure!(!self.rack_locked, "Unlock the rack before changing setlists.");
        match (request, action) {
            (Request::OpenSet(set), Action::Open) => {
                let dir = self.effective_sessions_dir();
                ensure!(
                    Session::package_path(&dir, &set.name)? == set.package,
                    "The sessions folder changed. Choose the setlist again."
                );
                manifest(&set.package).context("Cannot open this setlist")?;
                let session = Session::load(&set.package).context("Cannot open this setlist")?;
                ensure!(
                    session.setlist.songs.iter().map(|s| &s.name).eq(&set.titles),
                    "The running order changed. Choose the setlist again."
                );
                self.open_loaded_session(&dir, &set.name, &session).map_err(anyhow::Error::msg)?;
                // Prepare cues the backing only. Stop the independent master
                // (including any pending count-in) only after the load succeeded.
                self.playing = false;
                self.counting_in = false;
                self.count_in_beat = 0;
                self.master_transport(false);
                if self.setlist_backing_song.is_none() && self.player_request.is_some() {
                    // A standalone backing can outlive a session that has no track.
                    if let Some(ctrl) = &self.player_ctrl {
                        ctrl.cancel();
                    }
                    self.player_request = None;
                    let _ = self.send_player(Command::SetPlayerEnable { on: false });
                }
                self.songs.sets.show_order();
            }
            (Request::OpenSong(path), Action::Open) => self.open_song_file(path, EditBy::User)?,
            (Request::Save { name, replacing, .. }, Action::Save(collect)) => {
                ensure!(!self.setlist.songs.is_empty(), "Add a song to the setlist first.");
                let name = name.trim();
                ensure!(!name.is_empty(), "Enter a setlist name.");
                ensure!(
                    !name.eq_ignore_ascii_case(AUTOSAVE_NAME),
                    "Autosave is reserved for recovery. Choose another name."
                );
                let dir = self.save_root(&self.effective_sessions_dir(), name).to_path_buf();
                let path = Session::package_path(&dir, name)?;
                ensure!(!dir.metadata()?.permissions().readonly(), "The sessions folder is read-only.");
                if path.try_exists()? {
                    let file = manifest(&path)?.metadata()?;
                    ensure!(
                        !file.permissions().readonly() && !path.metadata()?.permissions().readonly(),
                        "This session is read-only. Choose a new name."
                    );
                    let modified = file.modified()?;
                    if let Some(previous) = replacing {
                        ensure!(
                            previous.path == path && previous.modified == modified,
                            "This session changed. Go back and choose a new name."
                        );
                    } else {
                        let existing =
                            Session::load(&path).context("Cannot replace this session. Choose a new name")?;
                        ensure!(
                            !existing.setlist.songs.is_empty(),
                            "This name belongs to a session without songs. Choose another name."
                        );
                        *replacing = Some(Replacement { path, modified, collect });
                        return Ok(false);
                    }
                } else {
                    ensure!(replacing.is_none(), "This session moved. Go back and save again.");
                }
                self.save_session_backings(&dir, name, collect).map_err(anyhow::Error::msg)?;
                let suffix = if collect { " with audio" } else { "" };
                self.session_msg = format!("Saved “{name}”{suffix}");
                self.notify_patch(&self.session_msg.clone());
            }
            _ => bail!("Choose a setlist action."),
        }
        Ok(true)
    }

    pub(super) fn setlist_controls(&mut self, ui: &mut Ui) {
        let n = self.setlist.songs.len();
        let current = self.open_session.as_deref().filter(|s| n > 0 && !s.eq_ignore_ascii_case(AUTOSAVE_NAME));
        let title = current.map_or_else(|| "Open setlist…".to_owned(), |name| format!("Setlist · {name}"));
        let mut choice = None;
        let mut showing = false;
        let mut save = false;
        ui.horizontal(|ui| {
            let width = ui.available_width() - theme::chip_button_width(ui, "Save…") - ui.spacing().item_spacing.x;
            let r = theme::Dropdown::new("saved_setlists", &title)
                .width(width)
                .popup_min_width(280.0)
                .show_ui(ui, |menu| {
                    showing = true;
                    if self.songs.sets.menu.is_none() {
                        self.songs.sets.menu = Some(Menu::read(&self.effective_sessions_dir()));
                    }
                    let list = self.songs.sets.menu.as_ref().unwrap();
                    if let Some(message) = &list.warning {
                        menu.item_enabled(false, false, message);
                    }
                    if list.choices.is_empty() && list.warning.is_none() {
                        menu.item_enabled(false, false, "No saved setlists yet");
                    }
                    for set in &list.choices {
                        let label = format!("{}  ·  {}", set.name, song_count(set.titles.len()));
                        if menu.item(n > 0 && self.open_session.as_deref() == Some(&set.name), &label) {
                            choice = Some(set.clone());
                        }
                    }
                })
                .on_hover_text(format!("{title}\nReview a saved setlist before opening it."));
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), format!("Saved setlists · {title}"))
            });
            save = ui
                .add_enabled_ui(n > 0 && !self.rack_locked, |ui| {
                    theme::chip_button(ui, "Save…", false)
                        .accessible_name("Save setlist")
                        .on_hover_text(format!("Save the current setlist and racks · {}", song_count(n)))
                        .on_disabled_hover_text(if self.rack_locked {
                            "Unlock the rack with Ctrl+L to save."
                        } else {
                            "Open or add a song first."
                        })
                        .clicked()
                })
                .inner;
        });
        // One scan per opening. External saves show up on the next click.
        if !showing {
            self.songs.sets.menu = None;
        }
        if let Some(set) = choice {
            self.songs.sets.dialog = Some(Dialog::new(Request::OpenSet(set)));
        } else if save {
            self.save_setlist_dialog();
        }

        ui.horizontal(|ui| {
            let tray = ui.available_width() - theme::chip_button_width(ui, "Refresh") - ui.spacing().item_spacing.x;
            let segment = ((tray - 2.0 - 2.0 * theme::SEGMENT_TRAY_PAD - theme::SEGMENT_GAP) / 2.0).floor();
            let sets = &mut self.songs.sets;
            theme::segmented_tray(ui, |ui| {
                let tab = |ui: &mut Ui, label: &str, on| {
                    theme::segmented_item(
                        ui,
                        label,
                        segment,
                        22.0,
                        theme::medium_font(12.5),
                        on,
                        theme::SegmentStyle::Primary,
                    )
                };
                if tab(ui, "Library", !sets.order).on_hover_text(self.songs.dir.display().to_string()).clicked() {
                    sets.order = false;
                }
                let mut name = "Setlist".to_owned();
                if n > 0 {
                    for label in [format!("Setlist · {n}"), format!("Setlist {n}")] {
                        if theme::segmented_item_width(ui, &label, theme::medium_font(12.5), 3.0) <= segment {
                            name = label;
                            break;
                        }
                    }
                }
                let hint = format!("Review the current running order · {}", song_count(n));
                if tab(ui, &name, sets.order).on_hover_text(hint).clicked() && !sets.order {
                    sets.show_order();
                }
            });
            if theme::chip_button(ui, "Refresh", false)
                .on_hover_text("Refresh the library and clear file previews")
                .clicked()
            {
                self.songs.refresh();
            }
        });
    }
}

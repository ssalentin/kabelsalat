//! A label, order change or sound choice must never suspend plugins to
//! serialize their state, even on undo. Keep only the edited song fields.
use super::*;
use crate::setlist::Setlist;

pub(in crate::ui) struct GroupEdit {
    pub(in crate::ui) agent: bool,
    song: Option<usize>,
    layout: Option<Vec<InstrumentLayout>>,
    choices: Option<Vec<SoundGroup>>,
}

impl GroupEdit {
    pub(super) fn capture(app: &DemoApp, sounds: bool) -> Self {
        Self {
            agent: false,
            song: app.setlist.active.map(|p| p.song),
            layout: (!sounds).then(|| app.setlist.instruments().to_vec()),
            choices: sounds.then(|| app.setlist.current_sounds().to_vec()),
        }
    }

    pub(in crate::ui) fn extend(&mut self, other: Self) {
        debug_assert_eq!(self.song, other.song);
        self.layout = self.layout.take().or(other.layout);
        self.choices = self.choices.take().or(other.choices);
    }

    pub(in crate::ui) fn same_song(&self, list: &Setlist) -> bool {
        self.song == list.active.map(|p| p.song)
    }

    /// The rest of the same agent job needs a full snapshot. Rewind just
    /// the fields changed so far to get the start-of-job document.
    pub(in crate::ui) fn rewind(&self, list: &mut Setlist) {
        let (layout, sounds) = if let Some(i) = self.song {
            let Some(song) = list.songs.get_mut(i) else {
                return;
            };
            (&mut song.instruments, &mut song.sound_variants)
        } else {
            (&mut list.free_instruments, &mut list.free_sounds)
        };
        if let Some(original) = &self.layout {
            layout.clone_from(original);
        }
        if let Some(original) = &self.choices {
            sounds.clone_from(original);
        }
    }

    pub(in crate::ui) fn restore(&self, app: &mut DemoApp) -> Result<Self> {
        let (layout, choices) = if let Some(i) = self.song {
            let song = app.setlist.songs.get(i).ok_or_else(|| anyhow::anyhow!("The song is no longer available."))?;
            (&song.instruments, &song.sound_variants)
        } else {
            (&app.setlist.free_instruments, &app.setlist.free_sounds)
        };
        let inverse = Self {
            agent: self.agent,
            song: self.song,
            layout: self.layout.as_ref().map(|_| layout.clone()),
            choices: self.choices.as_ref().map(|_| choices.clone()),
        };
        if let Some(groups) = &self.choices {
            if let Some(i) = self.song {
                app.apply_song_sounds(i, groups.clone()).map_err(anyhow::Error::msg)?;
            } else if app.setlist.current().is_some() {
                app.setlist.free_sounds.clone_from(groups);
            } else {
                app.apply_workspace_sounds(groups.clone())?;
            }
        }
        self.rewind(&mut app.setlist);
        Ok(inverse)
    }
}

impl DemoApp {
    pub(in crate::ui) fn note_instrument_change(&mut self, origin: AgentOrigin, sounds: bool) {
        let mut edit = GroupEdit::capture(self, sounds);
        edit.agent = true;
        if self.same_undo_job(origin) {
            match self.undo_past.last_mut() {
                Some(UndoStep::Groups(old)) if old.same_song(&self.setlist) => old.extend(edit),
                Some(UndoStep::Groups(_) | UndoStep::Knobs(_)) => self.note_agent_change(origin),
                _ => {}
            }
        } else {
            self.record_user_undo(UndoStep::Groups(edit));
        }
        self.undo_job = Some((origin, self.ui_time));
    }
}

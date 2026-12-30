//! Explicit pre-show checks use the cached plugin catalogue and the current
//! MIDI port table. Do not instantiate plugins or decode files to check a set.
use super::*;
use crate::control::MidiFxPlugin;
use std::collections::BTreeSet;

impl DemoApp {
    pub(in crate::ui) fn song_checks(&mut self) -> Vec<String> {
        let mut issues = self.session_warnings[..self.session_repairs].to_vec();
        if self.setlist.songs.is_empty() {
            issues.push("The setlist is empty.".into());
            return issues;
        }
        if let Err(e) = self.setlist.validate(&self.base_graph) {
            issues.push(e.to_string());
        }
        let mut used = BTreeSet::new();
        for (i, song) in self.setlist.songs.iter().enumerate() {
            let name = &song.name;
            let active = self.setlist.active.is_some_and(|p| p.song == i);
            match song.backing_file() {
                Ok(Some(file)) if !file.is_file() => {
                    issues.push(format!("{name} · Missing audio · {}", file.display()))
                }
                Ok(Some(file)) if !std::fs::File::open(&file).and_then(|f| f.metadata()).is_ok_and(|m| m.len() > 0) => {
                    issues.push(format!("{name} · Empty or unreadable audio · {}", file.display()))
                }
                Err(e) => issues.push(format!("{name} · {e}")),
                Ok(None) if song.follow_parts || !song.chart_timing.is_empty() => {
                    issues.push(format!("{name} · Timed changes need a backing track."))
                }
                Ok(Some(_))
                    if active
                        && self
                            .player_request
                            .as_ref()
                            .is_some_and(|(id, _)| self.player_ctrl.as_ref().is_some_and(|c| c.failed(*id))) =>
                {
                    issues.push(format!("{name} · Cannot decode the track."))
                }
                _ => {}
            }
            if !song.chart_timing.is_empty() {
                if let Err(e) =
                    crate::setlist::validate_chart_timing(&song.chart_timing, &crate::setlist::parse_chart(&song.notes))
                {
                    issues.push(format!("{name} · {e}"));
                }
            }
            if let Some(p) = self.song_player().filter(|_| active) {
                if song.parts.iter().any(|part| part.at_seconds.is_some_and(|t| t >= p.duration))
                    || song.chart_timing.last().is_some_and(|c| c.seconds >= p.duration)
                {
                    issues.push(format!("{name} · A marker is outside the track."));
                }
            }
            if song.follow_parts && song.parts.len() > 1 && song.parts.iter().all(|p| p.at_seconds.is_none()) {
                issues.push(format!("{name} · Follow playback needs part markers."));
            }
            for rig in song
                .parts
                .iter()
                .flat_map(|p| p.rigs.iter().map(|r| r.rig))
                .chain(song.sound_variants.iter().flat_map(|g| g.rigs.iter().copied()))
            {
                if used.insert(rig) && !self.base_graph.nodes.iter().any(|n| n.rig == rig) {
                    issues.push(format!("{name} · Missing rack {}", rig + 1));
                }
            }
        }
        if self.only_shown_rig && used.len() > 1 {
            issues.push("Only the visible rack receives MIDI. Turn off rack focus to play layers.".into());
        }
        let links = package::rack_links(&self.base_graph, &self.sends, &self.macros, self.rule_edits.keys().copied());
        package::include_dependencies(&mut used, &links);
        if self.master_mute {
            issues.push("The master output is muted.".into());
        }
        let mut ports: BTreeSet<u32> =
            used.iter().filter_map(|&r| self.effective_rig_midi_device(r as usize)).collect();
        for row in self.voice_rows() {
            if row.sources.1 && self.base_graph.node(row.node).is_some_and(|node| used.contains(&node.rig)) {
                ports.extend(row.device);
            }
        }
        ports.extend(self.setlist.controls.iter().filter_map(|c| c.device));
        ports.extend(self.setlist.program_devices());
        for (&(source, dest), edit) in &self.rule_edits {
            if let SourceId::Hardware(d) = source {
                if self.base_graph.node(dest).is_some_and(|node| used.contains(&node.rig))
                    && !(SavedRule { source, dest, edit: edit.clone() }).hw_off()
                {
                    ports.insert(d);
                }
            }
        }
        for d in ports {
            if self.hw_devices.get(d as usize).is_none() || self.hw_live.get(d as usize) == Some(&false) {
                issues.push(format!("MIDI disconnected · {}", self.hw_device_label(d)));
            }
        }
        let hosted = self.base_graph.nodes.iter().any(|n| {
            used.contains(&n.rig)
                && matches!(
                    n.kind,
                    NodeKind::Clap { .. }
                        | NodeKind::Vst3 { .. }
                        | NodeKind::Lv2 { .. }
                        | NodeKind::MidiFx { plugin: MidiFxPlugin::Lv2 { .. } | MidiFxPlugin::Clap { .. } }
                )
        });
        if hosted && !self.plugins_loaded && (cfg!(test) || !self.plugin_lists_ready()) {
            issues.push("Waiting for the plugin catalogue.".into());
            return issues;
        }
        for node in self.base_graph.nodes.iter().filter(|n| used.contains(&n.rig)) {
            let (id, present) = match &node.kind {
                NodeKind::Clap { plugin_id } | NodeKind::MidiFx { plugin: MidiFxPlugin::Clap { plugin_id } } => {
                    (plugin_id.as_str(), self.plugins_clap.iter().any(|p| p.id == plugin_id.as_str()))
                }
                NodeKind::Vst3 { plugin_id } => (
                    plugin_id.as_str(),
                    self.plugins_vst3.iter().any(|p| p.cid.eq_ignore_ascii_case(plugin_id.as_str())),
                ),
                NodeKind::Lv2 { uri } | NodeKind::MidiFx { plugin: MidiFxPlugin::Lv2 { uri } } => {
                    (uri.as_str(), self.plugins_lv2.iter().any(|p| p.uri == uri.as_str()))
                }
                _ => continue,
            };
            let rack = self.rig_name(node.rig as usize);
            if !present {
                issues.push(format!("{rack} · Missing plugin · {id}"));
            } else if self.unrestored_patches.iter().any(|patch| patch.node == node.id) {
                issues.push(format!("{rack} · Could not restore the saved patch · {id}"));
            } else if self.voice_tx.is_some()
                && node.kind.is_hosted_voice()
                && self.voice_slot_of_node(node.id).and_then(|i| self.clap_pool_idx(i)).is_none()
            {
                issues.push(format!("{rack} · Instrument is unavailable · {id}"));
            } else if self.lv2_loader_client.is_some()
                && matches!(node.kind, NodeKind::Lv2 { .. }
                    | NodeKind::MidiFx { plugin: MidiFxPlugin::Clap { .. } | MidiFxPlugin::Lv2 { .. } })
                && !self.lv2_loaded.contains(&node.id)
            {
                issues.push(format!("{rack} · Plugin is not ready · {id}"));
            }
        }
        issues
    }

    pub(super) fn song_check_ui(&mut self, ui: &mut egui::Ui) {
        if self.setlist.is_empty() {
            return;
        }
        let check = theme::chip_button(ui, "Check setlist", false)
            .on_hover_text("Check files, timing, MIDI inputs and installed plugins for every song.")
            .clicked();
        if check || (self.songs.awaiting_plugins && self.plugins_loaded) {
            self.songs.checks = Some(self.song_checks());
            self.songs.awaiting_plugins = !self.plugins_loaded && self.plugin_scan.is_some();
        }
        if let Some(items) = &self.songs.checks {
            if items.is_empty() {
                ui.label(egui::RichText::new("No issues found").size(12.5).color(theme::LIVE_TEAL));
            }
            for message in items {
                ui.label(egui::RichText::new(message).size(12.5).color(theme::CABLE_AMBER));
            }
        }
    }
}

//! A gesture stores control values, never an audio graph or a plugin blob.
//! The regular command path updates the existing instance on undo and redo.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Change {
    node: u32,
    param: u32,
    /// Plugin controls store plain values, including their native range.
    range: Option<(f64, f64)>,
    before: f64,
    after: f64,
    explicit: bool,
}

impl Change {
    fn same_control(&self, other: &Self) -> bool {
        (self.node, self.param, self.range.is_some()) == (other.node, other.param, other.range.is_some())
    }
}

pub(super) struct Edit {
    pub(super) agent: bool,
    values: Vec<Change>,
}

impl Edit {
    fn add(&mut self, change: Change) {
        if let Some(first) = self.values.iter_mut().find(|c| c.same_control(&change)) {
            first.after = change.after;
        } else {
            self.values.push(change);
        }
    }

    /// The next remote action in this burst is structural. Rewind its
    /// snapshot to the start of the job, including any earlier knob edits.
    pub(super) fn rewind(self, snap: &mut UndoSnap) {
        for c in self.values {
            if c.range.is_some() {
                snap.plugin_knobs.push(c);
            } else if c.explicit || snap.session.params().iter().any(|p| p.node == c.node && p.param == c.param) {
                snap.session.set_param(c.node, c.param, c.before);
            }
        }
    }

    pub(super) fn apply(&self, app: &mut DemoApp, undo: bool) -> Result<(), String> {
        for c in &self.values {
            if !app.units.iter().any(|u| u.node_id == c.node) {
                return Err("The edited unit is no longer in this rack.".into());
            }
            if c.range.is_some() && app.knob_controller(c.node).is_none() {
                return Err("The edited plugin is still loading.".into());
            }
        }
        for &c in &self.values {
            app.apply_knob_change(c, undo);
        }
        Ok(())
    }
}

impl DemoApp {
    fn knob_controller(&self, node: u32) -> Option<usize> {
        let unit = self.units.iter().position(|u| u.node_id == node)?;
        let idx = self.clap_pool_idx(self.rig_of_unit(unit)?)?;
        self.surge_controllers.get(idx).map(|_| idx)
    }

    pub(super) fn apply_knob_change(&mut self, c: Change, undo: bool) {
        let value = if undo { c.before } else { c.after };
        if let Some((min, max)) = c.range {
            let Some(idx) = self.knob_controller(c.node) else { return };
            self.surge_controllers[idx].set_param(ClapId::new(c.param), value);
            let norm = ((value - min) / (max - min).max(1e-9)).clamp(0.0, 1.0) as f32;
            for u in self.units.iter_mut().filter(|u| u.node_id == c.node) {
                for k in &mut u.knobs {
                    if let Some(pin) = k.clap.as_mut().filter(|pin| pin.id == c.param) {
                        pin.sent = norm;
                        pin.hold_until = self.ui_time + READBACK_HOLD_SECS;
                        k.set_immediate(norm);
                    }
                }
            }
            if self.editor_open && self.lv2_editor_node.is_none() && self.clap_pool_idx(self.editor_rig) == Some(idx) {
                for p in self.editor_params.iter_mut().filter(|p| p.id == c.param) {
                    p.value = value;
                }
            }
        } else {
            let norm = value as f32;
            if let Some((unit, knob)) = self.units.iter().enumerate().find_map(|(i, u)| {
                (u.node_id == c.node)
                    .then(|| u.knobs.iter().position(|k| k.param == Some(c.param)))
                    .flatten()
                    .map(|k| (i, k))
            }) {
                self.apply_unit_knob(unit, knob, norm, undo);
                self.node_params.insert((c.node, c.param), norm);
            } else {
                self.send_node_engine_param(c.node, c.param, norm);
            }
            if undo && !c.explicit {
                self.node_params.remove(&(c.node, c.param));
            }
        }
    }

    fn remember_control(&mut self, change: Change, origin: Option<AgentOrigin>) {
        if change.before == change.after {
            return;
        }
        if let Some(origin) = origin.filter(|o| self.same_undo_job(*o)) {
            match self.undo_past.last_mut() {
                Some(UndoStep::Knobs(edit)) => edit.add(change),
                Some(UndoStep::Groups(_)) => self.note_agent_change(origin),
                _ => {} // A structural snapshot already covers this job.
            }
        } else {
            self.record_user_undo(UndoStep::Knobs(Edit { agent: origin.is_some(), values: vec![change] }));
        }
        self.undo_job = origin.map(|o| (o, self.ui_time));
    }

    pub(super) fn remember_gesture(&mut self, unit: usize, knob: usize, before: f32) {
        let Some(u) = self.units.get(unit) else { return };
        let Some(k) = u.knobs.get(knob) else { return };
        let node = u.node_id;
        let change = if let Some(pin) = k.clap {
            let plain = |n: f32| pin.min + n as f64 * (pin.max - pin.min);
            Change {
                node,
                param: pin.id,
                range: Some((pin.min, pin.max)),
                before: plain(before),
                after: plain(k.value),
                explicit: true,
            }
        } else if let Some(param) = k.param {
            Change {
                node,
                param,
                range: None,
                before: before.into(),
                after: k.value.into(),
                explicit: self.node_params.contains_key(&(node, param)),
            }
        } else {
            return;
        };
        self.remember_control(change, None);
    }

    pub(super) fn edit_knob_once(&mut self, unit: usize, knob: usize, value: f32) {
        let old = self.units[unit].knobs[knob].value;
        self.set_unit_knob(unit, knob, value);
        self.remember_gesture(unit, knob, old);
    }

    pub(super) fn agent_engine_param(&mut self, origin: AgentOrigin, node: u32, param: u32, before: f32, after: f32) {
        self.remember_control(
            Change {
                node,
                param,
                range: None,
                before: before.into(),
                after: after.into(),
                explicit: self.node_params.contains_key(&(node, param)),
            },
            Some(origin),
        );
        self.send_node_engine_param(node, param, after);
    }

    pub(super) fn agent_plugin_param(
        &mut self,
        origin: AgentOrigin,
        node: u32,
        p: &ParamDesc,
        before: f64,
        after: f64,
    ) {
        self.remember_control(
            Change { node, param: p.id, range: Some((p.min, p.max)), before, after, explicit: true },
            Some(origin),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn undo_changes_only_the_control_while_key_and_clock_continue() {
        let mut app = DemoApp::new_with_sink(None);
        let (mut bus, drain) = crate::control::command_bus();
        let mut engine = crate::engine::GraphEngine::new(crate::control::Graph::default(), drain, 48000.0, vec![]);
        bus.send(Command::LoadGraph { graph: crate::control::Graph::demo_patch() });
        bus.send(Command::TransportPlay);
        bus.send(Command::NoteOn { source: SourceId::Keys, channel: 0, note: 62, velocity: 0.6 });
        let mut block = [0.0; 128];
        engine.render(&mut block, 2);
        assert!(engine.note_log.iter().any(|&(_, n, down)| n == 62 && down));
        engine.note_log.clear();
        app.bus = Some(Arc::new(Mutex::new(bus)));
        let saved = app.capture_session("Saved").unwrap();
        let param = crate::engine::P_MIX;
        let before = app.current_node_param(2, param, 0.0);
        for value in [0.1, 0.4, 0.85] {
            let got = app.exec_tool("patch", &json!({"action":"set_param","node":2,"name":"MIX","value":value}));
            assert!(!got.starts_with("error"), "{got}");
        }
        assert!(matches!(app.undo_past.as_slice(), [UndoStep::Knobs(edit)] if edit.values.len() == 1));
        assert!(!saved.same_content(&app.capture_session("Now").unwrap()));
        for (action, expected) in [("undo", before), ("redo", 0.85)] {
            let clock = engine.transport().beats;
            let response = app.exec_tool("manage_session", &json!({"action":action}));
            assert!(!response.starts_with("error"), "{response}");
            engine.render(&mut block, 2);
            assert!(engine.note_log.is_empty(), "the held voice must stay untouched");
            assert!(engine.transport().playing && engine.transport().beats > clock);
            assert!((app.current_node_param(2, param, 0.0) - expected).abs() < 1e-6);
            assert_eq!(saved.same_content(&app.capture_session("Now").unwrap()), action == "undo");
        }
        app.bus.as_ref().unwrap().lock().unwrap().send(Command::NoteOff {
            source: SourceId::Keys,
            channel: 0,
            note: 62,
        });
        engine.render(&mut block, 2);
        assert!(engine.note_log.iter().any(|&(_, n, down)| n == 62 && !down));
    }

    #[test]
    fn invalid_edits_do_not_consume_history_and_a_mixed_job_uses_a_snapshot() {
        let mut app = DemoApp::new_with_sink(None);
        assert!(app.exec_tool("set_param", &json!({"node":2,"name":"UNKNOWN","value":0.1})).starts_with("error"));
        assert!(app.undo_past.is_empty());
        let before = app.current_node_param(2, crate::engine::P_MIX, 0.0);
        app.exec_tool("set_param", &json!({"node":2,"name":"MIX","value":0.85}));
        app.exec_tool("set_rig_mix", &json!({"rig":0,"vol":0.3}));
        assert!(matches!(app.undo_past.as_slice(), [UndoStep::Rack(_)]));
        app.undo_agent(true).unwrap();
        assert_eq!(app.rig_mix[0].vol, 1.0);
        assert_eq!(app.current_node_param(2, crate::engine::P_MIX, 0.0), before);
    }
}

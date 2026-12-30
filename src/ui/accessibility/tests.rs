//! Exercise the real frame and raw-input hook. No pointer events, synthetic
//! clicks, widget focus requests or direct view changes are used by the walk.
use super::*;

struct Keyboard {
    app: DemoApp,
    ctx: egui::Context,
    size: Vec2,
    time: f64,
}

impl Keyboard {
    fn new(scale: f32) -> Self {
        let mut app = DemoApp::new_with_sink(None);
        app.plugins_loaded = true;
        app.songs.change_dir(app.rig_presets_dir.join("songs"));
        app.sessions_dir_override = Some(app.rig_presets_dir.join("sessions"));
        app.ui_scale_pref = Some(scale);
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        ctx.enable_accesskit();
        let size = Vec2::new(1280.0, 800.0) / scale;
        let mut k = Self { app, ctx, size, time: 0.0 };
        for _ in 0..4 {
            k.frame(vec![]);
        }
        assert_eq!(k.ctx.pixels_per_point(), scale);
        k
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += 0.05;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, self.size));
        raw.time = Some(self.time);
        raw.events = events;
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut raw);
        let mut out = self.ctx.run_ui(raw, |ui| self.app.frame_ui(ui));
        out.textures_delta.clear();
        out
    }

    fn key(&mut self, key: Key, mods: Modifiers, pressed: bool) {
        self.frame(vec![
            egui::Event::ModifiersChanged(mods),
            egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods },
        ]);
    }

    fn tap(&mut self, key: Key, mods: Modifiers) {
        self.key(key, mods, true);
        self.key(key, mods, false);
        self.frame(vec![egui::Event::ModifiersChanged(Modifiers::NONE)]);
    }

    fn focus(&self) -> Option<Id> {
        self.ctx.memory(|m| m.focused())
    }

    fn tab_to(&mut self, id: Id) {
        let mut seen = std::collections::HashSet::new();
        while self.focus() != Some(id) {
            assert!(seen.insert(self.focus()), "Tab never reached {id:?} after {} stops", seen.len());
            assert!(seen.len() < 256);
            self.tap(Key::Tab, Modifiers::NONE);
        }
        let response = self.ctx.read_response(id).unwrap();
        assert!(response.interact_rect.is_positive(), "invisible keyboard target {id:?}: {response:?}");
    }

    fn assert_ring(&mut self) {
        let out = self.frame(vec![]);
        let id = self.focus().expect("keyboard focus");
        let rect = self.ctx.read_response(id).unwrap().interact_rect;
        assert!(rect.is_positive() && self.ctx.content_rect().contains(rect.center()), "{id:?} {rect:?}");
        assert!(
            out.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r)
            if r.stroke == Stroke::new(2.0, theme::CREAM) && r.rect.contains(rect.center()))),
            "no visible focus ring at {rect:?}"
        );
    }

    fn tab_into(&mut self, area: Rect) {
        let mut seen = std::collections::HashSet::new();
        loop {
            let current = self.focus();
            if let Some(r) = current.and_then(|id| self.ctx.read_response(id)) {
                if r.interact_rect.is_positive() && area.contains(r.interact_rect.center()) {
                    self.assert_ring();
                    break;
                }
            }
            assert!(
                seen.insert(current) && seen.len() < 256,
                "Tab never reached {:?} content at {area:?} after {} stops",
                self.app.stage_view,
                seen.len()
            );
            self.tap(Key::Tab, Modifiers::NONE);
        }
    }

    fn tab_to_label(&mut self, role: Role, label: &str) {
        let mut seen = std::collections::HashSet::new();
        loop {
            let current = self.focus();
            if let Some(id) = current {
                let tree = self.frame(vec![]).platform_output.accesskit_update.unwrap();
                if tree.nodes.iter().any(|(target, node)| {
                    *target == id.accesskit_id() && node.role() == role && node.label() == Some(label)
                }) {
                    self.assert_ring();
                    return;
                }
            }
            assert!(
                seen.insert(current) && seen.len() < 256,
                "Tab never reached {role:?} {label:?} after {} stops",
                seen.len()
            );
            self.tap(Key::Tab, Modifiers::NONE);
        }
    }

    fn knob(&self) -> (usize, usize, Id) {
        self.app
            .units
            .iter()
            .enumerate()
            .find_map(|(u, unit)| {
                if !self.app.visible(u) {
                    return None;
                }
                unit.knobs
                    .iter()
                    .enumerate()
                    .find(|(_, k)| !k.hidden && k.steps == 0 && k.param.is_some() && k.value > 0.02)
                    .map(|(i, _)| (u, i, rack_id(unit.node_id).with(("knob", i))))
            })
            .expect("demo has a continuous knob")
    }
}

#[test]
fn keyboard_walks_all_views_dock_and_locked_show_at_normal_and_double_scale() {
    for scale in [1.0, 2.0] {
        let mut k = Keyboard::new(scale);
        k.tap(Key::K, Modifiers::COMMAND);
        assert!(enabled(&k.ctx));
        for (key, view) in [
            (Key::Num1, StageView::Songs),
            (Key::Num2, StageView::Setlist),
            (Key::Num3, StageView::Instruments),
            (Key::Num4, StageView::Mixer),
            (Key::Num5, StageView::Matrix),
            (Key::Num6, StageView::Plugins),
            (Key::Num7, StageView::Settings),
            (Key::Num8, StageView::Sessions),
            (Key::Num9, StageView::Rack),
        ] {
            k.tap(key, Modifiers::COMMAND);
            assert_eq!(k.app.stage_view, view);
            k.assert_ring();
            let first = k.focus();
            k.tap(Key::Tab, Modifiers::NONE);
            assert_ne!(k.focus(), first);
            k.assert_ring();
            k.tap(Key::Tab, Modifiers::SHIFT);
            assert_eq!(k.focus(), first);
            assert_eq!(k.app.stage_view, view, "traversal left {view:?}");
            assert!(
                k.app.settings_btn_rect.right() <= k.size.x + 0.5,
                "settings outside the viewport at {scale}×: {:?}",
                k.app.settings_btn_rect
            );
            assert!(!k.app.dock_group_rect.intersects(k.app.rack_lock_btn_rect), "dock overlaps the lock at {scale}×");
            k.tab_into(k.app.stage_rect);
            // Text fields keep command shortcuts while they have focus.
            // Leave them by keyboard before trying to change workspaces.
            for _ in 0..10 {
                if !k.ctx.text_edit_focused() {
                    break;
                }
                k.tap(Key::Tab, Modifiers::NONE);
            }
        }
        k.tap(Key::V, Modifiers::NONE);
        assert!(k.app.keyboard_open());
        k.tab_into(k.app.dock_rect);
        k.tap(Key::V, Modifiers::NONE);
        assert!(!k.app.keyboard_open());
        k.tap(Key::F2, Modifiers::NONE);
        assert!(k.app.show_mode.is_some());
        k.tap(Key::Num1, Modifiers::COMMAND);
        assert!(k.app.show_mode.is_some());
        assert_eq!(k.app.stage_view, StageView::Rack, "Show locks the underlying workspace");
        k.tap(Key::Tab, Modifiers::NONE);
        k.assert_ring();
        k.key(Key::Escape, Modifiers::NONE, true);
        for _ in 0..50 {
            k.frame(vec![]);
        }
        k.key(Key::Escape, Modifiers::NONE, false);
        assert!(k.app.show_mode.is_none());
    }
}

#[test]
fn keyboard_focus_activates_buttons_and_edits_real_knobs_without_playback_or_flip() {
    let mut k = Keyboard::new(2.0);
    k.tap(Key::K, Modifiers::COMMAND);
    let nav = k.app.nav_open;
    k.tap(Key::Enter, Modifiers::NONE);
    assert_ne!(k.app.nav_open, nav);
    assert!(k.app.quick_add.is_none());
    k.tap(Key::Space, Modifiers::NONE);
    assert_eq!(k.app.nav_open, nav);
    assert!(!k.app.playing);
    k.tap(Key::Num9, Modifiers::COMMAND);
    let (u, i, id) = k.knob();
    let value = k.app.units[u].knobs[i].value;
    k.tab_to(id);
    k.assert_ring();
    k.tap(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(k.focus(), Some(id));
    assert!((k.app.units[u].knobs[i].value - (value - 0.01)).abs() < 1e-5);
    assert!(!k.app.flipping);
    k.tap(Key::L, Modifiers::COMMAND);
    k.tap(Key::ArrowUp, Modifiers::NONE);
    assert!((k.app.units[u].knobs[i].value - (value - 0.01)).abs() < 1e-5, "edit lock was bypassed");
    k.tap(Key::L, Modifiers::COMMAND);
    k.tap(Key::K, Modifiers::COMMAND);
    assert!(!enabled(&k.ctx));
    k.tap(Key::Tab, Modifiers::NONE);
    assert_eq!(k.app.flip_to, Side::Back, "play-mode Tab still flips");
}

#[test]
fn rack_controls_publish_semantics_and_handle_accesskit_without_keyboard_mode() {
    let mut k = Keyboard::new(1.0);
    let (u, i, id) = k.knob();
    let out = k.frame(vec![]);
    let update = out.platform_output.accesskit_update.expect("AccessKit tree");
    let node = update.nodes.iter().find(|(target, _)| *target == id.accesskit_id()).expect("rack knob exposed");
    assert_eq!(node.1.role(), Role::Slider);
    assert!(node.1.label().unwrap().contains(&k.app.units[u].knobs[i].label));
    assert!(node.1.supports_action(Action::SetValue));
    let event = |v| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            target_node: id.accesskit_id(),
            target_tree: TreeId::ROOT,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(v)),
        })
    };
    k.frame(vec![event(0.375)]);
    assert_eq!(k.app.units[u].knobs[i].value, 0.375);
    k.frame(vec![event(f64::NAN)]);
    assert_eq!(k.app.units[u].knobs[i].value, 0.375);
    k.frame(vec![event(1.5)]);
    assert_eq!(k.app.units[u].knobs[i].value, 1.0);
    assert!(!enabled(&k.ctx));
    k.frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
        target_node: id.accesskit_id(),
        target_tree: TreeId::ROOT,
        action: Action::Focus,
        data: None,
    })]);
    assert_eq!(k.focus(), Some(id));
    k.assert_ring();
    k.tap(Key::Tab, Modifiers::NONE);
    assert_ne!(k.focus(), Some(id));
    assert!(!k.app.flipping);
}

#[test]
fn compact_delay_preserves_all_hit_targets_switch_and_keyboard_reordering() {
    let mut k = Keyboard::new(2.0);
    k.tap(Key::K, Modifiers::COMMAND);
    k.tap(Key::Num9, Modifiers::COMMAND);
    let before = k.app.stack_cols.clone();
    let delay = before[0][1];
    let node = k.app.units[delay].node_id;
    let ping = k.app.units[delay].knob_index("PING").unwrap();
    let width = k.app.unit_rects[delay].width();
    assert!((DELAY_ROW_W..=170.0).contains(&width), "expected a compact Delay face: {width}");
    for (index, label) in ["TIME", "MIX", "PING"].iter().enumerate() {
        let id = rack_id(node).with(("knob", index));
        k.tab_to(id);
        k.assert_ring();
        let center = k.app.knob_center(delay, index);
        for dx in [-KNOB_HIT_RADIUS + 0.5, 0.0, KNOB_HIT_RADIUS - 0.5] {
            let point = k.app.xf.screen(center + Vec2::new(dx, 0.0));
            assert!(
                matches!(k.app.hit_test(point), Hit::Knob { unit, idx } if unit == delay && idx == index),
                "{label} hit target at {point:?}"
            );
        }
    }
    assert_eq!(k.app.units[delay].knobs[ping].value, 0.0);
    k.tap(Key::Enter, Modifiers::NONE);
    assert_eq!(k.app.units[delay].knobs[ping].value, 1.0);
    k.tap(Key::Space, Modifiers::NONE);
    assert_eq!(k.app.units[delay].knobs[ping].value, 0.0);
    k.tab_to(rack_id(node).with("unit"));
    k.tap(Key::ArrowUp, Modifiers::ALT);
    assert_eq!(k.app.stack_cols[0][0], delay);
    k.tap(Key::Z, Modifiers::COMMAND);
    assert_eq!(k.app.stack_cols, before);
}

#[test]
fn keyboard_can_patch_and_cancel_between_named_compatible_jacks() {
    let mut k = Keyboard::new(2.0);
    k.tap(Key::K, Modifiers::COMMAND);
    k.tap(Key::Num9, Modifiers::COMMAND);
    k.tap(Key::Tab, Modifiers::COMMAND);
    for _ in 0..20 {
        k.frame(vec![]);
    }
    assert_eq!(k.app.side, Side::Back);
    let (cable, a, b) = k
        .app
        .cables
        .iter()
        .find_map(|c| {
            if c.dying >= 0.0 || !k.app.visible(c.src) || !k.app.visible(c.dst) {
                return None;
            }
            let jack_id = |unit: usize, dir, port| {
                let u = &k.app.units[unit];
                Some(rack_id(u.node_id).with(("jack", u.jack_index(dir, port)?)))
            };
            Some((c.id, jack_id(c.src, Dir::Out, c.src_port)?, jack_id(c.dst, Dir::In, c.dst_port)?))
        })
        .expect("demo has a connection");
    let count = k.app.cables.iter().filter(|c| c.dying < 0.0).count();
    k.tab_to(a);
    k.tap(Key::Enter, Modifiers::NONE);
    assert!(k.app.pending.is_some());
    k.tap(Key::Escape, Modifiers::NONE);
    assert!(k.app.pending.is_none());
    k.tab_to(a);
    k.tap(Key::Enter, Modifiers::NONE);
    k.tab_to(b);
    k.tap(Key::Enter, Modifiers::NONE);
    assert!(k.app.pending.is_none());
    assert_eq!(k.app.cables.iter().filter(|c| c.dying < 0.0).count(), count, "duplicates refused");
    k.tab_to(cable_id(cable));
    k.assert_ring();
    assert_eq!(k.app.selected, Some(cable));
    k.tap(Key::Delete, Modifiers::NONE);
    assert_eq!(k.app.cables.iter().filter(|c| c.dying < 0.0).count(), count - 1);
    k.tab_to(a);
    k.tap(Key::Enter, Modifiers::NONE);
    k.tab_to(b);
    k.tap(Key::Enter, Modifiers::NONE);
    assert!(k.app.pending.is_none());
    assert_eq!(k.app.cables.iter().filter(|c| c.dying < 0.0).count(), count, "restored the original patch");
}

#[test]
fn navigation_traverses_rack_file_dialog_buttons_without_stealing_text_focus() {
    let mut k = Keyboard::new(2.0);
    k.tap(Key::K, Modifiers::COMMAND);
    k.tap(Key::Num9, Modifiers::COMMAND);
    k.tap(Key::S, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(k.app.save_rig_dialog.is_some());
    assert!(k.ctx.text_edit_focused());
    k.tap(Key::Tab, Modifiers::NONE);
    assert!(!k.ctx.text_edit_focused(), "Save should now have focus");
    k.assert_ring();
    let save = k.focus();
    k.tap(Key::Tab, Modifiers::NONE);
    assert_ne!(k.focus(), save);
    assert!(!k.ctx.text_edit_focused(), "Cancel should now have focus");
    k.assert_ring();
    k.tap(Key::Enter, Modifiers::NONE);
    assert!(k.app.save_rig_dialog.is_none());
    k.tap(Key::O, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(k.app.load_rig_dialog.is_some());
    k.tap(Key::Escape, Modifiers::NONE);
    assert!(k.app.load_rig_dialog.is_none());
    assert_eq!(k.app.stage_view, StageView::Rack);
}

#[test]
fn keyboard_context_menu_opens_at_the_anchor_and_closes_after_selection() {
    let ctx = egui::Context::default();
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 400.0))),
            events,
            ..Default::default()
        };
        let (mut picked, mut menu) = (false, None);
        let mut out = ctx.run_ui(input, |ui| {
            let anchor = ui.button("Saved rack");
            menu = Some(anchor.id.with("context_menu"));
            theme::Dropdown::new("context-menu", "").show_context_menu(&anchor, |menu| {
                picked |= menu.item(false, "Replace active rack");
            });
        });
        out.textures_delta.clear();
        (picked, egui::Popup::is_id_open(&ctx, menu.unwrap()))
    };
    frame(vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(frame(vec![key(Key::F10, Modifiers::SHIFT)]), (false, true));
    assert_eq!(frame(vec![key(Key::Tab, Modifiers::NONE)]), (false, true));
    assert_eq!(frame(vec![key(Key::Enter, Modifiers::NONE)]), (true, false));
}

#[test]
fn keyboard_scrolls_to_the_scale_selector_with_the_rail_open_at_double_scale() {
    let mut k = Keyboard::new(2.0);
    k.tap(Key::K, Modifiers::COMMAND);
    if !k.app.nav_open {
        k.tap(Key::Q, Modifiers::NONE);
    }
    k.tap(Key::Num7, Modifiers::COMMAND);
    assert!(k.app.nav_open);
    k.tab_to_label(Role::Tab, "Plugins");
    k.tab_to_label(Role::Tab, "Display");
    k.tap(Key::Enter, Modifiers::NONE);
    assert_eq!(k.app.settings_page, SettingsPage::Display);
    k.tab_to_label(Role::ComboBox, "2.00×");
    k.tap(Key::Enter, Modifiers::NONE);
    k.tab_to_label(Role::MenuItem, "2.00×");
    k.tap(Key::Escape, Modifiers::NONE);
    assert_eq!(k.app.stage_view, StageView::Settings);
    assert_eq!(k.ctx.pixels_per_point(), 2.0);
}

#[test]
fn keyboard_opens_a_unit_menu_and_copies_settings_without_a_pointer() {
    let mut k = Keyboard::new(2.0);
    k.tap(Key::K, Modifiers::COMMAND);
    k.tap(Key::Num9, Modifiers::COMMAND);
    let (u, _, _) = k.knob();
    let node = k.app.units[u].node_id;
    k.tab_to(rack_id(node).with("unit"));
    k.tap(Key::F10, Modifiers::SHIFT);
    assert_eq!(k.app.unit_menu.as_ref().map(|m| m.node), Some(node));
    k.tab_to_label(Role::MenuItem, "Copy settings");
    k.tap(Key::Enter, Modifiers::NONE);
    assert!(k.app.unit_menu.is_none());
    assert!(k.app.unit_clipboard.is_some());
}

#[test]
fn keyboard_tab_stops_remain_visible_through_long_lists_and_menus_at_double_scale() {
    let mut hidden = Vec::new();
    for (name, shortcut) in [
        ("songs", Key::Num1),
        ("setlist", Key::Num2),
        ("instruments", Key::Num3),
        ("mixer", Key::Num4),
        ("matrix", Key::Num5),
        ("plugins", Key::Num6),
        ("settings", Key::Num7),
        ("sessions", Key::Num8),
        ("rack", Key::Num9),
        ("dock", Key::V),
        ("show", Key::F2),
        ("unit menu", Key::F10),
    ] {
        let mut k = Keyboard::new(2.0);
        k.tap(Key::K, Modifiers::COMMAND);
        match shortcut {
            Key::F10 => {
                k.tap(Key::Num9, Modifiers::COMMAND);
                let node = k.app.units[k.app.stack_cols[0][1]].node_id;
                k.tab_to(rack_id(node).with("unit"));
                k.tap(Key::F10, Modifiers::SHIFT);
                assert!(k.app.unit_menu.is_some());
            }
            Key::F2 | Key::V => k.tap(shortcut, Modifiers::NONE),
            key => k.tap(key, Modifiers::COMMAND),
        }
        for mods in [Modifiers::NONE, Modifiers::SHIFT] {
            // Repeat in reverse without a screen reader attached. Keyboard
            // scrolling and focus must work independently of the platform tree.
            if mods.shift {
                k.ctx.disable_accesskit();
            }
            let mut seen = std::collections::HashSet::new();
            loop {
                k.tap(Key::Tab, mods);
                let out = k.frame(vec![]);
                let Some(id) = k.focus() else { break };
                if !seen.insert(id) {
                    break;
                }
                assert!(seen.len() < 256);
                let response = k.ctx.read_response(id).expect("Tab target");
                let visible = response.interact_rect.intersect(k.ctx.content_rect());
                if !visible.is_positive() {
                    let label = out
                        .platform_output
                        .accesskit_update
                        .as_ref()
                        .and_then(|tree| tree.nodes.iter().find(|(target, _)| *target == id.accesskit_id()))
                        .and_then(|(_, n)| n.label().or(n.value()));
                    hidden.push(format!(
                        "{name} {mods:?} {id:?}: {label:?} at {:?}, clipped to {visible:?}",
                        response.rect
                    ));
                }
            }
            assert!(!seen.is_empty(), "No keyboard stops on {name} via {mods:?}");
        }
    }
    assert!(hidden.is_empty(), "Hidden Tab stops at 200%\n{}", hidden.join("\n"));
}

#[test]
fn rack_model_switch_uses_keyboard_and_accesskit_even_when_locked() {
    use crate::host::sandbox::{model, spawn_sandboxed_clap, SANDBOX_TEST_PLUGIN_ID};
    let mut k = Keyboard::new(1.0);
    k.tap(Key::K, Modifiers::COMMAND);
    k.tap(Key::Num9, Modifiers::COMMAND);
    let u = k.app.units.iter().position(|u| matches!(u.node_kind, UnitKind::Clap)).unwrap();
    let node = k.app.units[u].node_id;
    let (voice, mut worker) = spawn_sandboxed_clap(48000.0, SANDBOX_TEST_PLUGIN_ID, None).unwrap();
    assert!(worker.model.is_none(), "regular workers keep the original display");
    let (client, _peer) = model::fixture();
    worker.model = Some(client);
    k.app._surge_main = vec![HostedClapMain::Sandbox(worker)];
    k.app.clap_slot_map = vec![Some(0)];
    k.app.clap_voice_ids = vec![voice.voice_id()];
    k.app.surge_controllers = vec![voice.controller()];
    k.app.clap_plugin_ids = vec![k.app.base_graph.node(node).unwrap().kind.voice_plugin_key().unwrap()];
    k.app.rack_locked = true;
    k.frame(vec![]);
    let radio = |i: usize| rack_id(node).with(("display", i));
    assert!(k.app.model_tabs(u).unwrap().1, "new instruments show Model without a click");
    let full = k.app.model_face_height(u, 1176.0, 850.0).unwrap();
    assert!(full >= 530.0, "a wide face fits the full model above its knobs");
    assert!(k.app.model_face_height(u, 1176.0, 450.0).unwrap() < full);
    k.app.side = Side::Back;
    assert!(k.app.model_face_height(u, 1176.0, 850.0).is_none());
    k.app.side = Side::Front;
    let tabs = k.app.model_tabs(u).unwrap().0;
    for tab in tabs {
        let s = k.app.xf.screen(tab.center().to_vec2());
        assert!(matches!(k.app.hit_test(s), Hit::Unit(i) if i == u));
    }
    k.tab_to(radio(1));
    k.assert_ring();
    k.tap(Key::Space, Modifiers::NONE);
    assert!(k.app.model_tabs(u).unwrap().1);
    let tree = k.frame(vec![]).platform_output.accesskit_update.unwrap();
    let mode = tree.nodes.iter().find(|(id, _)| *id == radio(1).accesskit_id()).unwrap();
    assert_eq!(mode.1.role(), Role::RadioButton);
    assert!(mode.1.supports_action(Action::Click));
    assert!(mode.1.label().unwrap().ends_with("Model"));
    k.frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
        target_node: radio(0).accesskit_id(),
        target_tree: TreeId::ROOT,
        action: Action::Click,
        data: None,
    })]);
    assert!(!k.app.model_tabs(u).unwrap().1);
    assert!(k.app.model_face_height(u, 1176.0, 850.0).is_none());
    assert!(k.app.rack_locked && !k.app.editor_open);
    k.app.clap_plugin_ids[0] = "org.kabelsalat.stale".into();
    assert!(k.app.model_tabs(u).is_none());
}

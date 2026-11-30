//! Rack stacks: a rack's units arranged in stacks (columns) and a joint row
//! under them, remembered by the rack through sessions, undo and saved racks.

use super::*;
use crate::session::UnitPlace;

/// The default rack: Keys | [Surge A, Delay A] [Surge B, Delay B] | Master.
fn app() -> DemoApp {
    let mut app = DemoApp::new_with_sink(None);
    app.layout(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0)));
    app
}

fn relayout(app: &mut DemoApp) {
    app.layout(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0)));
}

/// A rack-local point at the bottom edge of the rack, under column `j`.
fn bottom_of(app: &DemoApp, j: usize) -> Vec2 {
    Vec2::new(app.col_x[j], app.rack_chrome.pad + app.stack_tall_h + 4.0)
}

fn node(app: &DemoApp, u: usize) -> u32 {
    app.units[u].node_id
}

fn unit_of(app: &DemoApp, node: u32) -> usize {
    app.units.iter().position(|u| u.node_id == node).unwrap()
}

#[test]
fn a_unit_dropped_at_the_bottom_joins_the_joint_row_under_every_stack() {
    let mut app = app();
    let (surge_a, delay_a) = (app.stack_cols[0][0], app.stack_cols[0][1]);
    let delay_b = app.stack_cols[1][1];
    let rows_before = app.layout_rows;
    app.drop_unit(delay_a, bottom_of(&app, 0));
    relayout(&mut app);
    assert_eq!(app.joint_units, vec![delay_a], "Delay A is in the joint row");
    assert_eq!(app.stack_cols.len(), 2, "both stacks stay");
    assert_eq!(app.stack_cols[0], vec![surge_a]);
    assert_eq!(app.layout_rows, rows_before + 1, "the joint row is one more row");
    let joint = app.unit_rects[delay_a];
    for &u in app.stack_cols.iter().flatten() {
        assert!(app.unit_rects[u].bottom() < joint.top(), "stack unit {u} sits above the joint row");
    }
    let (x0, w) = app.mid_span;
    assert!((joint.left() - x0).abs() < 0.5 && (joint.width() - w).abs() < 0.5,
        "a lone joint unit spans every stack: {joint:?} vs {x0}+{w}");
    let keys = app.unit_rects[app.keys_unit.unwrap()];
    let master = app.unit_rects[app.master_unit.unwrap()];
    assert!(keys.right() < joint.left() && joint.right() < master.left(), "between Keys and Master");
    assert!((keys.bottom() - joint.bottom()).abs() < 0.5, "Keys and Master keep the full height");
    // The second joint unit shares the row, in the order dropped.
    let to = Vec2::new(joint.right() - 4.0, joint.center().y);
    app.drop_unit(delay_b, to);
    relayout(&mut app);
    assert_eq!(app.joint_units, vec![delay_a, delay_b]);
    let (a, b) = (app.unit_rects[delay_a], app.unit_rects[delay_b]);
    assert!(a.right() < b.left() && (a.top() - b.top()).abs() < 0.5, "side by side: {a:?} {b:?}");
    assert!(app.unit_places.iter().any(|p| p.node == node(&app, delay_b) && p.joint()));
}

#[test]
fn beside_the_outer_stacks_a_unit_opens_a_new_stack_and_undo_takes_it_back() {
    let mut app = app();
    let delay_b = app.stack_cols[1][1];
    let master = app.unit_rects[app.master_unit.unwrap()];
    app.drop_unit(delay_b, master.center().to_vec2());
    relayout(&mut app);
    assert_eq!(app.stack_cols.len(), 3, "a third stack: {:?}", app.stack_cols);
    assert_eq!(app.stack_cols[2], vec![delay_b]);
    let keys = app.unit_rects[app.keys_unit.unwrap()];
    let surge_a = app.stack_cols[0][0];
    app.drop_unit(surge_a, keys.center().to_vec2());
    relayout(&mut app);
    assert_eq!(app.stack_cols[0], vec![surge_a], "a new first stack");
    assert_eq!(app.stack_cols.len(), 4);
    app.undo_agent(true).unwrap();
    app.undo_agent(true).unwrap();
    relayout(&mut app);
    assert_eq!(app.stack_cols.len(), 2, "undo restores the two chains: {:?}", app.stack_cols);
    assert!(app.joint_units.is_empty());
}

#[test]
fn the_arrangement_survives_a_rebuild_a_reload_and_a_session_file() {
    let mut app = app();
    let delay_a = app.stack_cols[0][1];
    let delay_b = app.stack_cols[1][1];
    let surge_b = app.stack_cols[1][0];
    app.drop_unit(delay_a, bottom_of(&app, 0));
    relayout(&mut app);
    // Surge B on top of Surge A's stack.
    let top_of_0 = Vec2::new(app.col_x[0], app.rack_chrome.pad + 4.0);
    app.drop_unit(surge_b, top_of_0);
    relayout(&mut app);
    let want_cols: Vec<Vec<u32>> = app.stack_cols.iter().map(|c| c.iter().map(|&u| node(&app, u)).collect()).collect();
    let want_joint: Vec<u32> = app.joint_units.iter().map(|&u| node(&app, u)).collect();
    assert_eq!(want_joint, vec![node(&app, delay_a)]);
    assert_eq!(app.stack_cols[0][0], surge_b, "Surge B leads stack 1: {:?}", app.stack_cols);
    let names = |app: &DemoApp| -> (Vec<Vec<u32>>, Vec<u32>) {
        (app.stack_cols.iter().map(|c| c.iter().map(|&u| node(app, u)).collect()).collect(),
         app.joint_units.iter().map(|&u| node(app, u)).collect())
    };
    // An engine adoption rebuilds the rack from its graph (rule 15): same layout.
    let g = app.base_graph.clone();
    app.build_rack(&g, &[]);
    assert_eq!(names(&app), (want_cols.clone(), want_joint.clone()), "a rebuild keeps it");
    // The session holds it, and a fresh app loads it.
    let s = app.capture_session("stacks").unwrap();
    assert!(!s.places().is_empty());
    let dir = std::env::temp_dir().join(format!("ksalat-stacks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let pkg = dir.join("stacks.ksalat");
    s.save(&pkg).unwrap();
    let back = crate::session::Session::load(&pkg).unwrap();
    assert_eq!(back.places(), s.places(), "the file keeps every place");
    let mut fresh = DemoApp::new_with_sink(None);
    fresh.apply_session(&back).unwrap();
    assert_eq!(names(&fresh), (want_cols, want_joint), "a reload keeps it");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = delay_b;
}

#[test]
fn a_saved_rack_brings_its_layout_into_a_new_rack_slot() {
    let mut app = app();
    let delay_a = app.stack_cols[0][1];
    app.drop_unit(delay_a, bottom_of(&app, 0));
    let joint_name = app.units[delay_a].name.clone();
    let dir = DemoApp::default_rig_presets_dir();
    app.save_rig_preset_to_dir(&dir, 0, "Stage").unwrap();
    let slot = app.load_rig_preset_from_dir(&dir, "Stage", None).unwrap();
    assert_eq!(app.rig_count(), 2);
    app.set_active_rig(slot);
    relayout(&mut app);
    assert_eq!(app.joint_units.len(), 1, "the loaded rack has its joint row");
    let ju = app.joint_units[0];
    assert_eq!(app.units[ju].name, joint_name);
    assert_eq!(app.units[ju].rig as usize, slot);
    // And the first rack kept its own.
    app.set_active_rig(0);
    assert_eq!(app.joint_units, vec![delay_a]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unplaced_unit_follows_the_unit_above_it_in_its_chain() {
    let mut app = app();
    let (surge_a, delay_a) = (app.stack_cols[0][0], app.stack_cols[0][1]);
    let (surge_b, delay_b) = (app.stack_cols[1][0], app.stack_cols[1][1]);
    // Only Surge A is placed, in column 1 (after Surge B's column 0):
    // Delay A (unplaced) follows it; Surge B and Delay B open a column.
    app.unit_places = vec![
        UnitPlace { node: node(&app, surge_b), col: Some(0), row: 0 },
        UnitPlace { node: node(&app, surge_a), col: Some(1), row: 0 },
    ];
    app.compute_groups();
    assert_eq!(app.stack_cols, vec![vec![surge_b, delay_b], vec![surge_a, delay_a]],
        "placed order, unplaced units after their chain's unit above");
    // A place whose unit is gone changes nothing.
    app.unit_places.push(UnitPlace { node: 9999, col: None, row: 0 });
    app.compute_groups();
    assert!(app.joint_units.is_empty());
    let _ = unit_of(&app, node(&app, surge_a));
}

#[test]
fn the_unit_menu_moves_a_unit_into_the_joint_row_and_back_and_resets_the_layout() {
    let mut app = app();
    let delay_a = app.stack_cols[0][1];
    app.toggle_joint(delay_a);
    assert_eq!(app.joint_units, vec![delay_a]);
    assert!(app.rack_arranged());
    app.toggle_joint(delay_a);
    assert!(app.joint_units.is_empty());
    assert_eq!(app.stack_cols.last(), Some(&vec![delay_a]), "back as a stack of its own");
    app.reset_arrangement();
    assert!(!app.rack_arranged());
    assert_eq!(app.stack_cols.len(), 2, "the chains again: {:?}", app.stack_cols);
    assert_eq!(app.stack_cols[0][1], delay_a);
}

#[test]
fn a_locked_rack_offers_no_layout_moves() {
    let mut app = app();
    app.set_rack_locked(true);
    let delay_a = app.stack_cols[0][1];
    // The Ctrl-drag is blocked at the input (rack lock); the menu hides the
    // rows, which the menu test below checks through real frames.
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    app.unit_menu = Some(UnitMenu { node: node(&app, delay_a), pos: Pos2::new(300.0, 300.0), side: Side::Front });
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0)));
    let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
    out.textures_delta.clear();
    assert!(!app.unit_menu_row_rects.iter().any(|(k, _)| k == "joint" || k == "reset_layout"),
        "no layout rows while locked: {:?}", app.unit_menu_row_rects.iter().map(|(k, _)| k).collect::<Vec<_>>());
}

#[test]
fn the_unit_menu_shows_the_joint_row_entry_on_an_unlocked_rack() {
    let mut app = app();
    let delay_a = app.stack_cols[0][1];
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut keys = Vec::new();
    for i in 0..3 {
        app.unit_menu = Some(UnitMenu { node: node(&app, delay_a), pos: Pos2::new(300.0, 300.0), side: Side::Front });
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0)));
        raw.time = Some(1.0 + i as f64);
        let mut out = ctx.run_ui(raw, |ui| app.frame_ui(ui));
        out.textures_delta.clear();
        keys = app.unit_menu_row_rects.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
    }
    assert!(keys.iter().any(|k| k == "joint"), "menu rows: {keys:?}");
    assert!(!keys.iter().any(|k| k == "reset_layout"), "nothing to reset yet: {keys:?}");
}

/// `KABELSALAT_SHOTS=<dir> cargo test --bin kabelsalat rack_stacks_shots -- --ignored`:
/// the default rack with a joint row, front and back, and with three
/// stacks; one fresh app per image (rule 148).
#[test]
#[ignore]
fn rack_stacks_shots() {
    let Ok(dir) = std::env::var("KABELSALAT_SHOTS") else { return };
    let dir = std::path::PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir);
    // Delay A in the joint row under both stacks; Delay B stays under Surge B.
    // With `three`, Delay B opens a third stack of its own.
    let arranged = |three: bool| {
        let mut app = app();
        let delay_a = app.stack_cols[0][1];
        let delay_b = app.stack_cols[1][1];
        app.drop_unit(delay_a, bottom_of(&app, 0));
        relayout(&mut app);
        if three {
            let master = app.unit_rects[app.master_unit.unwrap()];
            app.drop_unit(delay_b, master.center().to_vec2());
            relayout(&mut app);
        }
        app
    };
    let size = Vec2::new(1280.0, 800.0);
    super::offline_shots::shot(&mut app(), size, &dir.join("stacks-before.png"));
    super::offline_shots::shot(&mut arranged(false), size, &dir.join("stacks-joint-front.png"));
    let mut back = arranged(false);
    back.side = Side::Back;
    super::offline_shots::shot(&mut back, size, &dir.join("stacks-joint-back.png"));
    super::offline_shots::shot(&mut arranged(true), size, &dir.join("stacks-three.png"));
    super::offline_shots::shot(&mut arranged(false), Vec2::new(781.0, 950.0), &dir.join("stacks-joint-781.png"));
}

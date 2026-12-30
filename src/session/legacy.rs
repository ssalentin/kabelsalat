//! Settings written by the 0.2–0.4 UI and retired with the old mixer.
//! Never select a physical output by its name on a different computer.
use super::SessionFile;
use crate::control::{OutChannels, OutRoute, OutSource, SendSource};
use anyhow::{ensure, Result};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct MasterTarget {
    lufs: Option<f32>,
    gain_db: f32,
    #[serde(default)]
    guard_db: f32,
    // before_lufs, last_point and limited were meter history only.
}

#[derive(Deserialize)]
pub(super) struct BusOut {
    bus: SendSource,
    sink: String,
}

impl SessionFile {
    pub(super) fn migrate_outputs(&mut self) -> Result<Vec<String>> {
        let mut warnings = Vec::new();
        if let Some(target) = &self.master_target {
            if target.lufs.is_some() || target.gain_db != 0.0 || target.guard_db != 0.0 {
                warnings.push(
                    "The saved loudness target and trim are no longer applied. Check the Master out level.".into(),
                );
            }
        }
        for old in &self.bus_outs {
            if old.sink.is_empty() {
                continue;
            }
            let source = OutSource::Bus(old.bus);
            // Never replace an explicit assignment on the selected interface.
            if self.out_routes.iter().any(|r| r.source == source) {
                continue;
            }
            let label = match old.bus {
                SendSource::Rig(r) => format!("Rack {}", usize::from(r) + 1),
                SendSource::Node(id) => format!("Aux bus {id}"),
            };
            // These buses used to bypass Master out. Dropping their old
            // routes would send a monitor mix into the main speakers.
            ensure!(
                self.out_routes.len() < crate::engine::MAX_OUT_ROUTES,
                "No free stage output slot for {label}. The saved separate audio device is no longer supported."
            );
            self.out_routes.push(OutRoute {
                source,
                to: OutChannels {
                    mono: true,
                    level: 0.0,
                    ..OutChannels::MAIN
                },
            });
            warnings.push(format!(
                "{label} used a separate audio device. Its output is muted. Choose a channel and level in Stage outputs."
            ));
        }
        Ok(warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{
        command_bus, name_bytes, AudioInChannel, Command, Graph, NodeKind, PortKind, PortRef,
    };
    use crate::session::{tests::test_dir, Session, SESSION_FILE};
    use serde_json::{json, Value};
    use std::{fs, path::Path};

    // Send the same recorded attack through the real mixer with and without
    // a migrated route. Nothing leaves the in-memory render buffer.
    fn output_peak(route: Option<OutRoute>) -> f32 {
        let mut graph = Graph::default();
        let input = graph.add_node(
            NodeKind::AudioIn {
                device: None,
                channels: AudioInChannel::Stereo,
            },
            name_bytes("Return"),
        );
        let master = graph.add_node(NodeKind::MasterOut, name_bytes("Master"));
        assert!(graph.connect_with_id(
            1,
            PortRef {
                node: input,
                port: 0
            },
            PortRef {
                node: master,
                port: 0
            },
            PortKind::Audio,
        ));
        let (mut bus, drain) = command_bus();
        let mut engine = crate::engine::GraphEngine::new(graph, drain, 48000.0, vec![]);
        if let Some(r) = route {
            assert!(bus.send(Command::SetOutRoute {
                source: r.source,
                to: Some(r.to)
            }));
        }
        let (mut side, rx) = rtrb::RingBuffer::new(1);
        engine.set_audio_in_channel(rx);
        let (mut input_tx, frames) = rtrb::RingBuffer::new(1024);
        assert!(side.push((input, frames)).is_ok());
        let marker = crate::factory::recorded_attack(48000);
        let mut block = [0.0; 512];
        let mut peak = 0.0f32;
        for _ in 0..10 {
            for &sample in marker.iter().take(256) {
                input_tx.push(sample).unwrap();
                input_tx.push(sample).unwrap();
            }
            engine.render(&mut block, 2);
            peak = block.iter().fold(peak, |v, x| v.max(x.abs()));
        }
        peak
    }

    #[test]
    fn format_one_from_the_old_ui_accepts_an_off_master_target_without_a_repair() {
        let dir = test_dir("legacy-master");
        let pkg = dir.join("Test.ksalat");
        let original = Session::new("Test", crate::control::Graph::demo_patch());
        original.save(&pkg).unwrap();
        let file = pkg.join(SESSION_FILE);
        let mut manifest: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        manifest["format"] = json!(1);
        manifest["master_target"] = json!({
            "lufs": null, "gain_db": 0.0, "before_lufs": null,
            "guard_db": 0.0, "last_point": null, "limited": false
        });
        let saved = manifest.to_string();
        fs::write(&file, &saved).unwrap();
        let restored = Session::load(&pkg).unwrap();
        assert!(restored.load_warnings.is_empty());
        assert!(original.same_content(&restored));
        assert_eq!(fs::read_to_string(&file).unwrap(), saved);
        manifest["master_target"]["gain_db"] = json!("invalid");
        fs::write(&file, manifest.to_string()).unwrap();
        assert!(Session::load(&pkg).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn active_legacy_outputs_are_reported_and_do_not_spill_into_the_master_mix() {
        let dir = test_dir("legacy-output");
        let pkg = dir.join("Test.ksalat");
        fs::create_dir(&pkg).unwrap();
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sessions/v0.4.0.ksalat/session.json");
        let mut old: Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
        old["master_target"] = json!({"lufs":-14.0,"gain_db":-2.0});
        old["bus_outs"] = json!([{"bus":{"rig":0},"sink":"separate-card"}]);
        fs::write(pkg.join(SESSION_FILE), old.to_string()).unwrap();
        let session = Session::load(&pkg).unwrap();
        assert_eq!(session.load_warnings.len(), 2);
        assert!(session.load_warnings[0].contains("loudness"));
        assert!(session.load_warnings[1].contains("muted"));
        let route = session.out_routes()[0];
        assert_eq!(route.source, OutSource::Bus(SendSource::Rig(0)));
        assert!(route.to.fits(1));
        assert_eq!(route.to.gains(), (0.0, 0.0));
        assert!(output_peak(None) > 0.01);
        assert_eq!(output_peak(Some(route)), 0.0);
        let copy = dir.join("Updated.ksalat");
        session.save(&copy).unwrap();
        let modern = fs::read_to_string(copy.join(SESSION_FILE)).unwrap();
        assert!(
            !modern.contains("master_target")
                && !modern.contains("separate-card")
                && !modern.contains("bus_outs")
        );
        let restored = Session::load(&copy).unwrap();
        assert!(restored.load_warnings.is_empty());
        assert!(session.same_content(&restored));
        old["out_routes"] = json!([{"source":{"bus":{"rig":0}},"to":{"first":2}}]);
        fs::write(pkg.join(SESSION_FILE), old.to_string()).unwrap();
        let preassigned = Session::load(&pkg).unwrap();
        assert_eq!(preassigned.out_routes().len(), 1);
        assert_eq!(preassigned.out_routes()[0].to, OutChannels::pair(2));
        fs::remove_dir_all(dir).unwrap();
    }
}

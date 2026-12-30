//! CLI check with a real, independently built MIDI plugin. It only uses
//! the factory sample bank as the receiver, so it can also run on hosts
//! without a third-party synth.
use super::*;
use crate::control::{command_bus, name_bytes, ClapId, Lv2Uri, PortRef};
use crate::factory::Kind;
use anyhow::{ensure, Context, Result};
use std::time::{Duration, Instant};

const CLAP: &str = "com.stfefane.midi-transposer";
const CARLA: &str = "http://kxstudio.sf.net/carla/plugins/miditranspose";
const SR: f64 = 48000.;

pub fn midifx_test(mode: Option<&str>) -> Result<()> {
    match mode {
        Some("--clap") => check_strip(true),
        Some("--lv2") => check_strip(false),
        None => {
            if crate::host::list_clap_plugins().iter().any(|p| p.id == CLAP) {
                check_strip(true)?;
            } else {
                println!("midifx-test: SKIP CLAP (install {CLAP}, or use --clap to require it)");
            }
            super::midifx_vitalium_test()
        }
        _ => anyhow::bail!("usage: midifx-test [--clap|--lv2]"),
    }
}

fn graph(plugin: MidiFxPlugin) -> (Graph, NodeId, NodeId) {
    let mut g = Graph::default();
    let keys = g.add_node(NodeKind::Keys, name_bytes("KEYS"));
    let fx = g.add_node(NodeKind::MidiFx { plugin }, name_bytes("TRANSPOSE"));
    let inst = g.add_node(NodeKind::Clap { plugin_id: ClapId::new(Kind::Piano.id()) }, name_bytes("PIANO"));
    let master = g.add_node(NodeKind::MasterOut, name_bytes("MASTER"));
    for (n, (src, dst, kind)) in
        [(keys, fx, PortKind::Midi), (fx, inst, PortKind::Midi), (inst, master, PortKind::Audio)]
            .into_iter()
            .enumerate()
    {
        assert!(g.connect_with_id(
            (n + 1) as u32,
            PortRef { node: src, port: 0 },
            PortRef { node: dst, port: 0 },
            kind
        ));
    }
    (g, fx, inst)
}

fn check_strip(clap: bool) -> Result<()> {
    let id = if clap { CLAP } else { CARLA };
    let plugin = if clap {
        MidiFxPlugin::Clap { plugin_id: ClapId::new(id) }
    } else {
        MidiFxPlugin::Lv2 { uri: Lv2Uri::new(id) }
    };
    let (graph, fx, inst) = graph(plugin);
    ensure!(crate::factory::wait_ready(Kind::Piano, Duration::from_secs(10)), "Cannot load piano sample bank");
    let (voice, _main) = ClapVoice::from_factory(Kind::Piano, SR);
    let (_bus, drain) = command_bus();
    let mut engine = GraphEngine::new(graph, drain, SR, vec![(inst, voice)]);
    engine.spawn_lv2_loader();
    let render = |e: &mut GraphEngine, blocks: usize| {
        let mut buf = [0f32; 1024];
        let mut peak = 0f32;
        for _ in 0..blocks {
            e.render(&mut buf, 2);
            peak = buf.iter().fold(peak, |a, s| a.max(s.abs()));
        }
        peak
    };
    let start = Instant::now();
    while engine.midi_fx[0].proc.is_none() && start.elapsed() < Duration::from_secs(15) {
        render(&mut engine, 1);
        std::thread::sleep(Duration::from_millis(5));
        if engine.lv2_in_flight.is_empty() {
            break;
        }
    }
    ensure!(engine.midi_fx[0].proc.is_some(), "Could not attach the {id} MIDI strip");
    let (param, shifted, plain, pitches) = if clap {
        let m = crate::host::note_fx::cached(id).context("No CLAP metadata")?;
        println!("midifx-test: loaded {id}, main controls {:?}", m.face().iter().map(|c| &c.name).collect::<Vec<_>>());
        let oct = m.face().iter().find(|c| c.name == "Octave Transpose").context("No octave control on the rack")?;
        // MIDI Transposer adds a second note one octave above the original.
        (oct.id, oct.normalized(oct.default + 1.), oct.normalized(oct.default), (1u128 << 60) | (1u128 << 72))
    } else {
        let c = crate::lv2::control_descs_for_uri(id)
            .into_iter()
            .find(|c| c.symbol == "semitones")
            .context("No semitones control")?;
        let norm = |n: f32| (n - c.min) / (c.max - c.min);
        (c.index as u32, norm(7.), norm(0.), 1u128 << 67)
    };
    let param_cmd = |v: f32| Command::SetParam { node: fx, param, value: v as f64 };
    let on = || Command::NoteOn { note: 60, velocity: 0.8, source: SourceId::Keys, channel: 0 };
    let off = || Command::NoteOff { note: 60, source: SourceId::Keys, channel: 0 };
    let held = |e: &GraphEngine| e.voices[0].held_notes;
    engine.apply(param_cmd(shifted));
    engine.apply(on());
    let peak = render(&mut engine, 4);
    let mut expected = [0; 16];
    expected[0] = pitches;
    ensure!(
        held(&engine) == expected && peak > 0.001,
        "{id} did not transpose into the sample instrument: held={:x?}, peak={peak}",
        held(&engine)
    );
    engine.apply(param_cmd(plain));
    render(&mut engine, 1);
    ensure!(held(&engine) == [0; 16], "Parameter change stranded a note");
    engine.apply(off());
    render(&mut engine, 2);
    engine.apply(on());
    render(&mut engine, 2);
    expected[0] = 1u128 << 60;
    ensure!(held(&engine) == expected, "Parameter reset did not restore the original note");
    engine.apply(off());
    render(&mut engine, 2);
    ensure!(held(&engine) == [0; 16], "Plugin failed to forward note-off");
    engine.apply(param_cmd(shifted));
    engine.apply(on());
    render(&mut engine, 2);
    ensure!(held(&engine)[0] == pitches, "Reapplying the control failed");
    engine.apply(Command::SetStripBypass { node: fx, bypass: true });
    render(&mut engine, 1);
    ensure!(held(&engine) == [0; 16], "Bypass stranded a note");
    engine.apply(on());
    render(&mut engine, 1);
    ensure!(held(&engine) == expected, "Bypass failed to pass the original pitch");
    engine.apply(Command::SetStripBypass { node: fx, bypass: false });
    render(&mut engine, 1);
    ensure!(held(&engine) == [0; 16], "Re-enabling stranded a note");
    engine.apply(on());
    render(&mut engine, 2);
    ensure!(held(&engine)[0] == pitches, "No transposed note after re-enabling");
    engine.apply(Command::RemoveNode(fx));
    render(&mut engine, 4);
    ensure!(held(&engine) == [0; 16], "Removal stranded a note");
    println!("midifx-test: OK · {id} · parameter {param}, peak {peak:.4}, transpose, note-off, bypass and removal");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clap_note_id_is_not_truncated_and_does_not_collide_with_builtin_semitones() {
        assert!(MidiFxPlugin::from_args(None, Some(" "), 0).is_err());
        assert!(MidiFxPlugin::from_args(None, Some(&"x".repeat(128)), 0).is_err());
        assert!(MidiFxPlugin::from_args(Some("a"), Some("b"), 0).is_err());
        let plugin = MidiFxPlugin::from_args(None, Some(CLAP), 0).unwrap();
        let (g, fx, _) = graph(plugin);
        let (_bus, drain) = command_bus();
        let mut engine = GraphEngine::new(g, drain, SR, vec![]);
        engine.apply(Command::SetParam { node: fx, param: P_MIDIFX_SEMI, value: 0.75 });
        engine.apply(Command::SetParam { node: fx, param: 0xcac0_ffee, value: 0.25 });
        assert_eq!(engine.midi_fx[0].pending, [(P_MIDIFX_SEMI, 0.75), (0xcac0_ffee, 0.25)]);
        assert_eq!(engine.midi_fx[0].semis, 0);
    }
}

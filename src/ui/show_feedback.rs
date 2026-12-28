//! Optional, explicit output. Never probe or send from the audio thread.
use super::*;
use std::sync::mpsc::{sync_channel, SyncSender};

pub(super) fn connect() -> Option<SyncSender<[u8; 3]>> {
    let name = std::env::var("KABELSALAT_SHOW_OUTPUT").ok()?;
    let (tx, rx) = sync_channel::<[u8; 3]>(32);
    std::thread::spawn(move || {
        let open = || -> anyhow::Result<_> {
            let out = midir::MidiOutput::new("Kabelsalat Show")?;
            let ports: Vec<_> = out
                .ports()
                .into_iter()
                .filter(|p| out.port_name(p).ok().as_ref() == Some(&name))
                .collect();
            anyhow::ensure!(ports.len() == 1, "expected one MIDI output named {name}");
            out.connect(&ports[0], "Show feedback")
                .map_err(|e| anyhow::anyhow!("{e}"))
        };
        match open() {
            Ok(mut port) => {
                for bytes in rx {
                    if let Err(e) = port.send(&bytes) {
                        eprintln!("Show feedback stopped: {e}");
                        break;
                    }
                }
            }
            Err(e) => eprintln!("Show feedback unavailable: {e}"),
        }
    });
    Some(tx)
}

impl DemoApp {
    pub(super) fn send_show_feedback(&mut self) {
        let Some(tx) = &self.show_output else { return };
        let mut next = [None; 4];
        if let Some((song, part, _)) = self.setlist.current() {
            for c in self.effective_show_controls().iter().flatten() {
                let (Some(slot), crate::show::ShowMsg::Cc(cc)) = (c.action.macro_slot(), c.msg)
                else {
                    continue;
                };
                let Some(group) = song.sound_variants.get(slot / 2) else {
                    continue;
                };
                if group.split_source(part).is_none() {
                    continue;
                }
                if let Some(m) = self
                    .macros
                    .iter()
                    .filter(|m| self.macro_home_rig(m.home) == Some(group.selected))
                    .nth(slot % 2)
                {
                    next[slot] = Some([
                        0xb0 | c.channel.unwrap_or(0),
                        cc,
                        (127.0 * m.value).round() as u8,
                    ]);
                }
            }
        }
        for (old, value) in self.show_feedback.iter_mut().zip(next) {
            if *old != value && value.is_none_or(|bytes| tx.try_send(bytes).is_ok()) {
                *old = value;
            }
        }
    }
}

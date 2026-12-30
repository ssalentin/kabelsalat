//! Optional explicit MIDI feedback, with one latest frame per show.
//! Port enumeration, reconnects and writes stay on the output thread.
use super::*;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Target {
    song: usize,
    id: u32,
    device: Option<u32>,
    pub(super) bytes: [u8; 3],
}

pub(super) type Frame = [Option<Target>; 4];

/// Suppress a controller's immediate copy of a feedback message, before
/// either the UI or the engine can turn it into a fresh move. Match all
/// three bytes and the input port, consume once and expire quickly.
pub(super) struct Echoes {
    start: Instant,
    sent: [AtomicU64; 4],
}

impl Default for Echoes {
    fn default() -> Self {
        Self { start: Instant::now(), sent: Default::default() }
    }
}

impl Echoes {
    fn key(device: u32, bytes: [u8; 3]) -> Option<u64> {
        let [status, cc, value] = bytes;
        if device >= 255 { return None }
        Some(u32::from_be_bytes([device as u8 + 1, status, cc, value]) as u64)
    }

    fn mark(&self, slot: usize, target: Target) {
        let key = target.device.and_then(|d| Self::key(d, target.bytes));
        let stamp = self.start.elapsed().as_millis() as u64;
        self.sent[slot].store(key.map_or(0, |k| (stamp << 32) | k), Ordering::Release);
    }

    pub(super) fn take(&self, device: u32, bytes: [u8; 3]) -> bool {
        let Some(key) = Self::key(device, bytes) else { return false };
        self.sent.iter().any(|entry| {
            let word = entry.load(Ordering::Acquire);
            word & 0xffff_ffff == key
                && (self.start.elapsed().as_millis() as u32).wrapping_sub((word >> 32) as u32) < 60
                && entry.compare_exchange(word, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        })
    }
}

/// A changed ALSA client number is fine. Never choose between duplicates.
fn select_port(names: &[String], name: &str) -> Option<usize> {
    let mut matching = names.iter().enumerate().filter(|(_, s)| midi_port_key(s) == midi_port_key(name));
    let (i, _) = matching.next()?;
    matching.next().is_none().then_some(i)
}

fn send_changes(
    previous: &mut Frame, next: Frame, echoes: &Echoes, mut send: impl FnMut(&[u8; 3]) -> bool,
) -> bool {
    for (slot, (old, value)) in previous.iter_mut().zip(next).enumerate() {
        if *old == value { continue }
        if let Some(target) = value {
            echoes.mark(slot, target);
            if !send(&target.bytes) {
                echoes.sent[slot].store(0, Ordering::Release);
                return false;
            }
        }
        *old = value;
    }
    true
}

pub(super) fn connect(name: String, echoes: Arc<Echoes>) -> SyncSender<Frame> {
    let (tx, rx) = sync_channel::<Frame>(2);
    std::thread::spawn(move || {
        let mut connection: Option<(String, midir::MidiOutputConnection)> = None;
        let mut sent = [None; 4];
        let mut latest = [None; 4];
        let mut probe_at = Instant::now();
        loop {
            match rx.recv_timeout(probe_at.saturating_duration_since(Instant::now())) {
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
                Ok(frame) => latest = rx.try_iter().last().unwrap_or(frame),
            }
            if Instant::now() >= probe_at {
                probe_at = Instant::now() + Duration::from_secs(1);
                let Ok(out) = midir::MidiOutput::new("Kabelsalat Show") else {
                    connection = None;
                    continue;
                };
                let ports = out.ports();
                let names: Vec<_> = ports.iter().map(|p| out.port_name(p).unwrap_or_default()).collect();
                let Some(i) = select_port(&names, &name) else {
                    connection = None;
                    continue;
                };
                let stale = connection.as_ref().is_none_or(|(connected, _)| {
                    connected != &names[i] || std::fs::read_to_string("/proc/asound/seq/clients").ok()
                        .and_then(|seq| alsa_subscription(&seq, connected, "Kabelsalat Show", "Connected From:")) == Some(false)
                });
                if stale {
                    connection = None;
                    if let Ok(port) = out.connect(&ports[i], "Show feedback") {
                        connection = Some((names[i].clone(), port));
                        sent = [None; 4];
                    }
                }
            }
            if let Some((_, port)) = &mut connection {
                if !send_changes(&mut sent, latest, &echoes, |bytes| port.send(bytes).is_ok()) {
                    connection = None;
                }
            }
        }
    });
    tx
}

impl DemoApp {
    pub(super) fn send_show_feedback(&mut self) {
        let Some(tx) = &self.show_output else { return };
        let mut next = [None; 4];
        if let Some((song, part, pos)) = self.setlist.current() {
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
                if let Some(m) = self.macros.iter()
                    .filter(|m| self.macro_home_rig(m.home) == Some(group.selected))
                    .nth(slot % 2)
                {
                    next[slot] = Some(Target {
                        song: pos.song,
                        id: m.id,
                        device: c.device.or_else(|| self.feedback_input()),
                        bytes: [0xb0 | c.channel.unwrap_or(0), cc, (127.0 * m.value).round() as u8],
                    });
                }
            }
        }
        if next != self.show_feedback && tx.try_send(next).is_ok() {
            self.show_feedback = next;
        }
    }

    fn feedback_input(&self) -> Option<u32> {
        let name = self.show_output_name.as_deref()?;
        select_port(&self.hw_devices, name).map(|d| d as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replug_resends_latest_values_and_drops_only_one_exact_echo() {
        let echoes = Echoes::default();
        let initial = Target { song: 0, id: 9, device: Some(2), bytes: [0xb1, 21, 100] };
        let mut seen = Vec::new();
        let mut sent = [None; 4];
        let mut next = [Some(initial), None, None, None];
        let mut send = |bytes: &[u8; 3]| { seen.push(*bytes); true };
        assert!(send_changes(&mut sent, next, &echoes, &mut send));
        assert!(send_changes(&mut sent, next, &echoes, &mut send));
        assert!(!echoes.take(0, initial.bytes));
        assert!(!echoes.take(2, [0xb2, 21, 100]));
        assert!(echoes.take(2, initial.bytes));
        assert!(!echoes.take(2, initial.bytes));
        next[0].as_mut().unwrap().song = 1;
        assert!(send_changes(&mut sent, next, &echoes, &mut send));
        next[0].as_mut().unwrap().id = 10;
        assert!(send_changes(&mut sent, next, &echoes, &mut send));
        next[0].as_mut().unwrap().bytes[2] = 4;
        assert!(!send_changes(&mut sent, next, &echoes, |_| false));
        sent = [None; 4];
        next[0].as_mut().unwrap().bytes[2] = 6;
        assert!(send_changes(&mut sent, next, &echoes, &mut send));
        assert_eq!(seen, [initial.bytes, initial.bytes, initial.bytes, [0xb1, 21, 6]]);
    }

    #[test]
    fn only_a_unique_named_port_is_eligible_even_after_renumbering() {
        let name = "Desk:Knobs 22:0";
        assert_eq!(select_port(&[], name), None);
        assert_eq!(select_port(&["Desk:Keys 12:0".into()], name), None);
        assert_eq!(select_port(&["Desk:Knobs 39:0".into()], name), Some(0));
        assert_eq!(select_port(&[name.into(), "Desk:Knobs 39:0".into()], name), None);
        let seq = "Client 10 : \"Kabelsalat Show\"\nClient 22 : \"Desk\"\n Port 0 : 'Knobs'\n  Connected From: 10:0\n";
        assert_eq!(alsa_subscription(seq, name, "Kabelsalat Show", "Connected From:"), Some(true));
        assert_eq!(alsa_subscription(&seq.replace("10:0", "11:0"), name, "Kabelsalat Show", "Connected From:"), Some(false));
    }
}

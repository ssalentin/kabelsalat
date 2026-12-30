//! CLAP MIDI strips own a plugin on the worker main thread, and hand only
//! its activated processor to the real-time thread. No audio ports are
//! invented for a note-only plugin. Both note dialects feed the same matrix.
use super::*;
use clack_extensions::note_ports::{
    HostNotePortsImpl, NoteDialect, NoteDialects, NotePortInfoBuffer, NotePortRescanFlags,
};
use clack_host::events::{
    event_types::NoteChokeEvent,
    io::{OutputEventBuffer, TryPushError},
};

impl HostNotePortsImpl for HostMainThread {
    fn supported_dialects(&self) -> NoteDialects {
        supported()
    }
    // Port configuration changes require a restart. While active only
    // names can change, and the strip never displays port names.
    fn rescan(&self, _: NotePortRescanFlags) {}
}

fn supported() -> NoteDialects {
    NoteDialects::CLAP | NoteDialects::MIDI | NoteDialects::MIDI_MPE
}

fn native(available: NoteDialects, preferred: Option<NoteDialect>) -> Result<bool> {
    let offered = available & supported();
    anyhow::ensure!(!offered.is_empty(), "Note port needs an unsupported dialect");
    Ok(offered.contains(NoteDialects::CLAP)
        && (!offered.intersects(NoteDialects::MIDI | NoteDialects::MIDI_MPE) || preferred == Some(NoteDialect::Clap)))
}

pub(super) struct Main {
    instance: PluginInstance<TestHost>,
    _entry: PluginEntry,
}

pub(super) struct Processor {
    plugin: PluginAudioProcessor<TestHost>,
    input: EventBuffer,
    dialect: bool,
    accepts_cc: bool,
    controls: MainControls,
    frame: u64,
}

impl Main {
    pub fn open(
        id: &str,
        sample_rate: f64,
        max_frames: usize,
        max_events: usize,
    ) -> Result<(Self, Processor, MainControls)> {
        let (entry, plugin_id) = discover_plugin(id)?;
        let factory = entry.get_plugin_factory().context("CLAP plugin factory missing")?;
        anyhow::ensure!(
            factory
                .plugin_descriptors()
                .any(|d| d.id() == Some(plugin_id.as_c_str()) && d.features().any(|f| f == c"note-effect")),
            "{id} does not declare a CLAP note effect"
        );
        let info = HostInfo::new(
            "kabelsalat",
            "kabelsalat",
            "https://github.com/ssalentin/kabelsalat",
            env!("CARGO_PKG_VERSION"),
        )?;
        let mut instance = PluginInstance::<TestHost>::new(
            |_| HostShared::default(),
            |_| HostMainThread::new(),
            &entry,
            &plugin_id,
            &info,
        )?;
        let (ports, audio, params, remote) = instance.access_shared_handler(|h| {
            (
                h.note_ports.get().copied().flatten(),
                h.audio_ports.get().copied().flatten(),
                h.params.get().copied().flatten(),
                h.remote_controls.get().copied().flatten(),
            )
        });
        let ports = ports.context("No CLAP note ports")?;
        let handle = instance.plugin_handle();
        let mut buffer = NotePortInfoBuffer::new();
        let mut dialect = false;
        let mut accepts_cc = false;
        for input in [true, false] {
            anyhow::ensure!(
                audio.is_none_or(|a| a.count(&handle, input) == 0),
                "A MIDI strip requires a note-only plugin"
            );
            anyhow::ensure!(ports.count(&handle, input) == 1, "A MIDI strip needs one note input and one note output");
            let port = ports.get(&handle, 0, input, &mut buffer).context("Cannot read note port")?;
            let use_native = native(port.supported_dialects, port.preferred_dialect)?;
            if input {
                dialect = use_native;
                accepts_cc = port.supported_dialects.intersects(NoteDialects::MIDI | NoteDialects::MIDI_MPE);
            }
        }
        let pages = ClapMainInner::remote_pages(&mut instance, remote);
        let candidates = ClapMainInner::param_candidates(&mut instance, params);
        let controls = main_controls::resolve_notes(&pages, &candidates);
        let processor = instance.activate(
            |_, _| HostAudioProcessor::default(),
            PluginAudioConfiguration { sample_rate, min_frames_count: 1, max_frames_count: max_frames as u32 },
        )?;
        let audio = Processor {
            plugin: processor.into(),
            input: EventBuffer::with_capacity(max_events + controls.controls.len()),
            dialect,
            accepts_cc,
            controls: controls.clone(),
            frame: 0,
        };
        Ok((Self { instance, _entry: entry }, audio, controls))
    }

    pub fn pump(&mut self) -> bool {
        let (callback, restart) = self.instance.access_shared_handler(|h| {
            (h.callback_requested.swap(false, Ordering::AcqRel), h.restart_requested.swap(false, Ordering::AcqRel))
        });
        if callback {
            self.instance.call_on_main_thread_callback();
        }
        !restart
    }

    pub fn deactivate(&mut self, processor: Processor) {
        self.instance.deactivate(processor.plugin.into_stopped());
    }
}

static CATALOGUE: OnceLock<Mutex<std::collections::HashMap<String, MainControls>>> = OnceLock::new();

/// Only the off-thread worker handshake publishes metadata. Looking at a
/// strip never scans bundles or instantiates a plugin on the UI thread.
pub(crate) fn remember(id: &str, controls: MainControls) {
    CATALOGUE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).insert(id.into(), controls);
}

pub(crate) fn cached(id: &str) -> Option<MainControls> {
    CATALOGUE.get()?.lock().ok()?.get(id).cloned()
}

impl Processor {
    pub fn reset(&mut self) {
        self.plugin.reset();
    }
    pub fn stop(&mut self) {
        self.plugin.ensure_processing_stopped();
    }

    pub fn process(
        &mut self,
        frames: u32,
        input: impl Iterator<Item = [u8; 3]>,
        changed: &[f32],
        out: &mut Output,
    ) -> bool {
        self.input.clear();
        for (c, v) in self.controls.controls.iter().zip(changed) {
            let v = f64::from(*v);
            let value = if c.stepped { v.round() } else { v }.clamp(c.min, c.max);
            self.input.push(&ParamValueEvent::new(
                0,
                ClapId::new(c.id),
                Pckn::new(Match::<u16>::All, Match::<u16>::All, Match::<u16>::All, Match::<u32>::All),
                value,
            ));
        }
        for d in input {
            let channel = d[0] & 15;
            let k = u16::from(d[1]);
            let pckn = Pckn::new(0u16, u16::from(channel), k, Match::<u32>::All);
            let v = f64::from(d[2]) / 127.;
            match (self.dialect, d[0] & 0xf0) {
                (true, 0x90) if d[2] > 0 => self.input.push(&NoteOnEvent::new(0, pckn, v)),
                (true, 0x80 | 0x90) => self.input.push(&NoteOffEvent::new(0, pckn, v)),
                (true, 0xb0) if matches!(d[1], 120 | 123) => self.input.push(&NoteChokeEvent::new(
                    0,
                    Pckn::new(0u16, u16::from(channel), Match::<u16>::All, Match::<u32>::All),
                )),
                _ if self.accepts_cc => self.input.push(&MidiEvent::new(0, 0, d)),
                _ => {}
            }
        }
        let Ok(started) = self.plugin.ensure_processing_started() else {
            return false;
        };
        // SAFETY: the plugin has zero audio ports. This slice contains
        // no channel pointers, but process still needs a nonzero duration.
        let empty = unsafe { InputAudioBuffers::from_raw_buffers(&[], frames) };
        let result = started.process(
            &empty,
            &mut OutputAudioBuffers::empty(),
            &self.input.as_input(),
            &mut OutputEvents::from(&mut *out),
            Some(self.frame),
            None,
        );
        self.frame += u64::from(frames);
        result.is_ok()
    }
}

/// A plugin owns the producer side. Accept only the messages the strip
/// routes and never copy an opaque plugin-sized event into a growable vec.
pub(super) struct Output {
    pub messages: Vec<[u8; 3]>,
    pub release: bool,
}

impl Output {
    pub fn new(cap: usize) -> Self {
        Self { messages: Vec::with_capacity(cap), release: false }
    }
    pub fn clear(&mut self) {
        self.messages.clear();
        self.release = false;
    }
    fn push(&mut self, bytes: [u8; 3]) -> std::result::Result<(), TryPushError> {
        if self.messages.len() == self.messages.capacity() {
            self.release = true;
            return Err(TryPushError::new());
        }
        if bytes[1] < 128 && bytes[2] < 128 && (0x80..0xf0).contains(&bytes[0]) {
            if bytes[0] & 0xf0 == 0xb0 && matches!(bytes[1], 120 | 123) {
                self.release = true;
            }
            self.messages.push(bytes);
        }
        Ok(())
    }

    fn note(&mut self, p: Pckn, velocity: Option<f64>) -> std::result::Result<(), TryPushError> {
        if p.port_index.into_specific().is_some_and(|port| port != 0) {
            return Ok(());
        }
        let (Some(ch @ 0..=15), Some(key @ 0..=127)) = (p.channel.into_specific(), p.key.into_specific()) else {
            // A wildcard choke must also silence notes from other channels.
            if velocity.is_none() {
                self.release = true;
            }
            return Ok(());
        };
        let (s, v) = match velocity {
            Some(v) if v.is_finite() => (0x90, (v * 127.).round().clamp(1., 127.) as u8),
            Some(_) => return Ok(()),
            None => (0x80, 0),
        };
        self.push([s | ch as u8, key as u8, v])
    }
}

impl OutputEventBuffer for Output {
    fn try_push(&mut self, event: &UnknownEvent) -> std::result::Result<(), TryPushError> {
        if let Some(e) = event.as_event::<MidiEvent>() {
            if e.port_index() == 0 {
                return self.push(e.data());
            }
        } else if let Some(e) = event.as_event::<NoteOnEvent>() {
            return self.note(e.pckn(), Some(e.velocity()));
        } else if let Some(e) = event.as_event::<NoteOffEvent>() {
            return self.note(e.pckn(), None);
        } else if let Some(e) = event.as_event::<NoteChokeEvent>() {
            return self.note(e.pckn(), None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_dialects_reach_the_same_bounded_strip_and_overflow_requests_release() {
        assert!(native(NoteDialects::CLAP, None).unwrap());
        assert!(!native(NoteDialects::MIDI, None).unwrap());
        assert!(native(supported(), Some(NoteDialect::Clap)).unwrap());
        assert!(native(NoteDialects::MIDI2, None).is_err());
        let mut out = Output::new(3);
        let note = Pckn::new(0u16, 9u16, 64u16, 1u32);
        let mut events = OutputEvents::from(&mut out);
        events.try_push(NoteOnEvent::new(0, note, 1.)).unwrap();
        events.try_push(NoteOffEvent::new(1, note, 0.)).unwrap();
        events.try_push(MidiEvent::new(2, 0, [0xb9, 74, 63])).unwrap();
        assert!(events.try_push(MidiEvent::new(3, 0, [0x89, 64, 0])).is_err());
        assert_eq!(out.messages, [[0x99, 64, 127], [0x89, 64, 0], [0xb9, 74, 63]]);
        assert!(out.release);
        out.clear();
        out.note(Pckn::new(0u16, 9u16, Match::<u16>::All, Match::<u32>::All), None).unwrap();
        assert!(out.release);
    }
}

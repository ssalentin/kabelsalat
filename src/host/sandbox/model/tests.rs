//! Exercise the real datagram protocol with a deterministic display extension.
//! No plugin discovery or audio device is needed for the normal test suite.
use super::*;

struct Display {
    model_size: usize,
    transitions: Cell<usize>,
    observing: Cell<bool>,
    misses: Cell<u32>,
    renders: Cell<u32>,
}

fn frame(model_size: usize, key: i32, count: u32) -> Buffer {
    let mut buffer = Buffer([0; FRAME]);
    buffer.0[8..12].copy_from_slice(&key.to_ne_bytes());
    buffer.0[model_size..model_size + 4].copy_from_slice(&count.to_ne_bytes());
    for line in buffer.0[model_size + 4..].chunks_exact_mut(LINE).take(MAX_LINES) {
        line[0..2].copy_from_slice(&1234_u16.to_ne_bytes());
        line[6..8].copy_from_slice(&u16::MAX.to_ne_bytes());
        line[8..12].copy_from_slice(&[6, 185, 3, 0]);
    }
    buffer
}

unsafe extern "C" fn observe(raw: *const clap_plugin, active: bool) {
    let d = unsafe { &*(*raw).plugin_data.cast::<Display>() };
    d.observing.set(active);
    d.transitions.set(d.transitions.get() + 1);
}

unsafe extern "C" fn render(raw: *const clap_plugin, buffer: *mut Buffer, size: u32) -> bool {
    let d = unsafe { &*(*raw).plugin_data.cast::<Display>() };
    let required = d.model_size + 4 + MAX_LINES * LINE;
    if !d.observing.get() || (size as usize) < required {
        return false;
    }
    if d.misses.get() > 0 {
        d.misses.set(d.misses.get() - 1);
        return false;
    }
    let key = if d.renders.get() == 0 { -1 } else { 60 };
    let sample = frame(d.model_size, key, 3);
    unsafe { (&mut (*buffer).0)[..required].copy_from_slice(&sample.0[..required]) };
    d.renders.set(d.renders.get() + 1);
    true
}

#[test]
fn both_abi_sizes_idle_animation_misses_and_visibility() {
    assert_eq!(std::mem::size_of::<Buffer>(), 6912);
    assert_eq!(LEGACY_FRAME, 6588);
    for model_size in [MODEL, LEGACY_MODEL] {
        let d = Display {
            model_size,
            transitions: Cell::new(0),
            observing: Cell::new(false),
            misses: Cell::new(0),
            renders: Cell::new(0),
        };
        // SAFETY: clap_plugin contains raw pointers and nullable callbacks.
        // Our fixture callbacks use only the borrowed data pointer below.
        let mut plugin: clap_plugin = unsafe { std::mem::zeroed() };
        plugin.plugin_data = std::ptr::from_ref(&d).cast_mut().cast();
        let (mut client, socket) = fixture();
        let mut worker = Worker { socket, observed: None, layout: None, set_observed: observe, render };
        let start = Instant::now();
        assert!(client.finish_frame(start));
        worker.service(&plugin, start);
        assert_eq!(d.transitions.get(), 0);

        client.select(true);
        assert!(client.shown_picture().is_none());
        assert!(client.finish_frame(start));
        worker.service(&plugin, start);
        assert_eq!(worker.layout, Some(model_size));
        assert_eq!(d.transitions.get(), 1);
        client.shown_picture();
        assert!(client.finish_frame(start + PERIOD / 2));
        worker.service(&plugin, start + PERIOD / 2);
        let rest = client.shown_picture().unwrap();
        assert_eq!(rest.key, None);
        assert_eq!(rest.lines.len(), 3);
        assert_eq!(rest.lines[0].from, [1234, 0]);
        assert_eq!(rest.lines[0].to, [0, 65535]);
        assert_eq!(d.renders.get(), 1, "no requests at the UI frame rate");

        d.misses.set(1);
        for n in 1..=3 {
            client.shown_picture();
            assert!(client.finish_frame(start + PERIOD * n));
            worker.service(&plugin, start + PERIOD * n);
            assert_eq!(client.shown_picture().unwrap().key, if n < 3 { None } else { Some(60) });
        }
        assert_eq!(d.transitions.get(), 1);
        client.select(false);
        worker.service(&plugin, start + PERIOD * 4);
        assert_eq!(d.transitions.get(), 2);
        assert!(!d.observing.get());
        // The last active packet is still queued. A new subscription must
        // discard it, even when it comes from this same instrument.
        client.select(true);
        assert!(client.shown_picture().is_none());
        assert!(client.finish_frame(start + PERIOD * 5));
        assert!(client.picture.lines.is_empty());
        worker.service(&plugin, start + PERIOD * 5);
        assert!(d.observing.get());
        assert!(client.finish_frame(start + PERIOD * 6)); // view hidden
        worker.service(&plugin, start + PERIOD * 6);
        assert!(!d.observing.get());
        assert!(client.selected());
        client.shown_picture();
        assert!(client.finish_frame(start + PERIOD * 7));
        worker.service(&plugin, start + PERIOD * 7);
        // No UI passes at all, e.g. an occluded Wayland surface.
        worker.service(&plugin, start + PERIOD * 7 + LEASE);
        assert!(!d.observing.get());
        assert_eq!(d.transitions.get(), 6);

        // A failed legacy probe must not turn a subsequent full-buffer
        // legacy write into a current-layout packet, even for one frame.
        worker.layout = None;
        d.misses.set(1);
        let resume = start + LEASE * 2;
        client.shown_picture();
        assert!(client.finish_frame(resume));
        worker.service(&plugin, resume);
        assert_eq!(worker.layout, None);
        client.shown_picture();
        assert!(client.finish_frame(resume + PERIOD));
        assert!(client.picture.lines.is_empty());
        worker.service(&plugin, resume + PERIOD);
        assert_eq!(worker.layout, Some(model_size));
        drop(client);
        worker.service(&plugin, resume + PERIOD * 2);
        assert!(!d.observing.get());
    }
}

#[test]
fn cadence_survives_display_jitter_and_skips_a_stall() {
    let (mut client, worker) = fixture();
    let start = Instant::now();
    client.select(true);
    let mut requests = 0;
    for frame in 0..=62 {
        client.shown_picture();
        assert!(client.finish_frame(start + Duration::from_millis(frame * 16)));
        requests += usize::from(worker.recv(&mut [0; 4]).is_ok());
    }
    assert_eq!(requests, 30);
    for ms in [1150, 1151, 1152, 1153] {
        client.shown_picture();
        assert!(client.finish_frame(start + Duration::from_millis(ms)));
    }
    assert_eq!(worker.recv(&mut [0; 4]).unwrap(), 4);
    assert_eq!(worker.recv(&mut [0; 4]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
}

#[test]
fn corrupt_or_truncated_geometry_never_replaces_a_valid_frame() {
    let mut picture = Picture::default();
    let mut sample = frame(MODEL, -1, MAX_LINES as u32);
    let valid = sample.packet(MODEL, 3).unwrap();
    assert_eq!(valid.len(), MAX_PACKET);
    assert!(picture.decode(valid));
    let before = picture.lines.clone();
    for n in [0, 4, HEADER - 1, HEADER, MAX_PACKET - 1] {
        assert!(!picture.decode(&valid[..n]));
    }
    for (field, invalid) in [(8, 7), (10, 0), (10, 4), (10, 255)] {
        let mut bad = valid.to_vec();
        bad[MAX_PACKET - LINE + field] = invalid;
        assert!(!picture.decode(&bad));
    }
    let mut bad = valid.to_vec();
    bad[8..12].copy_from_slice(&u32::MAX.to_ne_bytes());
    assert!(!picture.decode(&bad));
    assert!(frame(MODEL, 60, 513).packet(MODEL, 1).is_none());
    assert_eq!(picture.lines, before);
    let (mut client, worker) = fixture();
    client.select(true);
    client.shown_picture();
    let mut huge = frame(MODEL, 60, 512).packet(MODEL, 1).unwrap().to_vec();
    huge.extend([0; 20]);
    worker.send(&huge).unwrap();
    assert!(!client.finish_frame(Instant::now()));
}

#[test]
fn full_or_disconnected_socket_does_not_block_the_supervisor() {
    let (mut client, peer) = fixture();
    client.select(true);
    let mut sent = 0;
    while client.socket.send(&1_u32.to_ne_bytes()).is_ok() {
        sent += 1;
        assert!(sent < 100_000);
    }
    client.shown_picture();
    assert!(client.finish_frame(Instant::now()));
    assert!(client.requested.is_none());
    drop(peer);
    client.shown_picture();
    assert!(!client.finish_frame(Instant::now()));
}

/// Opt in with CLAP_PATH and KABELSALAT_MODEL_CLAPS (comma-separated IDs).
/// Only worker processes load plugins. The probe never opens an audio device.
#[test]
#[ignore = "requires a model-display instrument on the worker CLAP path"]
fn real_model_instrument_in_worker() {
    use crate::host::sandbox::spawn_sandboxed_clap;
    use crate::transport::Transport;
    let ids = std::env::var("KABELSALAT_MODEL_CLAPS").expect("specify KABELSALAT_MODEL_CLAPS");
    for id in ids.split(',') {
        let (mut voice, mut main) = spawn_sandboxed_clap(48000.0, id, None).unwrap();
        let client = main.model.as_mut().expect("worker advertised the display");
        assert!(!client.selected());
        client.select(true);
        let mut audio = [0.0; 512];
        let mut transport = Transport::default();
        let mut snapshots = Vec::new();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(3) && snapshots.len() < 3 {
            if let Some(frame) = client.shown_picture() {
                if snapshots.is_empty() {
                    assert_eq!(frame.key, None, "{id} before first note");
                    snapshots.push(frame.lines.clone());
                    voice.send_cc_rt(0, 2, 110);
                    voice.note_on(60, 0.8);
                } else if frame.key == Some(60) && snapshots.last() != Some(&frame.lines) {
                    snapshots.push(frame.lines.clone());
                }
            }
            assert!(client.finish_frame(Instant::now()));
            voice.render(&mut audio, transport);
            transport.advance(256, 48000.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        voice.note_off(60);
        voice.render(&mut audio, transport);
        assert_eq!(snapshots.len(), 3, "missing rest or moving model for {id}");
        let state = main.save_state().unwrap();
        main.load_state(&state).unwrap();
        let client = main.model.as_mut().unwrap();
        assert!(client.selected() && client.shown_picture().is_none(), "{id} retained its pre-load frame");
        client.select(false);
        assert!(client.picture.lines.is_empty());
        client.select(true);
        assert!(client.shown_picture().is_none());
        assert!(client.finish_frame(Instant::now()));
        let pid = main.worker_pid();
        // Force only this test's child to exit and verify that no display state
        // survives the supervisor's normal crash recovery.
        main.child.as_mut().unwrap().kill().unwrap();
        let start = Instant::now();
        while main.poll_recovery().is_none() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(main.worker_pid(), pid);
        let client = main.model.as_mut().unwrap();
        assert!(!client.selected() && client.picture.lines.is_empty());
        client.select(true);
        let start = Instant::now();
        while client.shown_picture().is_none() {
            assert!(start.elapsed() < Duration::from_secs(3), "{id} did not resume display after restart");
            assert!(client.finish_frame(Instant::now()));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(client.picture.key, None);
        println!("{id} · {} lines at rest · moving · recovered", snapshots[0].len());
    }
}

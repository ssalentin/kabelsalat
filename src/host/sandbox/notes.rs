//! MIDI-only CLAP worker. The parent uses exactly the same bounded input
//! ring, output block, recovery mechanism and parameter mirrors as for LV2
//! MIDI strips. Plugin lifecycle calls stay on the worker main thread.
use super::*;
use crate::host::note_fx;

pub(super) fn run(fd: RawFd, mut ctrl: UnixStream, id: String, sample_rate: f64) -> Result<()> {
    let shm = Lv2ShmRegion::from_inherited_fd(fd)?;
    let (mut main, mut processor, controls) =
        match note_fx::Main::open(&id, sample_rate, MAX_LV2_SHM_FRAMES, MAX_LV2_MIDI_EVENTS) {
            Ok(v) => v,
            Err(e) => {
                let _ = send_msg(&mut ctrl, &CtrlResp::Err(format!("{e:#}")));
                return Err(e);
            }
        };
    let meta: Vec<_> = controls
        .controls
        .iter()
        .map(|c| Lv2ControlDesc {
            index: c.id as usize,
            symbol: c.id.to_string(),
            name: c.name.clone(),
            min: c.min as f32,
            max: c.max as f32,
            default: c.default as f32,
            value: c.default as f32,
        })
        .collect();
    let blk = shm.block_mut();
    blk.worker_pid.store(std::process::id(), Ordering::Release);
    let p = blk.payload.get_mut();
    p.is_midi_fx = 1;
    p.control_count = meta.len() as u32;
    for (out, c) in p.controls.iter_mut().zip(&meta) {
        *out = c.value;
    }
    ctrl.set_read_timeout(Some(Duration::from_millis(16)))?;
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let (ready, rx) = std::sync::mpsc::sync_channel(0);
    let mut out = note_fx::Output::new(MAX_LV2_MIDI_EVENTS);
    let worker = std::thread::Builder::new().name("kabelsalat-worker-audio".into()).spawn(move || {
        let _priority = promote_worker_audio_thread(sample_rate);
        let b = shm.block();
        b.worker_alive.store(1, Ordering::Release);
        let _ = ready.send(());
        let mut last = 0;
        while !done.load(Ordering::Acquire) && b.worker_alive.load(Ordering::Acquire) != 0 {
            let seq = b.host_seq.load(Ordering::Acquire);
            if seq == last {
                futex_wait_timeout(&b.host_seq, last, 16_000_000);
                continue;
            }
            last = seq;
            // SAFETY: the acquired sequence grants the worker exclusive
            // access until the release-store below. The SPSC producer
            // cannot reuse a MIDI cell until we advance the tail.
            let p = unsafe { &mut *b.payload.get() };
            let tail = b.midi_in_tail.load(Ordering::Relaxed);
            let available = b.midi_in_head.load(Ordering::Acquire).wrapping_sub(tail);
            let len = available.min(MAX_LV2_MIDI_EVENTS as u32);
            let input = (0..len).map(|i| {
                let idx = tail.wrapping_add(i) as usize & (LV2_MIDI_RING_CAP - 1);
                // SAFETY: idx is in the acquired range above.
                unsafe { (*b.midi_in[idx].get()).bytes }
            });
            if p.reset_notes != 0 {
                processor.reset();
            }
            let cc = if p.controls_dirty != 0 { (p.control_count as usize).min(MAX_LV2_CONTROLS) } else { 0 };
            out.clear();
            let frames = p.frames.clamp(1, MAX_LV2_SHM_FRAMES as u32);
            let ok = processor.process(frames, input, &p.controls[..cc], &mut out);
            b.midi_in_tail.store(tail.wrapping_add(len), Ordering::Release);
            p.release_notes = u32::from(out.release || !ok);
            p.midi_out_count = out.messages.len() as u32;
            for (dst, &bytes) in p.midi_out.iter_mut().zip(&out.messages) {
                *dst = Lv2ShmMidiEvent { len: 3, bytes };
            }
            b.worker_seq.store(seq, Ordering::Release);
            futex_wake(&b.worker_seq);
            if !ok {
                break;
            }
        }
        b.worker_alive.store(0, Ordering::Release);
        processor.stop();
        processor
    })?;
    let result = (|| -> Result<()> {
        rx.recv()?;
        send_msg(
            &mut ctrl,
            &CtrlResp::InitLv2Ok {
                uri: id,
                is_instrument: false,
                is_midi_fx: true,
                reports_latency: false,
                has_midi_in: true,
                latency: 0,
                controls: meta,
                note_controls: Some(controls),
            },
        )?;
        while !worker.is_finished() && main.pump() {
            match recv_msg::<CtrlReq>(&mut ctrl) {
                Ok(CtrlReq::Shutdown) => {
                    let _ = send_msg(&mut ctrl, &CtrlResp::Ok);
                    return Ok(());
                }
                Ok(_) => send_msg(&mut ctrl, &CtrlResp::Err("Unsupported MIDI strip operation".into()))?,
                Err(e)
                    if e.downcast_ref::<std::io::Error>().is_some_and(|e| {
                        matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
                    }) => {}
                Err(_) => return Ok(()),
            }
        }
        bail!("Note effect stopped or requested a restart")
    })();
    stop.store(true, Ordering::Release);
    if let Ok(processor) = worker.join() {
        main.deactivate(processor);
    }
    result
}

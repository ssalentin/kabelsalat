//! Native PipeWire does not have JACK's xrun callback. The graph clock
//! advances across lost cycles even when the stream is never disconnected.
//! Read it on the process thread, then publish only counters to observers.
use super::{OpenedStream, OutputStream};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

/// struct pw_time in pipewire/stream.h. The caller supplies its size, so
/// older libraries fill only their prefix. No field past ticks is needed.
#[repr(C)]
#[derive(Default)]
pub(super) struct Time {
    now: i64,
    rate_num: u32,
    rate_denom: u32,
    ticks: u64,
    delay: i64,
    queued: u64,
    buffered: u64,
    queued_buffers: u32,
    available_buffers: u32,
    size: u64,
}

pub(super) type GetTime = unsafe extern "C" fn(*mut c_void, *mut Time, usize) -> c_int;

#[derive(Default)]
pub(super) struct Counters {
    samples: AtomicU64,
    gaps: AtomicU64,
    quantum: AtomicU64,
}

#[derive(Default)]
pub(super) struct Clock {
    previous: Option<(u64, u32, u32, usize)>,
    pub counts: Arc<Counters>,
}

impl Clock {
    /// Called only from the stream's process callback. get_time_n is
    /// explicitly RT safe. Missing samples invalidate the next comparison.
    pub unsafe fn read(&mut self, stream: *mut c_void, get_time: GetTime, frames: usize, rate: f64) {
        let mut t = Time::default();
        if unsafe { get_time(stream, &mut t, std::mem::size_of::<Time>()) } < 0 {
            self.previous = None;
            return;
        }
        if self.observe(t, frames, rate) {
            crate::bridge::XRUNS.fetch_add(1, Relaxed);
        }
    }

    fn observe(&mut self, t: Time, frames: usize, rate: f64) -> bool {
        if t.rate_num == 0 || t.rate_denom == 0 || frames == 0 {
            self.previous = None;
            return false;
        }
        let prev = self.previous.replace((t.ticks, t.rate_num, t.rate_denom, frames));
        self.counts.quantum.store(frames as u64, Relaxed);
        self.counts.samples.fetch_add(1, Relaxed);
        let Some((ticks, num, denom, previous_frames)) = prev else { return false };
        if (num, denom) != (t.rate_num, t.rate_denom) {
            return false;
        }
        // Graph ticks need not be at the stream sample rate. Allow rounding
        // and resampler drift, count a skipped quantum once, and use the
        // previous request across a live change of buffer size.
        let elapsed = t.ticks.saturating_sub(ticks) as f64 * num as f64 * rate / denom as f64;
        let gap = elapsed > previous_frames as f64 * 1.5;
        if gap {
            self.counts.gaps.fetch_add(1, Relaxed);
        }
        gap
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Reading {
    pub samples: u64,
    pub gaps: u64,
    pub quantum: u64,
}

impl OpenedStream {
    /// Some with zero samples means the PipeWire library did not supply
    /// a graph clock. It cannot certify an xrun-free run.
    pub(crate) fn pipewire_clock(&self) -> Option<Reading> {
        let OutputStream::PipeWire(pw) = &self.stream else { return None };
        Some(Reading {
            samples: pw.clock.samples.load(Relaxed),
            gaps: pw.clock.gaps.load(Relaxed),
            quantum: pw.clock.quantum.load(Relaxed),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_ticks_detect_missed_cycles_across_rate_and_quantum_changes() {
        let mut clock = Clock::default();
        let mut see = |ticks, frames, rate_denom| {
            clock.observe(Time { ticks, rate_num: 1, rate_denom, ..Time::default() }, frames, 48_000.)
        };
        assert!(!see(0, 256, 48_000));
        assert!(!see(256, 128, 48_000));
        assert!(see(512, 128, 48_000));
        assert!(!see(640, 128, 48_000));
        assert!(!see(768, 256, 44_100));
        assert!(!see(1003, 256, 44_100));
        assert!(see(1474, 256, 44_100));
        assert!(!see(0, 256, 0));
        assert!(!see(2500, 256, 48_000));
        assert_eq!(clock.counts.gaps.load(Relaxed), 2);
        assert_eq!(clock.counts.samples.load(Relaxed), 8);
    }
}

//! Some drivers deliver real audio callbacks on a normal-priority thread,
//! even after accepting a request for realtime processing. Only the driver
//! knows which thread renders. Publish its kernel ID on the first callback.
//! Affinity discovery, D-Bus and diagnostics run on a short-lived helper.
use super::OpenedStream;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct State {
    // Zero until the driver runs, negative when its callback has been dropped.
    tid: AtomicI32,
    checked: AtomicBool,
}

pub(super) struct Thread(Arc<State>);

pub(super) struct Setup {
    state: Arc<State>,
    sent: bool,
    finished: bool,
}

impl Setup {
    #[inline]
    pub(super) fn on_callback(&mut self) {
        if self.finished {
            return;
        }
        if !self.sent {
            self.sent = true;
            let tid = unsafe { libc::syscall(libc::SYS_gettid) } as i32;
            self.state.tid.store(tid, Ordering::Release);
            crate::bridge::record_current_thread_rt();
        }
        if self.state.checked.load(Ordering::Acquire) {
            // Confirm the actual scheduler even after a successful D-Bus reply.
            crate::bridge::record_current_thread_rt();
            self.finished = true;
        }
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.state.tid.store(-1, Ordering::Release);
    }
}

fn policy(tid: i32) -> Option<i32> {
    if tid <= 0 {
        return None;
    }
    let raw = unsafe { libc::sched_getscheduler(tid) };
    (raw >= 0).then_some(raw & !libc::SCHED_RESET_ON_FORK)
}

impl OpenedStream {
    pub(crate) fn render_policy(&self) -> Option<i32> {
        policy(self.render_thread.0.tid.load(Ordering::Acquire))
    }

    pub(crate) fn render_realtime(&self) -> Option<bool> {
        self.render_policy().map(|p| matches!(p, libc::SCHED_RR | libc::SCHED_FIFO))
    }
}

pub(super) fn prepare(rate: u32) -> (Setup, Thread) {
    let state = Arc::new(State::default());
    let setup = Setup { state: state.clone(), sent: false, finished: false };
    let report = Thread(state.clone());
    let promote = std::env::var_os("KABELSALAT_NO_RT").is_none();
    let result = std::thread::Builder::new().name("audio-setup".into()).spawn(move || {
        configure(&state, |tid| {
            let Some(initial) = policy(tid) else { return };
            if should_request(initial, promote) {
                if let Err(e) = request_priority(&state, tid, rate) {
                    eprintln!("audio: realtime render request failed ({e})");
                }
            }
            if state.tid.load(Ordering::Acquire) == tid {
                pin_to_fast_cores(&state, tid);
            }
        });
    });
    if let Err(e) = result {
        report.0.checked.store(true, Ordering::Release);
        eprintln!("audio: could not start render setup ({e})");
    }
    (setup, report)
}

fn configure(state: &State, apply: impl FnOnce(i32)) {
    // Paused PipeWire streams can be connected long before their first block.
    // Back off without imposing a startup deadline or making the driver wait.
    let mut pause = Duration::from_millis(1);
    let tid = loop {
        match state.tid.load(Ordering::Acquire) {
            -1 => return,
            0 => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            id => break id,
        }
    };
    apply(tid);
    state.checked.store(true, Ordering::Release);
}

fn should_request(policy: i32, promote: bool) -> bool {
    promote && (policy & !libc::SCHED_RESET_ON_FORK) == libc::SCHED_OTHER
}

fn request_priority(state: &State, tid: i32, rate: u32) -> anyhow::Result<()> {
    // Same process CPU limit and RR priority as audio_thread_priority 0.35.
    // Its remote API needs pthread_getschedparam on the driver thread. Use
    // RTKit's same-process method directly so the driver only publishes a TID.
    const SERVICE: &str = "org.freedesktop.RealtimeKit1";
    const PATH: &str = "/org/freedesktop/RealtimeKit1";
    anyhow::ensure!(
        rate > 0 && audio_thread_priority::atp_set_real_time_limit(rate, rate) == 0,
        "RTKit time limit unavailable"
    );
    let bus = dbus::Connection::get_private(dbus::BusType::System)?;
    let call = dbus::Message::new_method_call(SERVICE, PATH, SERVICE, "MakeThreadRealtime")
        .map_err(anyhow::Error::msg)?
        .append2(tid as u64, 10_u32);
    // Opening the bus can take time. A driver may have promoted the thread
    // itself or torn the stream down while we were waiting.
    if state.tid.load(Ordering::Acquire) == tid && policy(tid) == Some(libc::SCHED_OTHER) {
        bus.send_with_reply_and_block(call, 1500)?;
    }
    Ok(())
}

fn fast_cores(freqs: &[(usize, u64)]) -> Vec<usize> {
    let Some(max) = freqs.iter().map(|&(_, f)| f).max() else { return vec![] };
    if freqs.iter().all(|&(_, f)| f == max) {
        return vec![];
    }
    freqs.iter().filter_map(|&(cpu, f)| (f == max).then_some(cpu)).collect()
}

fn pin_to_fast_cores(state: &State, tid: i32) {
    // Never broaden a driver or user's CPU affinity. Read only the CPUs
    // this actual render thread may use, including on Apple Silicon.
    let mut allowed: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&allowed);
    if unsafe { libc::sched_getaffinity(tid, size, &mut allowed) } != 0 {
        return;
    }
    let freqs: Vec<_> = (0..libc::CPU_SETSIZE as usize)
        .filter(|&cpu| unsafe { libc::CPU_ISSET(cpu, &allowed) })
        .filter_map(|cpu| {
            let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_max_freq");
            let f = std::fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()?;
            Some((cpu, f))
        })
        .collect();
    let cores = fast_cores(&freqs);
    if cores.is_empty() || state.tid.load(Ordering::Acquire) != tid {
        return;
    }
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &c in &cores {
            libc::CPU_SET(c, &mut set);
        }
        if libc::sched_setaffinity(tid, size, &set) == 0 {
            eprintln!("audio: pinned render thread to P-cores {cores:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_normal_render_thread_gets_a_request_and_the_opt_out_wins() {
        assert!(should_request(libc::SCHED_OTHER, true));
        assert!(should_request(libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK, true));
        assert!(!should_request(libc::SCHED_OTHER, false));
        for other in [
            libc::SCHED_RR,
            libc::SCHED_FIFO,
            libc::SCHED_RR | libc::SCHED_RESET_ON_FORK,
            libc::SCHED_BATCH,
            libc::SCHED_IDLE,
            -1,
        ] {
            assert!(!should_request(other, true));
        }
    }

    #[test]
    fn affinity_only_narrows_a_heterogeneous_allowed_set() {
        assert!(fast_cores(&[]).is_empty());
        assert!(fast_cores(&[(1, 2000), (3, 2000)]).is_empty());
        assert_eq!(fast_cores(&[(1, 1200), (4, 2400), (6, 2400)]), [4, 6]);
    }

    #[test]
    fn startup_reports_the_callback_thread_off_thread_and_cancels_when_closed() {
        let state = Arc::new(State::default());
        let mut hook = Setup { state: state.clone(), sent: false, finished: false };
        let report = state.clone();
        let helper = std::thread::spawn(move || {
            configure(&report, |tid| {
                assert_ne!(tid, unsafe { libc::syscall(libc::SYS_gettid) } as i32);
                assert!(policy(tid).is_some());
            });
        });
        hook.on_callback();
        assert_eq!(state.tid.load(Ordering::Acquire), unsafe { libc::syscall(libc::SYS_gettid) } as i32);
        helper.join().unwrap();
        hook.on_callback();
        assert!(hook.finished);
        drop(hook);
        assert!(policy(state.tid.load(Ordering::Acquire)).is_none());
        configure(&state, |_| panic!("request after stream close"));
    }
}

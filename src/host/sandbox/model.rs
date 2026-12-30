//! Pull-only rack display for org.kabelsalat.model-display/1 (#552).
//! One nonblocking datagram pair per supporting instance. A request is a
//! subscription generation (zero means stop). A reply contains that generation,
//! a focused MIDI key, the line count and just the used lines, native endian.
//! Neither endpoint waits, and the audio shared memory is never involved.
use super::ClapVoiceMain;
use clap_sys::plugin::clap_plugin;
use std::cell::Cell;
use std::io;
use std::os::fd::{FromRawFd, RawFd};
use std::os::unix::net::UnixDatagram;
use std::time::{Duration, Instant};

const MAX_LINES: usize = 512;
const LINE: usize = 12;
const HEADER: usize = 12;
const MAX_PACKET: usize = HEADER + MAX_LINES * LINE;
const MODEL: usize = 764;
const LEGACY_MODEL: usize = 440;
const FRAME: usize = MODEL + 4 + MAX_LINES * LINE;
const LEGACY_FRAME: usize = LEGACY_MODEL + 4 + MAX_LINES * LINE;
const PERIOD: Duration = Duration::from_micros(33_333);
const LEASE: Duration = Duration::from_millis(250);
const DRAIN_LIMIT: usize = 8;

pub(super) fn channel() -> io::Result<(UnixDatagram, UnixDatagram)> {
    let (a, b) = UnixDatagram::pair()?;
    a.set_nonblocking(true)?;
    b.set_nonblocking(true)?;
    Ok((a, b))
}

/// Both versions share this prefix of ks_plugin_model_display_t. The later
/// detail/PCM entry points are deliberately outside the rack contract.
#[repr(C)]
struct Extension {
    set_observed: Option<unsafe extern "C" fn(*const clap_plugin, bool)>,
    render: Option<unsafe extern "C" fn(*const clap_plugin, *mut Buffer, u32) -> bool>,
}

// Both C structs contain only 32-bit words, byte arrays and 12-byte segments.
// Keep a full-size, 4-byte aligned output even for the short-size probe.
#[repr(C, align(4))]
struct Buffer([u8; FRAME]);

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
}

impl Buffer {
    fn packet(&mut self, layout: usize, generation: u32) -> Option<&[u8]> {
        let count = word(&self.0, layout) as usize;
        if count > MAX_LINES {
            return None;
        }
        // Reuse the tail of the unneeded model state as the short header.
        let start = layout + 4 - HEADER;
        self.0[start..start + 4].copy_from_slice(&generation.to_ne_bytes());
        self.0.copy_within(8..12, start + 4);
        Some(&self.0[start..layout + 4 + count * LINE])
    }
}

/// Only the worker main loop owns this object. Borrow the live instance for
/// every call, so there is no retained plugin pointer or reference in a frame.
pub(super) struct Worker {
    socket: UnixDatagram,
    observed: Option<Instant>,
    layout: Option<usize>,
    set_observed: unsafe extern "C" fn(*const clap_plugin, bool),
    render: unsafe extern "C" fn(*const clap_plugin, *mut Buffer, u32) -> bool,
}

impl Worker {
    /// Adopt the optional peer immediately, before any plugin code can exec.
    /// SAFETY: fd must be the owned end passed by spawn_worker_process.
    pub(super) unsafe fn inherit(fd: RawFd) -> Option<UnixDatagram> {
        let socket = unsafe { UnixDatagram::from_raw_fd(fd) };
        (unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0).then_some(socket)
    }

    pub(super) fn new(main: &mut ClapVoiceMain, socket: UnixDatagram) -> Option<Self> {
        let plugin = main.as_clap_mut()?.instance.plugin_handle().as_raw();
        // SAFETY: the initialized CLAP owns this extension for its lifetime.
        // Query on its main thread and require both rack callbacks.
        unsafe {
            let ext = plugin.get_extension?(plugin, c"org.kabelsalat.model-display/1".as_ptr());
            let ext = ext.cast::<Extension>().as_ref()?;
            Some(Self { socket, observed: None, layout: None, set_observed: ext.set_observed?, render: ext.render? })
        }
    }

    pub(super) fn stop(&mut self, main: &mut ClapVoiceMain) {
        if let Some(inner) = main.as_clap_mut() {
            self.unobserve(inner.instance.plugin_handle().as_raw());
        }
    }

    fn unobserve(&mut self, plugin: &clap_plugin) {
        if self.observed.take().is_some() {
            // SAFETY: same live plugin and main thread as in new.
            unsafe { (self.set_observed)(plugin, false) };
        }
    }

    pub(super) fn pump(&mut self, main: &mut ClapVoiceMain) {
        if let Some(inner) = main.as_clap_mut() {
            self.service(inner.instance.plugin_handle().as_raw(), Instant::now());
        }
    }

    fn service(&mut self, plugin: &clap_plugin, now: Instant) {
        let mut request = None;
        for _ in 0..DRAIN_LIMIT {
            let mut bytes = [0; 5];
            let Ok(n) = self.socket.recv(&mut bytes) else { break };
            if n == 4 {
                let generation = word(&bytes, 0);
                if generation == 0 {
                    self.unobserve(plugin);
                }
                request = Some(generation);
            }
        }
        // Also release when Wayland stops painting or a stop packet is lost.
        if self.observed.is_some_and(|last| now.duration_since(last) >= LEASE) {
            self.unobserve(plugin);
        }
        let Some(generation) = request.filter(|&g| g != 0) else { return };
        if self.observed.replace(now).is_none() {
            // SAFETY: only called from the worker main loop, after init.
            unsafe { (self.set_observed)(plugin, true) };
        }
        let mut frame = Buffer([0xff; FRAME]);
        // SAFETY: the buffer matches the largest ABI, and lives through each
        // synchronous call. A false result publishes nothing.
        let render = |frame: &mut Buffer, size: usize| unsafe { (self.render)(plugin, frame, size as u32) };
        let layout = match self.layout {
            Some(layout) => {
                if !render(&mut frame, layout + 4 + MAX_LINES * LINE) {
                    return;
                }
                layout
            }
            // Both releases accept larger buffers under the same extension ID.
            None if render(&mut frame, LEGACY_FRAME) => LEGACY_MODEL,
            None => {
                if !render(&mut frame, FRAME) {
                    return;
                }
                // A transient miss on the short probe followed by a successful
                // legacy write leaves the entire suffix untouched. Retry next
                // tick instead of interpreting line coordinates as a count.
                if frame.0[LEGACY_FRAME..].iter().all(|&b| b == 0xff) {
                    return;
                }
                MODEL
            }
        };
        self.layout = Some(layout);
        // An impossible count becomes a short rejected reply. Back pressure
        // simply drops this picture, including if the UI has already exited.
        let invalid = generation.to_ne_bytes();
        let _ = self.socket.send(frame.packet(layout, generation).unwrap_or(&invalid));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Segment {
    pub from: [u16; 2],
    pub to: [u16; 2],
    pub ink: u8,
    pub alpha: u8,
    pub width: u8,
}

#[derive(Default)]
pub(crate) struct Picture {
    pub key: Option<u8>,
    pub lines: Vec<Segment>,
}

impl Picture {
    fn decode(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < HEADER {
            return false;
        }
        let count = word(bytes, 8) as usize;
        if count > MAX_LINES || bytes.len() != HEADER + count * LINE {
            return false;
        }
        let lines = bytes[HEADER..].chunks_exact(LINE);
        if lines.clone().any(|line| line[8] >= 7 || !(1..=3).contains(&line[10])) {
            return false;
        }
        let key = word(bytes, 4);
        self.key = (key < 128).then_some(key as u8);
        self.lines.clear();
        self.lines.extend(lines.map(|line| {
            let coord = |n: usize| u16::from_ne_bytes([line[n], line[n + 1]]);
            Segment {
                from: [coord(0), coord(2)],
                to: [coord(4), coord(6)],
                ink: line[8],
                alpha: line[9],
                width: line[10],
            }
        }));
        true
    }
}

/// Owned by the supervisor of exactly one worker, never by a reusable rack
/// slot. Replacing the worker also replaces the socket, mode and cached lines.
pub(crate) struct Client {
    socket: UnixDatagram,
    generation: u32,
    selected: bool,
    drawn: Cell<bool>,
    requested: Option<Instant>,
    picture: Picture,
}

impl Client {
    pub(super) fn new(socket: UnixDatagram) -> Self {
        Self {
            socket,
            generation: 1,
            // Only model-capable workers have a client. Even with Model
            // selected, a subscription starts only when a visible face paints.
            selected: true,
            drawn: Cell::new(false),
            requested: None,
            picture: Picture::default(),
        }
    }

    pub(crate) fn selected(&self) -> bool {
        self.selected
    }

    pub(crate) fn select(&mut self, model: bool) {
        self.selected = model;
        if !model {
            self.hide();
        }
    }

    pub(crate) fn shown_picture(&self) -> Option<&Picture> {
        self.drawn.set(true);
        self.requested.filter(|last| last.elapsed() < LEASE && !self.picture.lines.is_empty()).map(|_| &self.picture)
    }

    pub(super) fn hide(&mut self) {
        self.drawn.set(false);
        if self.requested.take().is_some() {
            let _ = self.socket.send(&0_u32.to_ne_bytes());
            self.generation = self.generation.wrapping_add(1).max(1);
            self.picture.lines.clear();
        }
    }

    /// Called once after painting all views, including views without a rack.
    /// Disable the optional channel on a broken socket or malformed picture.
    pub(super) fn finish_frame(&mut self, now: Instant) -> bool {
        let visible = self.drawn.replace(false) && self.selected;
        if !visible || self.requested.is_some_and(|last| now.duration_since(last) >= LEASE) {
            self.hide();
        }
        if !visible {
            return true;
        }
        // One extra byte detects truncated oversized datagrams.
        let mut bytes = [0; MAX_PACKET + 1];
        for _ in 0..DRAIN_LIMIT {
            match self.socket.recv(&mut bytes) {
                Ok(n) if n < 4 => return false,
                Ok(n) => {
                    if word(&bytes, 0) == self.generation && !self.picture.decode(&bytes[..n]) {
                        return false;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
        }
        if self.requested.is_none_or(|last| now.duration_since(last) >= PERIOD) {
            match self.socket.send(&self.generation.to_ne_bytes()) {
                // Keep the 30 Hz cadence across e.g. 16 ms UI frames. Skip
                // missed periods after a stall instead of sending catch-up
                // requests in a burst.
                Ok(_) => {
                    let next = self.requested.map(|last| last + PERIOD);
                    self.requested = Some(next.filter(|t| now.duration_since(*t) < PERIOD).unwrap_or(now));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => return false,
            }
        }
        true
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.hide();
    }
}

#[cfg(test)]
pub(crate) fn fixture() -> (Client, UnixDatagram) {
    let (parent, child) = channel().unwrap();
    (Client::new(parent), child)
}

#[cfg(test)]
mod tests;

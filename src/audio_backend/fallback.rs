//! A failed backend must return both callbacks before we try another driver.
//! The active driver owns them exclusively. The same handoff returns the
//! app's live engine to the supervisor when an output is closed or replaced.
use super::{ActiveBackend, ErrorCb, RenderCb};
use anyhow::{bail, Context, Result};

struct Loan<T> {
    value: Option<T>,
    back: rtrb::Producer<T>,
}

impl<T> Loan<T> {
    fn new(value: T) -> (Self, rtrb::Consumer<T>) {
        let (back, receive) = rtrb::RingBuffer::new(1);
        (Self { value: Some(value), back }, receive)
    }

    fn get_mut(&mut self) -> &mut T {
        self.value.as_mut().expect("only Drop takes the callback")
    }
}

impl<T> Drop for Loan<T> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            // Each driver returns its callback once, when it releases the
            // closure. On success the receiver is already gone at shutdown.
            let _ = self.back.push(value);
        }
    }
}

/// A single owner for state that must survive driver restarts. Only open and
/// close touch the queue. The callback has a direct mutable reference, with
/// no lock, wait or fallback to silence on a busy engine.
pub(crate) struct RenderState<T>(rtrb::Consumer<T>);

impl<T: Send + 'static> RenderState<T> {
    pub(crate) fn new(state: T) -> Self {
        let (mut send, receive) = rtrb::RingBuffer::new(1);
        assert!(send.push(state).is_ok(), "new render slot is empty");
        Self(receive)
    }

    pub(crate) fn callback(
        &mut self,
        mut render: impl FnMut(&mut T, &mut [f32], usize, Option<u64>) + Send + 'static,
    ) -> Result<RenderCb> {
        let state = self.0.pop().ok().context("the previous driver still owns the render state")?;
        let (mut loan, back) = Loan::new(state);
        self.0 = back;
        Ok(Box::new(move |buf, ch, lat| render(loan.get_mut(), buf, ch, lat)))
    }
}

pub(super) fn open<T>(
    mut render: RenderCb,
    mut error: ErrorCb,
    mut try_open: impl FnMut(ActiveBackend, RenderCb, ErrorCb) -> Result<T>,
) -> Result<T> {
    let mut failures = Vec::new();
    for backend in [ActiveBackend::PipeWire, ActiveBackend::Jack, ActiveBackend::Alsa] {
        let (mut audio, mut audio_back) = Loan::new(render);
        let (mut faults, mut faults_back) = Loan::new(error);
        match try_open(
            backend,
            Box::new(move |buf, ch, lat| audio.get_mut()(buf, ch, lat)),
            Box::new(move |fault| faults.get_mut()(fault)),
        ) {
            Ok(opened) => return Ok(opened),
            Err(e) => failures.push(format!("{}: {e}", backend.label())),
        }
        let retained =
            || format!("{} retained a callback after an open error ({})", backend.label(), failures.join("; "));
        render = audio_back.pop().ok().with_context(retained)?;
        error = faults_back.pop().ok().with_context(retained)?;
    }
    bail!("no audio backend available ({})", failures.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_backend::StreamFault;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    #[test]
    fn a_reopen_recovers_the_same_engine_after_driver_exit_and_failed_open() {
        let state = Box::new(0_u32);
        let id = std::ptr::from_ref(&*state) as usize;
        let mut slot = RenderState::new(state);
        let render = move |value: &mut Box<u32>, _: &mut [f32], _: usize, _: Option<u64>| {
            assert_eq!(std::ptr::from_ref(&**value) as usize, id);
            **value += 1;
        };
        let mut first = slot.callback(render).unwrap();
        assert!(slot.callback(render).is_err());
        std::thread::spawn(move || {
            for _ in 0..128 {
                first(&mut [], 2, None);
            }
        })
        .join()
        .unwrap();
        // An open can fail before the first block, including on every
        // backend tried by Auto. Never lose the live state in that case.
        let failed: Result<()> = open(slot.callback(render).unwrap(), Box::new(|_| {}), |_, _, _| bail!("offline"));
        assert!(failed.unwrap_err().to_string().contains("no audio backend available"));
        let mut next = slot
            .callback(move |value, _, _, _| {
                assert_eq!(std::ptr::from_ref(&**value) as usize, id);
                assert_eq!(**value, 128);
            })
            .unwrap();
        next(&mut [], 2, None);
    }

    #[test]
    fn auto_returns_the_same_live_callbacks_between_backends() {
        let count = Arc::new(AtomicU32::new(0));
        let errors = count.clone();
        let mut block = 0;
        let (mut render, mut error) = open(
            Box::new(move |buf, _, _| {
                block += 1;
                buf.fill(block as f32);
            }),
            Box::new(move |_| {
                errors.fetch_add(1, Ordering::Relaxed);
            }),
            |backend, mut audio, mut faults| {
                if backend == ActiveBackend::Alsa {
                    return Ok((audio, faults));
                }
                audio(&mut [0.; 2], 2, None);
                faults(StreamFault::Lost("offline".into()));
                bail!("backend unavailable")
            },
        )
        .unwrap();
        let mut buf = [0.; 2];
        render(&mut buf, 2, None);
        error(StreamFault::Xrun("fixture".into()));
        assert_eq!(buf, [3.; 2]);
        assert_eq!(count.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn auto_never_hands_a_live_driver_callback_to_a_second_backend() {
        let mut held = None;
        let result: Result<()> = open(Box::new(|_, _, _| {}), Box::new(|_| {}), |backend, audio, _| {
            assert_eq!(backend, ActiveBackend::PipeWire);
            held = Some(audio);
            bail!("unexpected shutdown")
        });
        assert!(result.unwrap_err().to_string().contains("retained a callback"));
    }
}

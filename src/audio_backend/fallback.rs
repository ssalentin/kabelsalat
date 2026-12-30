//! A failed backend must return both callbacks before we try another driver.
//! The active driver owns them exclusively. There is no mutex on each block.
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

    fn callback(&mut self) -> &mut T {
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
            Box::new(move |buf, ch, lat| audio.callback()(buf, ch, lat)),
            Box::new(move |fault| faults.callback()(fault)),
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

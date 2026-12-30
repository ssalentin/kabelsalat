//! Short, explicit bench captures. Keep the kernel's event timestamps, filter
//! by sender on every event and propagate input overruns. No app, MIDI output,
//! plugin or editor is involved. Only the bench runner persists valid input.
use super::Event;
use alsa::seq::{
    Addr, Event as SeqEvent, EventType, MidiEvent, PortCap, PortSubscribe, PortSubscribeIter, PortType, QuerySubsType,
    Seq,
};
use anyhow::{bail, ensure, Context, Result};
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

const MAX_EVENTS: usize = 100_000;

struct Options {
    name: String,
    source: Addr,
    seconds: u64,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let (mut name, mut seconds) = (None, None);
        while let Some(flag) = args.next() {
            let value = args.next().context("Expected --port FULL_NAME --seconds N")?;
            match flag.as_str() {
                "--port" if name.is_none() => name = Some(value),
                "--seconds" if seconds.is_none() => seconds = Some(value.parse::<u64>()?),
                _ => bail!("Expected --port FULL_NAME --seconds N"),
            }
        }
        let name = name.context("Specify one full ALSA input name")?;
        let source = name
            .rsplit_once(' ')
            .and_then(|(label, addr)| {
                let addr = addr.parse::<Addr>().ok()?;
                (label.contains(':') && (1..=253).contains(&addr.client) && (0..=253).contains(&addr.port))
                    .then_some(addr)
            })
            .context("Include the ALSA client and port numbers")?;
        let seconds = seconds.context("Specify a capture duration")?;
        ensure!((2..=55).contains(&seconds), "Choose a capture of 2 to 55 seconds");
        Ok(Self { name, source, seconds })
    }

    fn card(&self, seq: &Seq) -> Result<i32> {
        let addr = self.source;
        let client = seq.get_any_client_info(addr.client)?;
        let port = seq.get_any_port_info(addr)?;
        let name = format!("{}:{} {}:{}", client.get_name()?.trim(), port.get_name()?.trim(), addr.client, addr.port);
        ensure!(
            name == self.name
                && port.get_capability().contains(PortCap::READ | PortCap::SUBS_READ)
                && port.get_type().contains(PortType::HARDWARE),
            "The selected hardware MIDI input is unavailable"
        );
        let card = client.get_card()?;
        ensure!(card >= 0, "The selected port has no hardware card");
        Ok(card)
    }
}

/// Decode just the seven MIDI channel message families. In particular,
/// never copy, print or serialize SysEx payloads or system messages.
fn append(events: &mut Vec<Event>, decoder: &MidiEvent, source: Addr, ev: &mut SeqEvent<'_>) -> Result<()> {
    use EventType::*;
    ensure!(ev.get_type() != PortUnsubscribed, "MIDI input disconnected");
    if ev.get_source() != source
        || !matches!(ev.get_type(), Noteon | Noteoff | Keypress | Controller | Pgmchange | Chanpress | Pitchbend)
    {
        return Ok(());
    }
    ensure!(events.len() < MAX_EVENTS, "MIDI capture exceeded its event limit");
    let ms = ev.get_time().context("Missing ALSA timestamp")?.as_millis() as u64;
    let mut bytes = [0; 3];
    let len = decoder.decode(&mut bytes, ev)?;
    ensure!((2..=3).contains(&len), "Incomplete MIDI channel message");
    events.push(Event { ms, bytes: bytes[..len].to_vec() });
    Ok(())
}

fn subscribe(seq: &Seq, source: Addr) -> Result<Addr> {
    let queue = seq.alloc_named_queue(c"Capture timestamps")?;
    let port =
        seq.create_simple_port(c"Private capture", PortCap::WRITE | PortCap::NO_EXPORT, PortType::APPLICATION)?;
    let dest = Addr { client: seq.client_id()?, port };
    let sub = PortSubscribe::empty()?;
    sub.set_sender(source);
    sub.set_dest(dest);
    sub.set_queue(queue);
    sub.set_time_update(true);
    sub.set_time_real(true);
    seq.control_queue(queue, EventType::Start, 0, None)?;
    seq.drain_output()?;
    seq.subscribe_port(&sub)?;
    Ok(dest)
}

fn collect(seq: &Seq, source: Addr, dest: Addr, duration: Duration) -> Result<Vec<Event>> {
    let decoder = MidiEvent::new(3)?;
    decoder.enable_running_status(false);
    let mut events = Vec::new();
    let mut input = seq.input();
    let until = Instant::now() + duration;
    while Instant::now() < until {
        match input.event_input() {
            Ok(mut ev) => append(&mut events, &decoder, source, &mut ev)?,
            Err(e) if e.errno() == libc::EAGAIN => std::thread::sleep(Duration::from_millis(1)),
            Err(e) if e.errno() == libc::EINTR => continue,
            Err(e) => return Err(e).context("ALSA capture interrupted or overrun"),
        }
    }
    // A reconnected device may reuse the same client number, but the
    // kernel drops the original subscription on unplug.
    let mut subscriptions = PortSubscribeIter::new(seq, dest, QuerySubsType::WRITE);
    ensure!(
        subscriptions.next().is_some_and(|s| s.get_sender() == source) && subscriptions.next().is_none(),
        "The original MIDI subscription changed"
    );
    Ok(events)
}

pub(crate) fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let opts = Options::parse(args)?;
    ensure!(!io::stdout().is_terminal(), "Use the private stage-bench.py capture option");
    let seq = Seq::open(None, None, true)?;
    seq.set_client_name(c"kabelsalat bench capture")?;
    let card = opts.card(&seq)?;
    let dest = subscribe(&seq, opts.source)?;
    let events = collect(&seq, opts.source, dest, Duration::from_secs(opts.seconds))?;
    ensure!(opts.card(&seq)? == card, "The selected device changed during capture");
    drop(seq);
    super::validate(&events, opts.seconds + 1, true)?;
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &events)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_address_and_bounded_duration_are_required() {
        let parse = |name: &str, seconds: &str| {
            Options::parse(["--port", name, "--seconds", seconds].map(str::to_owned).into_iter())
        };
        let name = "EWI5000:EWI5000 MIDI 1 24:0";
        assert_eq!(parse(name, "55").unwrap().source, Addr { client: 24, port: 0 });
        for port in ["24:0", "EWI", "EWI:EWI -1:2", "EWI:EWI 24:255", "EWI:EWI 280:0", "System:Timer 0:0"] {
            assert!(parse(port, "2").is_err());
        }
        for seconds in ["0", "1", "56", "-1"] {
            assert!(parse(name, seconds).is_err());
        }
    }

    #[test]
    fn channel_data_round_trips_at_the_original_time_and_system_data_stays_private() {
        let mut enc = MidiEvent::new(128).unwrap();
        let decoder = MidiEvent::new(3).unwrap();
        decoder.enable_running_status(false);
        let mut out = vec![];
        let data: &[&[u8]] = &[
            &[0xb7, 2, 90],
            &[0xb7, 34, 20],
            &[0x97, 60, 98],
            &[0xa7, 60, 71],
            &[0xc7, 9],
            &[0xd7, 4],
            &[0xe7, 60, 63],
            &[0x87, 60, 20],
        ];
        for (i, bytes) in data.iter().chain([&[0xf0, 3, 0xf7][..], &[0xf8][..]].iter()).enumerate() {
            let (_, ev) = enc.encode(bytes).unwrap();
            let mut ev = ev.unwrap();
            ev.schedule_real(3, false, Duration::from_millis(i as u64 * 8));
            let addr = ev.get_source();
            let other = Addr { client: addr.client + 1, port: addr.port };
            append(&mut out, &decoder, other, &mut ev).unwrap();
            append(&mut out, &decoder, addr, &mut ev).unwrap();
        }
        assert_eq!(out.len(), data.len());
        for (i, (e, expected)) in out.iter().zip(data).enumerate() {
            assert_eq!(e.bytes, *expected);
            assert_eq!(e.ms, i as u64 * 8);
        }
        let json = serde_json::to_vec(&out).unwrap();
        let copy: Vec<Event> = serde_json::from_slice(&json).unwrap();
        assert_eq!(super::super::validate(&copy, 2, true).unwrap(), 1 << 7);
    }

    #[test]
    fn private_subscription_receives_timestamped_events_from_our_own_virtual_source() {
        if !crate::alsaseq::available() {
            return;
        }
        let tx = Seq::open(None, None, true).unwrap();
        tx.set_client_name(c"kabelsalat isolated test").unwrap();
        let port = tx
            .create_simple_port(
                c"Fixture",
                PortCap::READ | PortCap::SUBS_READ,
                PortType::APPLICATION,
            )
            .unwrap();
        let source = Addr { client: tx.client_id().unwrap(), port };
        let rx = Seq::open(None, None, true).unwrap();
        let dest = subscribe(&rx, source).unwrap();
        let mut enc = MidiEvent::new(3).unwrap();
        for bytes in [[0xb7, 2, 90], [0xb7, 34, 14]] {
            let mut ev = enc.encode(&bytes).unwrap().1.unwrap();
            ev.set_direct();
            ev.set_subs();
            ev.set_source(port);
            tx.event_output(&mut ev).unwrap();
        }
        tx.drain_output().unwrap();
        let events = collect(&rx, source, dest, Duration::from_millis(75)).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].bytes, [0xb7, 34, 14]);
        drop(tx);
        assert!(collect(&rx, source, dest, Duration::from_millis(25)).is_err());
    }
}

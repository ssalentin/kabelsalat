//! Compressed and non-RIFF backing tracks. Runs on the decode thread only.
use super::PlayerData;
use anyhow::{ensure, Context, Result};
use std::path::Path;
use symphonia::core::{
    codecs::audio::AudioDecoderOptions, formats::{probe::Hint, TrackType}, io::MediaSourceStream,
};

pub fn is_backing_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else { return false };
    ["wav", "mp3", "flac", "ogg", "oga", "m4a", "aac", "aif", "aiff"]
        .iter().any(|e| ext.eq_ignore_ascii_case(e))
}

pub(super) fn probe_info(path: &Path, bytes: u64) -> Result<super::BackingInfo> {
    let mut hint = Hint::new();
    let format = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|ext| {
            hint.with_extension(ext);
            ext.to_ascii_uppercase()
        })
        .unwrap_or_default();
    let file = std::fs::File::open(path)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let reader = symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())?;
    let track = reader.default_track(TrackType::Audio).context("no audio track")?;
    let params = track.codec_params.as_ref().and_then(|c| c.audio()).context("unknown audio codec")?;
    let sample_rate = params.sample_rate;
    let channels = params.channels.as_ref().map(|c| c.count() as u16);
    let bits = params.bits_per_sample.map(|b| b as u16);
    let duration = track
        .time_base
        .and_then(|tb| track.duration.and_then(|d| tb.calc_duration(d)))
        .map(|t| t.as_secs_f64())
        .or_else(|| {
            track.num_frames.and_then(|n| sample_rate.filter(|&sr| sr > 0).map(|sr| n as f64 / sr as f64))
        });
    Ok(super::BackingInfo { duration, sample_rate, channels, bits, format, bytes })
}

pub(super) fn decode(path: &Path, current: impl Fn() -> bool) -> Result<PlayerData> {
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }
    let file = std::fs::File::open(path)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut reader = symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())?;
    let track = reader.default_track(TrackType::Audio).context("no audio track")?;
    let id = track.id;
    let params = track.codec_params.as_ref().and_then(|c| c.audio()).context("unknown audio codec")?;
    // Honor encoder delay and padding when present, including MP3's LAME tag.
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default().gapless(true))?;
    let mut stereo = Vec::new();
    let mut packet_buf = Vec::<f32>::new();
    let mut rate = 0;
    while let Some(packet) = reader.next_packet()? {
        ensure!(current(), "superseded backing track");
        if packet.track_id != id { continue; }
        let audio = decoder.decode(&packet)?;
        if audio.is_empty() { continue; }
        let channels = audio.spec().channels().count();
        ensure!(channels > 0 && audio.spec().rate() > 0, "invalid audio stream");
        ensure!(rate == 0 || rate == audio.spec().rate(), "sample rate changed mid-track");
        rate = audio.spec().rate();
        packet_buf.resize(audio.samples_interleaved(), 0.0);
        audio.copy_to_slice_interleaved(&mut packet_buf);
        stereo.try_reserve(audio.frames() * 2).context("backing track too large")?;
        for frame in packet_buf.chunks_exact(channels) {
            let pair = [frame[0], frame[1.min(channels - 1)]];
            ensure!(pair.iter().all(|v| v.is_finite()), "invalid audio samples");
            stereo.extend_from_slice(&pair);
        }
    }
    ensure!(!stereo.is_empty(), "no audio samples");
    Ok(PlayerData::from_samples(stereo, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backing_extensions_are_case_insensitive() {
        for file in ["A.FLAC", "A.wav", "A.Mp3", "A.ogg", "A.oga", "A.m4a", "a.aac", "a.aif", "a.AIFF"] {
            assert!(is_backing_file(Path::new(file)));
        }
        for file in ["", "mp3", "a.ogg.bak", "a.txt", "a.tsv", "a.json"] {
            assert!(!is_backing_file(Path::new(file)));
        }
    }

    #[test]
    fn stereo_mp3_seeks_and_loops_in_decoded_file_time() {
        use crate::control::{Command, PlayerAction};
        use crate::player::selftest::Rig;
        // A left-only first half and right-only second half make a stale
        // seek, channel collapse or a loop leaking past B audible in PCM.
        let path = std::env::temp_dir().join(format!("ksalat-stereo-{}.mp3", std::process::id()));
        let output = std::process::Command::new("ffmpeg").args([
            "-nostdin", "-v", "error", "-f", "lavfi", "-i",
            "aevalsrc=sin(2*PI*440*t)*lt(t\\,0.5)|sin(2*PI*660*t)*gte(t\\,0.5):s=44100:d=1",
            "-c:a", "libmp3lame",
        ]).arg(&path).output();
        let Ok(out) = output else { return };
        let errors = String::from_utf8_lossy(&out.stderr);
        if errors.contains("Unknown encoder") || errors.contains("not found") { return; }
        assert!(out.status.success(), "{errors}");
        let mut data = super::super::load_file(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.frames(), 44_100, "trim the MP3 encoder delay and padding");
        data.id = 19;
        data.autoplay = false;
        let mut r = Rig::new();
        r.load(data);
        r.run(128, 128, |p, _, _| assert!(p.iter().all(|&x| x == 0.0)));
        r.send(Command::SeekPlayer { file: 19, seconds: 0.7 });
        r.send(Command::PlayerTransport { file: 19, action: PlayerAction::Play });
        let peak = |p: &[f32], ch| p.iter().skip(ch).step_by(2).fold(0.0_f32, |v, x| v.max(x.abs()));
        r.run(4800, 240, |p, _, _| {
            assert!(peak(p, 0) < 0.01 && peak(p, 1) > 0.5);
        });
        let ab = PlayerAction::SetLoop { start: 0.123, end: 0.423 };
        r.send(Command::PlayerTransport { file: 19, action: ab });
        r.run(480, 120, |_, _, _| {}); // let the outgoing channel fade
        r.run(48_000, 240, |p, _, _| {
            assert!(peak(p, 1) < 0.01 && peak(p, 0) > 0.5);
        });
        assert_eq!(r.state().ab, Some((0.123, 0.423)));
    }

    /// FFmpeg is a fixture generator only. Playback never spawns a process.
    #[test]
    fn encoded_fixtures_keep_source_time_and_mono_channels() {
        use std::process::Command;
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("no ffmpeg for generating test audio");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ksalat-formats-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let result = std::panic::catch_unwind(|| {
            for (ext, codec) in [
                ("wav", "pcm_s16le"), ("mp3", "libmp3lame"), ("flac", "flac"),
                ("ogg", "libvorbis"), ("m4a", "aac"), ("m4a", "alac"),
                ("aac", "aac"), ("aiff", "pcm_s16be"),
            ] {
                let path = dir.join(format!("138 bpm {codec}.{ext}"));
                let out = Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-f", "lavfi", "-i",
                    "sine=frequency=440:sample_rate=44100:duration=1", "-c:a", codec])
                    .arg(&path).output().unwrap();
                let errors = String::from_utf8_lossy(&out.stderr);
                if errors.contains("Unknown encoder") || errors.contains("not found") {
                    eprintln!("missing fixture encoder {codec}: {errors}");
                    continue;
                }
                assert!(out.status.success(), "{codec}: {errors}");
                let data = super::super::load_file(&path).unwrap_or_else(|e| panic!("{path:?}: {e:#}"));
                assert_eq!(data.sample_rate, 44100);
                assert_eq!(data.bpm, Some(138.0));
                let tolerance = if codec == "aac" { 0.06 } else { 0.001 };
                assert!((data.duration() - 1.0).abs() < tolerance, "{codec}: {}", data.duration());
                assert!(data.samples.chunks_exact(2).all(|s| s[0] == s[1]));
                assert!(data.samples.iter().any(|x| x.abs() > 0.05));
                if ext == "flac" {
                    let info = super::super::probe_backing_info(&path).unwrap();
                    assert_eq!(info.format, "FLAC");
                    assert_eq!(info.sample_rate, Some(44100));
                    assert_eq!(info.channels, Some(1));
                    assert!(info.bits.is_some());
                    assert_eq!(info.bytes, std::fs::metadata(&path).unwrap().len());
                    assert!((info.duration.unwrap() - data.duration()).abs() < 1e-6);
                }
                eprintln!("{codec}/{ext}: {} frames", data.frames());
            }
            let bad = dir.join("broken.mp3");
            std::fs::write(&bad, b"not an MP3").unwrap();
            assert!(super::super::load_file(&bad).is_err());
        });
        std::fs::remove_dir_all(dir).unwrap();
        if let Err(e) = result { std::panic::resume_unwind(e); }
    }
}

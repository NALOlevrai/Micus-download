//! Generated test sounds and projects (sines, noise bursts, silence): the repo holds no audio files.

use crate::core::{
    model::{Block, Project, Source, SourceInfo, Track},
    session::Meta,
    songs::Song,
};
use std::{path::PathBuf, sync::Arc};

/// Speech-like test signal: noise bursts under a slow envelope, `secs` long, stereo 48 kHz.
pub fn tone(name: &str, secs: f64, spikes: &[f64]) -> Arc<Source> {
    let rate = 48_000u32;
    let n = (secs * rate as f64) as usize;
    let mut seed = 0x2545_f491u32;
    let mut l = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / rate as f64;
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let noise = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let env = (0.35 + 0.25 * (t * 1.7).sin() + 0.2 * (t * 0.43 + 1.0).sin() * (t * 5.3).sin()).abs() as f32;
        let tone = (t * 220.0 * std::f64::consts::TAU).sin() as f32;
        l.push((noise * 0.6 + tone * 0.4) * env * 0.75);
    }
    for &s in spikes {
        let at = (s * rate as f64) as usize;
        for (k, x) in l.iter_mut().skip(at).take(240).enumerate() {
            *x = if k % 2 == 0 { 1.0 } else { -1.0 };
        }
    }
    let r = l.iter().map(|x| x * 0.9).collect();
    let info = SourceInfo { name: name.into(), path: Some(PathBuf::from(format!("{name}.wav"))), codec: "wav".into(), lossless: true, bit_depth: Some(16), ..Default::default() };
    Arc::new(Source::new(rate, vec![l, r], info))
}

/// What a recording's writer would have collected after `secs` of a speech-like take.
/// The editor mockup: 4:12 of audio in two blocks with a gap, clipped spikes in the second.
pub fn demo_project() -> Project {
    let rate = 48_000u64;
    let s = tone("interview_raw", 252.56, &[178.0, 187.0, 196.0]);
    let a = 125 * rate;
    let gap = 15 * rate;
    let b_len = s.len() - a;
    Project {
        sample_rate: 48_000,
        channels: 2,
        tracks: vec![Track::new(
            "interview_raw",
            vec![
                Block { offset: 0, source: s.clone(), start: 0, len: a, fx: None, name: None },
                Block { offset: a + gap, source: s, start: a, len: b_len, fx: None, name: None },
            ],
        )],
        ..Default::default()
    }
}

/// The multitrack mockup: music, voice in three takes, a quieter second take, muted ambience.
pub fn multitrack_project() -> Project {
    let sec = |s: f64| (s * 48_000.0) as u64;
    // Blocks as (start, end) seconds on the timeline, each playing its own part of one source.
    let track = |name: &str, file: &str, gain: f32, spikes: &[f64], at: &[(f64, f64)]| {
        let s = tone(file, 252.0, spikes);
        let s = if gain == 1.0 { s } else { Arc::new(Source::new(48_000, s.data.iter().map(|c| c.iter().map(|x| x * gain).collect()).collect(), s.info.clone())) };
        Track::new(name, at.iter().map(|&(a, b)| Block { offset: sec(a), source: s.clone(), start: sec(a), len: sec(b) - sec(a), fx: None, name: None }).collect())
    };
    let mut music = track("Music", "theme", 1.0, &[166.7, 176.2], &[(0.0, 123.8), (133.6, 251.9)]);
    music.volume_db = -3.0;
    let mut voice = track("Voice", "voice_a", 1.0, &[], &[(9.5, 100.0)]);
    voice.pan = -0.25;
    let (b, c) = (track("", "voice_b", 1.0, &[], &[(109.5, 171.0)]), track("", "voice_c", 1.0, &[], &[(181.0, 240.5)]));
    voice.blocks.extend(b.blocks.into_iter().chain(c.blocks));
    let mut take = track("Take 2", "take2_a", 0.45, &[], &[(4.8, 78.6)]);
    take.blocks.extend(track("", "take2_b", 0.3, &[], &[(88.0, 142.9)]).blocks);
    take.volume_db = -6.0;
    let mut room = track("Ambience", "room", 0.8, &[], &[(0.0, 112.0), (121.4, 159.5), (214.0, 252.0)]);
    room.mute = true;
    room.volume_db = -12.0;
    Project { sample_rate: 48_000, channels: 2, tracks: vec![music, voice, take, room], ..Default::default() }
}

/// An interview with pauses (near-silence at -60 dB) at these source times, as in the Find silences
/// mockup: the editor demo layout (two blocks, 15 s gap) without the clipped spikes.
pub fn pauses_project() -> Project {
    let mut p = demo_project();
    let s = tone("interview_raw", 252.56, &[]);
    let mut data = s.data.clone();
    for (a, b) in [(19.5, 24.0), (46.5, 51.0), (80.0, 81.5), (104.0, 109.5), (120.0, 125.0), (135.5, 140.0), (193.5, 199.0), (222.0, 225.0)] {
        for ch in &mut data {
            ch[(a * 48_000.0) as usize..(b * 48_000.0) as usize].iter_mut().for_each(|x| *x *= 0.002);
        }
    }
    let s = Arc::new(Source::new(48_000, data, s.info.clone()));
    for b in &mut p.tracks[0].blocks {
        b.source = s.clone();
    }
    p
}

/// A record side for the Find clicks mockup: a smooth chord with a slow swell and short clicks.
pub fn vinyl_project() -> Project {
    let rate = 44_100usize;
    let n = rate * 90;
    let swell = |t: f32| 0.55 + 0.25 * (t * 1.3).sin() + 0.1 * (t * 3.1).sin();
    // Low-passed noise (music-like: dense on screen, smooth sample to sample) over a soft chord.
    let mut seed = 0x9e37_79b9u32;
    let (mut a, mut b) = (0.0f32, 0.0f32);
    let mut l: Vec<f32> = (0..n)
        .map(|i| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
            a += (noise - a) * 0.08;
            b += (a - b) * 0.08;
            let t = i as f32 / rate as f32;
            let w = std::f32::consts::TAU * t;
            (b * 2.2 + (w * 110.0).sin() * 0.12 + (w * 220.0).sin() * 0.08) * swell(t)
        })
        .collect();
    for (t, a) in [(62.85, 0.5), (63.95, -0.45), (65.15, 0.6), (66.22, 0.12), (67.23, -0.55)] {
        let i = (t * rate as f64) as usize;
        l[i] += a;
        l[i + 1] -= a * 0.6;
    }
    let r = l.iter().map(|x| x * 0.95).collect();
    let info = SourceInfo { name: "vinyl_side_a".into(), path: Some(PathBuf::from("vinyl_side_a.flac")), codec: "flac".into(), lossless: true, bit_depth: Some(16), ..Default::default() };
    Project::from_source(Arc::new(Source::new(rate as u32, vec![l, r], info)))
}

/// The songs mockup: a guitar, a voice in three takes and a beat in three, about 3:50 long.
pub fn songs_project() -> Project {
    let sec = |s: f64| (s * 48_000.0) as u64;
    let track = |name: &str, db: f32, blocks: &[(&str, f64, f64)]| {
        let blocks = blocks.iter().map(|&(file, a, b)| {
            let s = tone(file, b - a, &[]);
            Block { offset: sec(a), start: 0, len: s.len(), source: s, fx: None, name: None }
        });
        Track { volume_db: db, ..Track::new(name, blocks.collect()) }
    };
    Project {
        sample_rate: 48_000,
        channels: 2,
        tracks: vec![
            track("Guitar", -3.0, &[("guitar_a", 0.5, 102.0), ("guitar_b", 112.0, 212.0)]),
            track("Voice", 0.0, &[("voice_a", 14.0, 83.0), ("voice_b", 93.0, 167.0), ("voice_c", 176.0, 230.0)]),
            track("Beat", -6.0, &[("beat_a", 5.0, 71.0), ("beat_b", 76.0, 143.0), ("beat_c", 148.0, 214.0)]),
        ],
        ..Default::default()
    }
}

/// The instrument mockups: the guitar and the beat, plus a Soft piano track when `sound` is given.
pub fn instrument_project(piano: Option<crate::core::instrument::Sound>) -> Project {
    let mut p = songs_project();
    p.tracks.remove(1);
    if let Some(s) = piano {
        p.tracks.push(Track::new_instrument("Soft piano", "Soft piano", s));
    }
    p
}

/// The instrument project with takes on the piano track, as in the mockup: take 1 (20.5 s to 1:16) and, unless
/// `only_first`, take 2 (1:28 to 2:30). Each is a block of notes, rendered.
pub fn instrument_takes(sound: crate::core::instrument::Sound, only_first: bool) -> Project {
    use crate::core::instrument::{render::test_block, Note};
    let rate = 48_000u64;
    let take = |notes: &[(f64, f64, u8)]| -> Vec<Note> { notes.iter().map(|&(at, len, key)| Note { start: (at * rate as f64) as u64, len: (len * rate as f64) as u64, key, velocity: 100, bend: Default::default() }).collect() };
    let one = take(&[(0.5, 2.0, 64), (3.0, 1.0, 67), (5.0, 0.6, 62), (6.0, 1.5, 64), (9.0, 0.5, 60), (10.0, 2.2, 67), (14.0, 1.0, 72), (16.0, 1.0, 65), (18.0, 0.8, 64), (20.0, 2.5, 60), (24.0, 0.7, 62), (26.0, 1.8, 69), (30.0, 1.2, 64), (33.0, 0.9, 67), (36.0, 2.0, 60), (40.0, 1.5, 65), (44.0, 1.0, 62), (48.0, 2.5, 67)]);
    let two = take(&[(0.5, 1.5, 72), (3.0, 0.4, 65), (4.5, 1.0, 62), (7.0, 2.0, 60), (10.0, 0.5, 64), (12.0, 1.2, 69), (15.0, 0.6, 62), (18.0, 2.2, 67), (22.0, 0.8, 65), (25.0, 1.5, 60), (29.0, 0.6, 64), (32.0, 2.0, 62), (37.0, 1.0, 72), (41.0, 1.6, 64), (47.0, 0.7, 67), (52.0, 2.0, 60), (56.0, 1.0, 65)]);
    let mut p = instrument_project(Some(sound));
    let last = p.tracks.len() - 1;
    let mut blocks = vec![test_block(48_000, p.channels, rate * 41 / 2, rate * 55 + rate / 2, one, sound)];
    if !only_first {
        blocks.push(test_block(48_000, p.channels, rate * 88, rate * 62 + rate / 2, two, sound));
    }
    for (i, b) in blocks.iter_mut().enumerate() {
        std::sync::Arc::get_mut(&mut b.source).expect("new source").info.name = format!("take {}", i + 1);
    }
    p.tracks[last].blocks = blocks;
    p
}

/// The same project with the second Voice take's file gone: it plays as silence and is drawn hatched.
pub fn songs_project_missing() -> Project {
    let mut p = songs_project();
    let s = p.tracks[1].blocks[1].source.clone();
    p.tracks[1].blocks[1].source = Arc::new(Source::unloaded_from(s.id, s.rate, s.channels(), s.len(), s.info.clone(), None, None).into_missing());
    p
}

/// The panel's songs as in the mockup (newest first): name, noon UTC of its day in Dec 2026, seconds, exports.
pub fn songs_list(root: &std::path::Path, blank: bool) -> Vec<Song> {
    let day = |d: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_797_249_600 - (14 - d) * 86_400);
    let song = |name: &str, d: u64, secs: f64, exports: &[&str]| Song {
        name: name.into(),
        dir: root.join(name),
        worked: day(d),
        // A made-up picture: one to three tracks, as long as the song's name says.
        lanes: Some((0..1 + name.len() as u8 % 3).map(|i| crate::core::session::Lane { color: i, blocks: vec![[0.04 * i as f32, 0.45], [0.5 + 0.08 * i as f32, 0.96 - 0.1 * i as f32]] }).collect()),
        meta: Some(Meta { secs, ..Default::default() }),
        missing: 0,
        exports: exports.iter().map(PathBuf::from).collect(),
    };
    let mut v = vec![
        song("Night drive", 14, 168.2, &[r"C:\Users\You\Music\take 3.mp3", r"C:\Users\You\Music\final.wav"]),
        song("Boss theme", 13, 92.4, &[]),
        song("Rain loop", 12, 24.0, &[]),
        song("Menu jingle", 10, 9.0, &[]),
        song("Guitar idea", 8, 65.0, &[]),
        song("3 Dec 18h44", 3, 47.0, &[]),
    ];
    if blank {
        v.insert(0, Song { meta: None, ..song("14 Dec 15h20", 14, 0.0, &[]) });
    }
    v
}

/// A file that is not audio, to open for the error state.
pub fn broken_file() -> PathBuf {
    let path = std::env::temp_dir().join("micus-shots-data").join("corrupt_take.mp3");
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(&path, b"this is not audio at all, just text pretending to be an mp3");
    path
}

/// What a microphone hears in the voice screenshots: a phrase of about 9 s that ends on a long note, so the lane
/// is full (6 s) and the voice is still going when the picture is taken. (Hz, secs, glide to Hz, vibrato cents)
pub fn sung_signal() -> Arc<Vec<f32>> {
    use crate::core::instrument::pitch::tests::{voice, RATE};
    let mut sig = vec![0.0; RATE as usize / 5];
    let phrase: [(f32, f32, f32, f32); 11] = [(196.0, 0.6, 196.0, 0.0), (220.0, 0.5, 220.0, 0.0), (246.9, 0.9, 246.9, 25.0), (261.6, 0.4, 261.6, 0.0), (293.7, 0.7, 329.6, 0.0), (261.6, 0.5, 261.6, 0.0), (220.0, 0.8, 220.0, 20.0), (196.0, 0.5, 196.0, 0.0), (246.9, 0.4, 246.9, 0.0), (293.7, 0.9, 293.7, 30.0), (329.6, 3.0, 329.6, 35.0)];
    for (hz, secs, to, vib) in phrase {
        sig.extend(voice(secs, 0.2, |t| (hz + (to - hz) * t / secs) * (vib / 1200.0 * (std::f32::consts::TAU * 5.0 * t).sin()).exp2()));
        sig.extend(vec![0.0; RATE as usize / 8]);
    }
    Arc::new(sig)
}

/// `instrument_takes` for the voice screenshots: take 2 is the sung one (derived from pitch readings at Tune 70) and
/// the raw voice is on a muted "Voice" track under the instrument. `only_first`: take 2 is the one being recorded (not here yet).
pub fn instrument_voice(sound: crate::core::instrument::Sound, only_first: bool) -> Project {
    use crate::core::instrument::{pitch::Frame, render::test_block, sung::VoiceSrc};
    let rate = 48_000u64;
    let mut p = instrument_takes(sound, true);
    let (offset, len) = (rate * 88, rate * 62 + rate / 2);
    // 17 notes over the 62 s: (second, secs, Hz, glide to Hz)
    let phrase = [(0.5, 1.5, 523.0, 523.0), (3.0, 0.4, 349.0, 392.0), (4.5, 1.0, 293.7, 293.7), (7.0, 2.0, 261.6, 261.6), (10.0, 0.5, 329.6, 329.6), (12.0, 1.2, 440.0, 466.2), (15.0, 0.6, 293.7, 293.7), (18.0, 2.2, 392.0, 392.0), (22.0, 0.8, 349.0, 349.0), (25.0, 1.5, 261.6, 261.6), (29.0, 0.6, 329.6, 329.6), (32.0, 2.0, 293.7, 293.7), (37.0, 1.0, 523.0, 493.9), (41.0, 1.6, 329.6, 329.6), (47.0, 0.7, 392.0, 392.0), (52.0, 2.0, 261.6, 261.6), (56.0, 1.0, 349.0, 349.0)];
    let mut frames = vec![Frame::default(); 62 * 100 + 50];
    for (at, secs, hz, to) in phrase {
        for i in 0..(secs * 100.0) as usize {
            frames[(at * 100.0) as usize + i] = Frame::new(hz + (to - hz) * i as f32 / (secs * 100.0), 0.95, 0.1);
        }
    }
    let voice = VoiceSrc { frames, tune: 70, octave: 0, opts: Default::default(), scale: 0 };
    if !only_first {
        let last = p.tracks.len() - 1;
        let mut b = test_block(48_000, p.channels, offset, len, voice.notes(48_000), sound);
        std::sync::Arc::get_mut(&mut b.source).expect("new source").info.name = "take 2".into();
        p.tracks[last].blocks.push(b);
    }
    // The voice as recorded: a wavering tone under a slow envelope.
    let n = len as usize;
    let wave: Vec<f32> = (0..n).map(|i| { let t = i as f32 / 48_000.0; (0.28 + 0.22 * (t * 1.9).sin().abs()) * (t * 261.6 * std::f32::consts::TAU).sin() }).collect();
    let audio = Arc::new(Source::new(48_000, vec![wave.clone(), wave], SourceInfo { name: "voice".into(), ..Default::default() }));
    let mut track = Track::new("Voice", vec![Block { offset, source: audio, start: 0, len, fx: None, name: None }]);
    track.mute = true;
    p.tracks.push(track);
    p
}

/// Freesound results for the Sons tab shot: a long name, a long sound (no preview), and licences of each kind.
pub fn sound_hits() -> Vec<crate::core::freesound::Hit> {
    let hit = |id: u64, name: &str, secs: f64, license: &str| crate::core::freesound::Hit {
        id,
        name: name.into(),
        secs,
        user: "somebody".into(),
        license: format!("https://creativecommons.org/{license}/"),
        url: format!("https://freesound.org/people/somebody/sounds/{id}/"),
        lq: format!("https://cdn.freesound.org/previews/{id}-lq.mp3"),
        hq: format!("https://cdn.freesound.org/previews/{id}-hq.mp3"),
    };
    vec![
        hit(1, "Door slam heavy.wav", 2.4, "licenses/by/4.0"),
        hit(2, "Wooden door closing in an empty stone corridor, slow echo.flac", 6.8, "publicdomain/zero/1.0"),
        hit(3, "door_knock_03", 1.1, "licenses/by-nc/4.0"),
        hit(4, "Creaky door", 3.9, "licenses/by/4.0"),
        hit(5, "Fridge door", 0.9, "publicdomain/zero/1.0"),
        hit(6, "Door ambience, a long recording", 612.0, "licenses/by/4.0"),
    ]
}

/// Eight bars at 120 bpm played by the factory instruments (drums, bass, chords), each block rendered: waves as real
/// music draws them, where the test tones are all treble.
pub fn music_project() -> Project {
    use crate::core::instrument::{preset, render, Note};
    let beat = 24_000u64;
    let note = |at: u64, len: u64, key: u8, velocity: u8| Note { start: at, len, key, velocity, bend: Default::default() };
    let roots = [45u8, 41, 48, 43];
    let (mut drums, mut bass, mut chords) = (Vec::new(), Vec::new(), Vec::new());
    for bar in 0..8u64 {
        let (t, root) = (bar * 4 * beat, roots[bar as usize % 4]);
        for i in 0..8u64 {
            let at = t + i * beat / 2;
            drums.push(note(at, beat / 4, 42, if i % 2 == 0 { 70 } else { 45 }));
            match i {
                0 | 5 => drums.push(note(at, beat / 4, 36, 115)),
                2 | 6 => drums.push(note(at, beat / 4, 38, 105)),
                _ => {}
            }
        }
        bass.extend([(0, 3), (3, 2), (6, 2)].map(|(at, len)| note(t + at * beat / 2, len * beat / 2 - 1000, root - 12, 100)));
        let third = if root == 45 { 3 } else { 4 };
        chords.extend([0, third, 7].map(|step| note(t + beat, 3 * beat - 2000, root + 12 + step, 80)));
    }
    let track = |name: &str, sound: &str, notes: Vec<Note>| {
        let mut b = render::test_block(48_000, 2, 0, 32 * beat, notes, preset::factory(sound).expect("a factory sound"));
        // The sound alone, no notes kept: drawn as an imported file is.
        let data = render::render_source(&b.source, &Default::default()).expect("rendered").data.clone();
        b.source = Arc::new(Source::new(48_000, data, SourceInfo { name: sound.into(), ..Default::default() }));
        Track::new(name, vec![b])
    };
    let tracks = vec![track("Drums", "Drum kit", drums), track("Bass", "Fingered bass", bass), track("Chords", "Electric piano", chords)];
    Project { sample_rate: 48_000, channels: 2, tracks, ..Default::default() }
}

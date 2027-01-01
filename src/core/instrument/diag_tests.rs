#![allow(clippy::chunks_exact_to_as_chunks, clippy::needless_range_loop)]
//! Voice diagnosis on real voice (ignored: the audio is private, never committed).
//! Reads `src-*.f32` (raw voice, planar-interleaved stereo 48 kHz) from `$MICUS_DIAG` or `testdata/voice/`
//! and prints, per file and in total, what the Singer does live and what a take derives:
//! notes, share under 80 ms, jolts per voiced second, how far the heard pitch is from the note meant.
//!   cargo test --profile fast --lib diag_ -- --ignored --nocapture --test-threads=1
use super::pitch::{Detector, Frame};
use super::sung::{self, midi, Ev, Singer, VoiceOpts, VoiceSrc};
use std::path::{Path, PathBuf};

const RATE: u32 = 48_000;
const HOP: usize = 480;

fn dir() -> PathBuf {
    std::env::var("MICUS_DIAG").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice"))
}

fn load_f32(p: &Path) -> Vec<f32> {
    let b = std::fs::read(p).unwrap();
    let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    all[..all.len() / 2].to_vec()
}

fn detect(sig: &[f32], gate: Option<f32>) -> Vec<Frame> {
    let mut d = Detector::new(RATE);
    d.range = true;
    d.set_gate(gate);
    let mut out = Vec::new();
    for c in sig.chunks(HOP) {
        d.push(c, |f| out.push(f));
    }
    out
}

/// The room gate the live mic sets from the first second (mic.rs `room_gate`).
fn room_gate(fr: &[Frame]) -> Option<f32> {
    let mut lv: Vec<f32> = fr.iter().take(100).filter(|f| f.hz10 == 0).map(|f| f.level()).collect();
    if lv.len() < 30 {
        return None;
    }
    lv.sort_by(f32::total_cmp);
    Some((lv[lv.len() / 4] * 3.0).clamp(super::pitch::GATE_MIN, super::pitch::GATE_MAX))
}

/// Careful offline reference: YIN on a 43 ms window (24 kHz), voiced when the dip is < 0.2 and the window
/// rms > 0.004, then a 5-frame median. MIDI or NaN per frame.
fn reference(sig: &[f32], n: usize) -> Vec<f32> {
    let x: Vec<f32> = sig.chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])).collect();
    let (fs, w) = (24_000.0f32, 1024usize);
    let (tmin, tmax) = ((fs / 3000.0) as usize, (fs / 65.0) as usize);
    let mut d = vec![0.0f32; tmax + 2];
    let mut raw = vec![f32::NAN; n];
    for (k, r) in raw.iter_mut().enumerate() {
        let centre = ((k + 1) * HOP) as i64 / 2 - 288;
        let s0 = centre - (w as i64 + tmax as i64) / 2;
        if s0 < 0 || (s0 as usize + w + tmax + 1) >= x.len() {
            continue;
        }
        let s = &x[s0 as usize..s0 as usize + w + tmax + 1];
        let rms = (s[..w].iter().map(|v| v * v).sum::<f32>() / w as f32).sqrt();
        if rms < 0.004 {
            continue;
        }
        let mut acc = 0.0;
        d[0] = 1.0;
        for t in 1..=tmax {
            let mut e = 0.0f32;
            for j in 0..w {
                let q = s[j] - s[j + t];
                e += q * q;
            }
            acc += e;
            d[t] = if acc > 0.0 { e * t as f32 / acc } else { 1.0 };
        }
        let mut best = None;
        let mut t = tmin.max(2);
        while t < tmax {
            if d[t] < 0.15 {
                while t + 1 < tmax && d[t + 1] < d[t] {
                    t += 1;
                }
                best = Some(t);
                break;
            }
            t += 1;
        }
        let t = best.unwrap_or_else(|| (tmin.max(2)..tmax).min_by(|&a, &b| d[a].total_cmp(&d[b])).unwrap());
        if d[t] > 0.2 {
            continue;
        }
        let (a, b, c) = (d[t - 1], d[t], d[t + 1]);
        let den = a - 2.0 * b + c;
        let tt = t as f32 + if den.abs() > 1e-9 { 0.5 * (a - c) / den } else { 0.0 };
        *r = midi(fs / tt);
    }
    (0..n)
        .map(|k| {
            if raw[k].is_nan() {
                return f32::NAN;
            }
            let mut v: Vec<f32> = (k.saturating_sub(2)..(k + 3).min(n)).map(|j| raw[j]).filter(|v| !v.is_nan()).collect();
            v.sort_by(f32::total_cmp);
            v[v.len() / 2]
        })
        .collect()
}

/// The note the singer means at each reading (looks ahead): the semitone of the reference's median over +-80 ms;
/// NaN in transitions (it changes within 50 ms) and silence.
fn meant(r: &[f32]) -> Vec<f32> {
    let n = r.len();
    let m: Vec<f32> = (0..n)
        .map(|k| {
            if r[k].is_nan() {
                return f32::NAN;
            }
            let mut v: Vec<f32> = (k.saturating_sub(8)..(k + 9).min(n)).map(|j| r[j]).filter(|x| !x.is_nan()).collect();
            v.sort_by(f32::total_cmp);
            v[v.len() / 2].round()
        })
        .collect();
    (0..n).map(|k| if !m[k].is_nan() && (k.saturating_sub(5)..(k + 6).min(n)).all(|j| m[j] == m[k]) { m[k] } else { f32::NAN }).collect()
}

/// Note segments (key, start reading, end reading) and the played pitch per reading.
#[derive(Default)]
struct Stream {
    segs: Vec<(i32, u64, u64)>,
    played: Vec<f32>,
}

fn live(frames: &[Frame], tune: u8) -> Stream {
    let mut s = Singer::default();
    s.opts = VoiceOpts::ON;
    let mut st = Stream::default();
    let mut cur: Option<(i32, u64)> = None;
    for (i, f) in frames.iter().enumerate() {
        let mut evs = Vec::new();
        s.step(i as u64, *f, tune, |e| evs.push(e));
        for e in evs {
            match e {
                Ev::On { i, key, .. } | Ev::Move { i, key, .. } => {
                    if let Some((k, a)) = cur.replace((key, i)) {
                        st.segs.push((k, a, i));
                    }
                }
                Ev::Off { i } => {
                    if let Some((k, a)) = cur.take() {
                        st.segs.push((k, a, i.max(a + 1)));
                    }
                }
                Ev::Bend { .. } => {}
            }
        }
        st.played.push(s.heard().unwrap_or(f32::NAN));
    }
    if let Some((k, a)) = cur {
        st.segs.push((k, a, frames.len() as u64));
    }
    st
}

fn take(frames: &[Frame], tune: u8) -> Stream {
    let v = VoiceSrc { frames: frames.to_vec(), tune, octave: 0, opts: VoiceOpts::ON, scale: 0 };
    let mut st = Stream { segs: Vec::new(), played: vec![f32::NAN; frames.len()] };
    for n in sung::derive(&v, RATE) {
        let a = n.start / HOP as u64 + 2;
        let b = (n.start + n.len) / HOP as u64 + 2;
        st.segs.push((n.key as i32, a, b));
        for k in a..b.min(st.played.len() as u64) {
            st.played[k as usize] = n.key as f32 + n.bend.at(((k - a) * HOP as u64) as u32) as f32 / 100.0;
        }
    }
    st
}

#[derive(Default, Clone, Copy)]
struct Tot {
    notes: usize,
    short: usize,
    jolts: usize,
    secs: f32,
    off: usize,
    heard: usize,
    worst_jolts: f32,
}

impl Tot {
    fn add(&mut self, o: Tot) {
        (self.notes, self.short, self.jolts, self.secs, self.off, self.heard) = (self.notes + o.notes, self.short + o.short, self.jolts + o.jolts, self.secs + o.secs, self.off + o.off, self.heard + o.heard);
        self.worst_jolts = self.worst_jolts.max(o.worst_jolts);
    }
    fn line(&self, label: &str) -> String {
        let pct = |a: usize, b: usize| if b == 0 { 0.0 } else { 100.0 * a as f32 / b as f32 };
        format!("{label:<26} notes {:4} | <80ms {:4.1}% | jolts {:4.2}/s (worst file {:4.2}) | heard >50c off meant {:4.1}%", self.notes, pct(self.short, self.notes), self.jolts as f32 / self.secs.max(0.1), self.worst_jolts, pct(self.off, self.heard))
    }
}

/// Jolt = the played pitch moves > 40 cents in one reading while the reference moves < 20 cents.
fn measure(st: &Stream, r: &[f32], secs: f32) -> Tot {
    let jolts = (1..st.played.len())
        .filter(|&k| {
            let (p0, p1) = (st.played[k - 1], st.played[k]);
            !p0.is_nan() && !p1.is_nan() && (p1 - p0).abs() > 0.4 && r.get(k).zip(r.get(k - 1)).is_some_and(|(a, b)| !a.is_nan() && !b.is_nan() && (a - b).abs() < 0.2)
        })
        .count();
    let mt = meant(r);
    let (mut heard, mut off) = (0, 0);
    for j in 0..r.len() {
        let p = st.played.get(j).copied().unwrap_or(f32::NAN);
        if !mt[j].is_nan() && !p.is_nan() {
            heard += 1;
            off += ((p - mt[j]).abs() > 0.5) as usize;
        }
    }
    Tot { notes: st.segs.len(), short: st.segs.iter().filter(|s| s.2 - s.1 < 8).count(), jolts, secs, off, heard, worst_jolts: jolts as f32 / secs.max(0.1) }
}

/// Tune values measured, live and as a take.
const SETTINGS: [u8; 4] = [100, 75, 50, 0];

#[test]
#[ignore]
fn diag_voice() {
    let d = dir();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    assert!(!files.is_empty(), "no src-*.f32 in {}", d.display());
    let mut tot: Vec<(String, Tot)> = Vec::new();
    for p in &files {
        let sig = load_f32(p);
        let fr = detect(&sig, room_gate(&detect(&sig, None)));
        let r = reference(&sig, fr.len());
        let secs = r.iter().filter(|v| !v.is_nan()).count() as f32 / 100.0;
        println!("=== {}: voiced {secs:.1} s", p.file_stem().unwrap().to_string_lossy());
        for (kind, f) in [("live", live as fn(&[Frame], u8) -> Stream), ("take", take)] {
            for &a in &SETTINGS {
                let label = format!("{kind} tune {a}");
                let t = measure(&f(&fr, a), &r, secs);
                println!("  {}", t.line(&label));
                match tot.iter_mut().find(|(l, _)| *l == label) {
                    Some((_, x)) => x.add(t),
                    None => tot.push((label, t)),
                }
            }
        }
    }
    println!("=== TOTAL over {} files", files.len());
    for (l, t) in &tot {
        println!("  {}", t.line(l));
    }
}

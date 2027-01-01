//! Pitch shift that keeps the duration: a phase vocoder stretches the audio in time by the pitch
//! ratio (frames analysed every `ha` samples, laid down every `HS`, each bin's phase advanced by
//! its measured frequency), then rubato resamples it back to the original length, which moves
//! every frequency by the ratio. Our own ~100 lines on `realfft` (already used by rubato) rather
//! than a crate: the maintained Rust options are C++ bindings (signalsmith-stretch, rubberband,
//! a C++ build in CI) or unmaintained ports.

use super::{
    stream::{linked, Resample, Stage},
    Effect, Param,
};
use crate::core::{task::TaskCtl, Result};
use realfft::{num_complex::Complex32, ComplexToReal, RealFftPlanner, RealToComplex};
use std::{f32::consts::PI, sync::Arc};

const N: usize = 2048;
/// Synthesis hop: 4x overlap on output whatever the ratio.
const HS: usize = N / 4;
const BINS: usize = N / 2 + 1;

pub struct PitchShift;

impl Effect for PitchShift {
    fn key(&self) -> &'static str {
        "pitch"
    }
    fn name(&self) -> &'static str {
        "Pitch"
    }
    fn description(&self) -> &'static str {
        "Higher or lower, same length"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "semitones", label: "Semitones", default: 2.0, min: -12.0, max: 12.0, unit: "st" }]
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        // Analysis hop for the ratio; the rounding is under 3 cents.
        let ha = (HS as f32 / 2f32.powf(values[0] / 12.0)).round() as usize;
        if ha == HS {
            return Ok(());
        }
        let mut planner = RealFftPlanner::<f32>::new();
        let (fwd, inv) = (planner.plan_fft_forward(N), planner.plan_fft_inverse(N));
        // Stretch by HS/ha, then resample by ha/HS: same length, pitch × HS/ha. The channels go together (see `Stretch`).
        let mut stretch = Stretch::new(ha, audio.len(), fwd, inv);
        let mut back = audio.iter().map(|_| Resample::new(HS as u32, ha as u32)).collect::<Result<Vec<_>>>()?;
        let mut mid = vec![Vec::new(); audio.len()];
        let delay = (stretch.delay() as f64 * ha as f64 / HS as f64).round() as usize + back.first().map_or(0, Stage::delay);
        let mut chs: Vec<&mut [f32]> = audio.iter_mut().map(Vec::as_mut_slice).collect();
        let mut push = |input: &[Vec<f32>], out: &mut [Vec<f32>]| {
            mid.iter_mut().for_each(Vec::clear);
            stretch.push(input, &mut mid);
            back.iter_mut().zip(&mid).zip(out).try_for_each(|((b, m), o)| b.push(m, o))
        };
        linked(&mut chs, delay, &mut push, ctl, &|p| ctl.set_progress(p))
    }
}

/// The phase vocoder, all channels together: the peaks and how far their phase turns are found once, and every channel is turned by the
/// same angle, so what is between the channels (a voice in the centre, the width) stays as it was.
struct Stretch {
    ha: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    chs: Vec<Channel>,
    /// Per bin: how far the synthesis phase is turned from the analysed one, and the energy of all the channels.
    turn: Vec<f32>,
    energy: Vec<f32>,
    /// The spectral peaks and their new turn.
    peaks: Vec<(usize, f32)>,
    first: bool,
    frame: Vec<f32>,
}

struct Channel {
    /// Input not yet consumed; starts with a frame of zeros so the first output is complete.
    input: Vec<f32>,
    /// Overlap-add accumulator for the next `N` output samples.
    acc: Vec<f32>,
    spec: Vec<Complex32>,
    /// The spectrum of the frame before.
    last: Vec<Complex32>,
}

impl Stretch {
    fn new(ha: usize, channels: usize, fwd: Arc<dyn RealToComplex<f32>>, inv: Arc<dyn ComplexToReal<f32>>) -> Self {
        let window = (0..N).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / N as f32).cos()).collect();
        let (zeros, spec) = (vec![0.0; BINS], vec![Complex32::default(); BINS]);
        let chs = (0..channels).map(|_| Channel { input: vec![0.0; N], acc: vec![0.0; N], spec: spec.clone(), last: spec.clone() }).collect();
        Stretch { ha, fwd, inv, window, chs, turn: zeros.clone(), energy: zeros, peaks: Vec::new(), first: true, frame: vec![0.0; N] }
    }

    /// One frame from `input[at..at + N]` of each channel, added into its `acc`. Phase locking (Laroche and
    /// Dolson): only spectral peaks run their own phase; the bins around a peak keep their analysed
    /// offset to it, so each partial keeps its shape and level instead of smearing.
    fn frame(&mut self, at: usize) {
        self.energy.fill(0.0);
        for ch in &mut self.chs {
            for (i, f) in self.frame.iter_mut().enumerate() {
                *f = ch.input[at + i] * self.window[i];
            }
            let _ = self.fwd.process(&mut self.frame, &mut ch.spec);
            self.energy.iter_mut().zip(&ch.spec).for_each(|(e, s)| *e += s.norm_sqr());
        }
        let (ha, hs, e) = (self.ha as f32, HS as f32, &self.energy);
        self.peaks.clear();
        for k in (0..BINS).filter(|&k| e[k] > 0.0 && (k.saturating_sub(2)..(k + 3).min(BINS)).all(|j| e[j] <= e[k])) {
            // The phase is read on the channel where the peak is loudest: a sum would lose what is opposite in left and right.
            let loud = self.chs.iter().max_by(|a, b| a.spec[k].norm_sqr().total_cmp(&b.spec[k].norm_sqr()));
            let moved = loud.map_or(0.0, |c| c.spec[k].arg() - c.last[k].arg());
            let bin = 2.0 * PI * k as f32 / N as f32; // radians per sample
            // The peak's true frequency from how far its phase moved since the last frame.
            let mut d = moved - bin * ha;
            d -= 2.0 * PI * (d / (2.0 * PI)).round();
            let turn = if self.first { 0.0 } else { (self.turn[k] + (bin + d / ha) * hs - moved) % (2.0 * PI) };
            self.peaks.push((k, turn));
        }
        // Every bin follows its nearest peak.
        let mut p = 0;
        for k in 0..BINS {
            while p + 1 < self.peaks.len() && self.peaks[p + 1].0.abs_diff(k) < self.peaks[p].0.abs_diff(k) {
                p += 1;
            }
            self.turn[k] = self.peaks.get(p).map_or(0.0, |x| x.1);
        }
        self.first = false;
        // Hann² at 4x overlap sums to 1.5; the inverse FFT scales by N.
        let g = 1.0 / (N as f32 * 1.5);
        for ch in &mut self.chs {
            ch.last.copy_from_slice(&ch.spec);
            ch.spec.iter_mut().zip(&self.turn).for_each(|(s, t)| *s *= Complex32::from_polar(1.0, *t));
            ch.spec[0].im = 0.0;
            ch.spec[BINS - 1].im = 0.0;
            let _ = self.inv.process(&mut ch.spec, &mut self.frame);
            for (i, a) in ch.acc.iter_mut().enumerate() {
                *a += self.frame[i] * self.window[i] * g;
            }
        }
    }

    fn push(&mut self, input: &[Vec<f32>], out: &mut [Vec<f32>]) {
        self.chs.iter_mut().zip(input).for_each(|(c, i)| c.input.extend_from_slice(i));
        let mut at = 0;
        while self.chs.first().is_some_and(|c| c.input.len() - at >= N) {
            self.frame(at);
            // The first HS samples get no more frames: they are final.
            for (c, o) in self.chs.iter_mut().zip(out.iter_mut()) {
                o.extend_from_slice(&c.acc[..HS]);
                c.acc.copy_within(HS.., 0);
                c.acc[N - HS..].fill(0.0);
            }
            at += self.ha;
        }
        self.chs.iter_mut().for_each(|c| drop(c.input.drain(..at)));
    }

    /// With a frame of zeros in front, input sample x comes out at x·HS/ha + this.
    fn delay(&self) -> usize {
        (N as f64 / 2.0 + N as f64 / 2.0 * HS as f64 / self.ha as f64).round() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frequency of the strongest bin of a 16384-point spectrum, interpolated.
    fn dominant(x: &[f32], rate: u32) -> f32 {
        let n = 16_384;
        let mut buf: Vec<f32> = x[..n].iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (2.0 * PI * i as f32 / n as f32).cos())).collect();
        let mut spec = vec![Complex32::default(); n / 2 + 1];
        RealFftPlanner::<f32>::new().plan_fft_forward(n).process(&mut buf, &mut spec).unwrap();
        let m: Vec<f32> = spec.iter().map(|c| c.norm()).collect();
        let k = (1..m.len() - 1).max_by(|a, b| m[*a].total_cmp(&m[*b])).unwrap();
        // Parabolic interpolation between the neighbouring bins.
        let (a, b, c) = (m[k - 1], m[k], m[k + 1]);
        (k as f32 + 0.5 * (a - c) / (a - 2.0 * b + c)) * rate as f32 / n as f32
    }

    #[test]
    fn moves_the_dominant_frequency_and_keeps_the_length() {
        let rate = 48_000;
        let x: Vec<f32> = (0..rate as usize * 2).map(|i| (i as f32 * 440.0 * 2.0 * PI / rate as f32).sin() * 0.5).collect();
        for st in [7.0f32, -5.0, 12.0] {
            let mut a = vec![x.clone(), x.clone()];
            PitchShift.process(&mut a, rate, &[st], &TaskCtl::default()).unwrap();
            assert_eq!(a[0].len(), x.len());
            let want = 440.0 * 2f32.powf(st / 12.0);
            let got = dominant(&a[0][rate as usize / 2..], rate);
            assert!((got / want - 1.0).abs() < 0.005, "{st} st: {got:.1} Hz, want {want:.1}");
            assert_eq!(a[0], a[1]);
            // Level kept within 2 dB.
            let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
            let db = 20.0 * (rms(&a[0][10_000..80_000]) / rms(&x[10_000..80_000])).log10();
            assert!(db.abs() < 2.0, "{st} st: level {db:.1} dB");
        }
    }

    /// D16: a voice in the centre (here with a little noise of its own on each side) stays in the centre: the side does not come up against the middle.
    /// What is opposite in left and right is kept too.
    #[test]
    fn a_stereo_sound_keeps_its_centre() {
        let rate = 48_000;
        let partials = |f0: f32, amp: f32, i: usize| (1..12).map(|h| (i as f32 * f0 * h as f32 * 2.0 * PI / rate as f32 + h as f32).sin() * amp / h as f32).sum::<f32>();
        let mut seed = 1u32;
        let mut hiss = |amp: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1 << 23) as f32 - 1.0) * amp
        };
        // A breathy voice.
        let mid: Vec<f32> = (0..rate as usize * 2).map(|i| partials(180.0, 0.1, i) + hiss(0.25)).collect();
        let rms = |v: &mut dyn Iterator<Item = f32>| (v.skip(10_000).take(70_000).map(|s| s * s).sum::<f32>() / 70_000.0).sqrt();
        let width = |a: &[Vec<f32>]| 20.0 * (rms(&mut a[0].iter().zip(&a[1]).map(|(l, r)| l - r)) / rms(&mut a[0].iter().zip(&a[1]).map(|(l, r)| l + r))).log10();
        for st in [3.0f32, -4.0] {
            let mut a = [0, 1].map(|_| mid.iter().map(|m| m + hiss(0.03)).collect::<Vec<f32>>());
            let (before, l, r) = (width(&a), a[0].clone(), a[1].clone());
            PitchShift.process(&mut a, rate, &[st], &TaskCtl::default()).unwrap();
            // Each side on its own, as it was.
            let mut apart = [vec![l], vec![r]];
            apart.iter_mut().for_each(|c| PitchShift.process(c, rate, &[st], &TaskCtl::default()).unwrap());
            let apart = width(&apart.concat());
            println!("{st} st: side against middle {before:.1} dB -> {:.1} dB (each side on its own: {apart:.1} dB)", width(&a));
            assert!((width(&a) - before).abs() < 2.0 && apart > before + 2.0, "{st} st: {before:.1} -> {:.1} dB, apart {apart:.1}", width(&a));
            let mut o = [mid.clone(), mid.iter().map(|m| -m).collect::<Vec<f32>>()];
            PitchShift.process(&mut o, rate, &[st], &TaskCtl::default()).unwrap();
            assert!(o[0].iter().zip(&o[1]).all(|(l, r)| (l + r).abs() < 1e-4), "opposite sides stay opposite");
            let kept = 20.0 * (rms(&mut o[0].iter().copied()) / rms(&mut mid.iter().copied())).log10();
            assert!(kept.abs() < 2.0, "{st} st: level {kept:.1} dB");
        }
    }

    #[test]
    fn keeps_timing() {
        // A tone burst starting at 1 s still starts at 1 s (within 5 ms).
        let rate = 48_000usize;
        let x: Vec<f32> = (0..rate * 2).map(|i| if i < rate { 0.0 } else { (i as f32 * 0.07).sin() * 0.5 }).collect();
        for st in [5.0f32, -7.0] {
            let mut a = vec![x.clone()];
            PitchShift.process(&mut a, rate as u32, &[st], &TaskCtl::default()).unwrap();
            let onset = a[0].windows(240).position(|w| w.iter().map(|v| v * v).sum::<f32>() / 240.0 > 0.125 / 4.0).unwrap() + 120;
            assert!((onset as i64 - rate as i64).abs() < 240, "{st} st: starts at {onset}");
        }
    }

    #[test]
    fn zero_is_untouched() {
        let mut a = vec![vec![0.1, 0.2, 0.3]];
        PitchShift.process(&mut a, 48_000, &[0.0], &TaskCtl::default()).unwrap();
        assert_eq!(a[0], vec![0.1, 0.2, 0.3]);
    }
}

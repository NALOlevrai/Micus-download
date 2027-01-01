//! Noise reduction: RNNoise (nnnoiseless), a neural denoiser trained on speech. It runs at 48 kHz;
//! other rates are resampled to it and back on the fly.

use super::{
    stream::{per_channel, AtRate, Stage},
    Effect, Param,
};
use crate::core::{task::TaskCtl, Result};
use nnnoiseless::DenoiseState;

const RATE: u32 = 48_000;
const FRAME: usize = DenoiseState::FRAME_SIZE;
/// nnnoiseless works on 16-bit sample values.
const SCALE: f32 = 32768.0;

pub struct Denoise;

struct Rnn {
    st: Box<DenoiseState<'static>>,
    buf: Vec<f32>,
    frame: [f32; FRAME],
}

impl Stage for Rnn {
    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
        self.buf.extend(input.iter().map(|x| x * SCALE));
        let mut at = 0;
        while self.buf.len() - at >= FRAME {
            self.st.process_frame(&mut self.frame, &self.buf[at..at + FRAME]);
            out.extend(self.frame.iter().map(|x| x / SCALE));
            at += FRAME;
        }
        self.buf.drain(..at);
        Ok(())
    }

    /// Each output frame is the previous input frame (overlap-add of a two-frame window).
    fn delay(&self) -> usize {
        FRAME
    }
}

impl Effect for Denoise {
    fn key(&self) -> &'static str {
        "denoise"
    }
    fn name(&self) -> &'static str {
        "Noise reduction"
    }
    fn description(&self) -> &'static str {
        "Remove background noise. Tuned for voice."
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "denoise-amount", label: "Amount", default: 100.0, min: 0.0, max: 100.0, unit: "%" }]
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        let kept = 1.0 - values[0] / 100.0; // the share of the noise that stays
        let noisy = if kept > 0.0 { audio.to_vec() } else { Vec::new() };
        per_channel(audio, ctl, &|| {
            let rnn = Rnn { st: DenoiseState::new(), buf: Vec::new(), frame: [0.0; FRAME] };
            Ok(if rate == RATE { Box::new(rnn) } else { Box::new(AtRate::new(rate, RATE, rnn)?) })
        })?;
        for (clean, noisy) in audio.iter_mut().zip(&noisy) {
            clean.iter_mut().zip(noisy).for_each(|(c, n)| *c += (n - *c) * kept);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::effects::stream::tests::best_lag;

    /// Voice-like test signal: a 120 Hz glottal pulse train through two formant resonators, in
    /// 300 ms syllables with 300 ms pauses, plus steady white noise at about -35 dBFS.
    fn noisy_voice(rate: u32, secs: f32) -> (Vec<f32>, Vec<bool>) {
        let n = (rate as f32 * secs) as usize;
        let mut seed = 0x1234_5678u32;
        let mut noise = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        // Two-pole resonator coefficients.
        let reson = |f: f32, bw: f32| {
            let r = (-std::f32::consts::PI * bw / rate as f32).exp();
            (2.0 * r * (std::f32::consts::TAU * f / rate as f32).cos(), -r * r)
        };
        let (f1, f2) = (reson(700.0, 130.0), reson(1200.0, 150.0));
        let (mut a, mut b) = ([0.0f32; 2], [0.0f32; 2]);
        let period = rate as usize / 120;
        let mut out = Vec::with_capacity(n);
        let mut voiced = Vec::with_capacity(n);
        for i in 0..n {
            let on = (i * 10 / (rate as usize * 3)).is_multiple_of(2);
            let pulse = if on && i % period == 0 { 1.0 } else { 0.0 };
            let y1 = pulse + f1.0 * a[0] + f1.1 * a[1];
            a = [y1, a[0]];
            let y2 = y1 + f2.0 * b[0] + f2.1 * b[1];
            b = [y2, b[0]];
            out.push(y2 * 0.02 + noise() * 0.03);
            voiced.push(on);
        }
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        out.iter_mut().for_each(|x| *x *= 0.5 / peak);
        (out, voiced)
    }

    fn rms(x: &[f32], keep: impl Fn(usize) -> bool) -> f32 {
        let v: Vec<f32> = x.iter().enumerate().filter(|(i, _)| keep(*i)).map(|(_, v)| *v).collect();
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    fn check(rate: u32) {
        let (x, voiced) = noisy_voice(rate, 4.0);
        let mut a = vec![x.clone()];
        Denoise.process(&mut a, rate, &[100.0], &TaskCtl::default()).unwrap();
        let mut half = vec![x.clone()];
        Denoise.process(&mut half, rate, &[50.0], &TaskCtl::default()).unwrap();
        assert!(half[0].iter().zip(&a[0]).zip(&x).all(|((h, y), x)| (h - (x + y) * 0.5).abs() < 1e-5), "half way");
        let y = &a[0];
        assert_eq!(y.len(), x.len());
        // Skip the first second (the network settles) and the edges of each syllable.
        let settle = rate as usize;
        let edge = rate as usize / 20;
        let inside = |i: usize, want: bool| i > settle && (i.saturating_sub(edge)..i + edge).all(|j| voiced.get(j).is_none_or(|v| *v == want));
        let pause_drop = 20.0 * (rms(y, |i| inside(i, false)) / rms(&x, |i| inside(i, false))).log10();
        let voice_drop = 20.0 * (rms(y, |i| inside(i, true)) / rms(&x, |i| inside(i, true))).log10();
        assert!(pause_drop < -12.0, "{rate} Hz: noise only went down {pause_drop:.1} dB");
        assert!(voice_drop > -8.0, "{rate} Hz: voice went down {voice_drop:.1} dB");
        let mid = 2 * rate as usize;
        assert_eq!(best_lag(&x[mid..mid + 4000], &y[mid..mid + 4000], 600), 0, "{rate} Hz: output lines up with the input");
    }

    #[test]
    fn lowers_noise_keeps_voice_and_timing() {
        check(48_000);
        check(44_100);
    }
}

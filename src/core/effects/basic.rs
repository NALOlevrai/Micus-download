//! Simple sample-by-sample effects: Volume, fades, Remove DC offset, Reverse, Convert to mono.

use super::{Effect, Param};
use crate::core::{task::TaskCtl, Result};

const CHUNK: usize = 1 << 20;

/// Calls `f(channel, index of the chunk's first sample, chunk)` over every channel in chunks,
/// with progress and cancel.
fn each_chunk(audio: &mut [Vec<f32>], ctl: &TaskCtl, mut f: impl FnMut(usize, usize, &mut [f32])) -> Result<()> {
    let total = audio.iter().map(Vec::len).sum::<usize>().max(1) as f32;
    let mut done = 0;
    for (c, ch) in audio.iter_mut().enumerate() {
        for (k, chunk) in ch.chunks_mut(CHUNK).enumerate() {
            ctl.check()?;
            f(c, k * CHUNK, chunk);
            done += chunk.len();
            ctl.set_progress(done as f32 / total);
        }
    }
    Ok(())
}

pub struct Amplify;

impl Effect for Amplify {
    fn key(&self) -> &'static str {
        "amplify"
    }
    fn name(&self) -> &'static str {
        "Volume"
    }
    fn description(&self) -> &'static str {
        "Make it louder or quieter"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "gain", label: "Gain", default: 3.0, min: -40.0, max: 40.0, unit: "dB" }]
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        // No limiter: clipping is allowed and shows in red.
        let g = 10f32.powf(values[0] / 20.0);
        each_chunk(audio, ctl, |_, _, x| x.iter_mut().for_each(|v| *v *= g))
    }
}

/// Linear fade over the covered audio.
fn fade(audio: &mut [Vec<f32>], ctl: &TaskCtl, out: bool) -> Result<()> {
    let n = audio.first().map_or(0, Vec::len);
    let last = n.saturating_sub(1).max(1) as f32;
    each_chunk(audio, ctl, |_, at, x| {
        for (i, v) in x.iter_mut().enumerate() {
            let g = (at + i) as f32 / last;
            *v *= if out { 1.0 - g } else { g };
        }
    })
}

pub struct FadeIn;

impl Effect for FadeIn {
    fn key(&self) -> &'static str {
        "fade-in"
    }
    fn name(&self) -> &'static str {
        "Fade in"
    }
    fn description(&self) -> &'static str {
        "Rise from silence over the selection"
    }
    fn needs_selection(&self) -> bool {
        true
    }
    fn params(&self) -> &'static [Param] {
        &[]
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, _values: &[f32], ctl: &TaskCtl) -> Result<()> {
        fade(audio, ctl, false)
    }
}

pub struct FadeOut;

impl Effect for FadeOut {
    fn key(&self) -> &'static str {
        "fade-out"
    }
    fn name(&self) -> &'static str {
        "Fade out"
    }
    fn description(&self) -> &'static str {
        "Fall to silence over the selection"
    }
    fn needs_selection(&self) -> bool {
        true
    }
    fn params(&self) -> &'static [Param] {
        &[]
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, _values: &[f32], ctl: &TaskCtl) -> Result<()> {
        fade(audio, ctl, true)
    }
}

pub struct RemoveDc;

impl Effect for RemoveDc {
    fn key(&self) -> &'static str {
        "remove-dc"
    }
    fn name(&self) -> &'static str {
        "Remove DC offset"
    }
    fn description(&self) -> &'static str {
        "Center the waveform on zero"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[]
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, _values: &[f32], ctl: &TaskCtl) -> Result<()> {
        // Each channel's mean, summed in f64 so 2 h of samples add up exactly enough.
        let means: Vec<f32> = audio.iter().map(|c| (c.iter().map(|&v| v as f64).sum::<f64>() / c.len().max(1) as f64) as f32).collect();
        each_chunk(audio, ctl, |c, _, x| x.iter_mut().for_each(|v| *v -= means[c]))
    }
}

pub struct Reverse;

impl Effect for Reverse {
    fn key(&self) -> &'static str {
        "reverse"
    }
    fn name(&self) -> &'static str {
        "Reverse"
    }
    fn description(&self) -> &'static str {
        "Play it backwards"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[]
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, _values: &[f32], ctl: &TaskCtl) -> Result<()> {
        for ch in audio.iter_mut() {
            ctl.check()?;
            ch.reverse();
        }
        Ok(())
    }
}

pub struct Mono;

impl Effect for Mono {
    fn key(&self) -> &'static str {
        "mono"
    }
    fn name(&self) -> &'static str {
        "Convert to mono"
    }
    fn description(&self) -> &'static str {
        "Mix the channels into one"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[]
    }
    fn makes_mono(&self) -> bool {
        true
    }
    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, _values: &[f32], ctl: &TaskCtl) -> Result<()> {
        let n = audio.len();
        if n < 2 {
            return Ok(());
        }
        let len = audio[0].len();
        let (first, rest) = audio.split_at_mut(1);
        for at in (0..len).step_by(CHUNK) {
            ctl.check()?;
            for i in at..(at + CHUNK).min(len) {
                let m = (first[0][i] + rest.iter().map(|c| c[i]).sum::<f32>()) / n as f32;
                first[0][i] = m;
                rest.iter_mut().for_each(|c| c[i] = m);
            }
            ctl.set_progress((at + CHUNK).min(len) as f32 / len as f32);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(e: &dyn Effect, mut a: Vec<Vec<f32>>, values: &[f32]) -> Vec<Vec<f32>> {
        e.process(&mut a, 48_000, values, &TaskCtl::default()).unwrap();
        a
    }

    #[test]
    fn amplify_mono_stereo_and_clipping_kept() {
        let a = run(&Amplify, vec![vec![0.1, -0.2, 0.6]], &[6.0]);
        let g = 10f32.powf(0.3);
        assert_eq!(a[0], vec![0.1 * g, -0.2 * g, 0.6 * g]);
        assert!(a[0][2] > 1.0, "no limiter");
        let a = run(&Amplify, vec![vec![0.5; 4], vec![0.25; 4]], &[-6.0]);
        assert!((a[0][0] / a[1][0] - 2.0).abs() < 1e-6, "same gain on both channels");
    }

    #[test]
    fn fades_are_linear_from_and_to_zero() {
        let a = run(&FadeIn, vec![vec![1.0; 5], vec![-0.5; 5]], &[]);
        assert_eq!(a[0], vec![0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(a[1], vec![0.0, -0.125, -0.25, -0.375, -0.5]);
        let a = run(&FadeOut, vec![vec![1.0; 5]], &[]);
        assert_eq!(a[0], vec![1.0, 0.75, 0.5, 0.25, 0.0]);
    }

    #[test]
    fn dc_offset_removed_per_channel() {
        let a = run(&RemoveDc, vec![vec![0.3, 0.5, 0.1, 0.3], vec![-0.1, 0.1, -0.1, 0.1]], &[]);
        for (x, y) in a[0].iter().zip([0.0, 0.2, -0.2, 0.0]) {
            assert!((x - y).abs() < 1e-6);
        }
        assert_eq!(a[1], vec![-0.1, 0.1, -0.1, 0.1]);
    }

    #[test]
    fn reverse_and_mono() {
        assert_eq!(run(&Reverse, vec![vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]], &[]), vec![vec![3.0, 2.0, 1.0], vec![6.0, 5.0, 4.0]]);
        assert_eq!(run(&Mono, vec![vec![1.0, 0.0], vec![0.0, -0.5]], &[]), vec![vec![0.5, -0.25], vec![0.5, -0.25]]);
        assert_eq!(run(&Mono, vec![vec![0.3]], &[]), vec![vec![0.3]]);
    }
}

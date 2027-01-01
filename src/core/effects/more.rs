//! Effects of a block's chain, most of them a track's too (`rack::KINDS`): Speed, EQ, Compressor, Filter, Drive, Pump, Echo, Reverb.
//! Speed changes the length and Echo / Reverb add a tail, so none of those two kinds run in the batch window or the CLI.

use super::{chain::body_len, rack, Effect, Param, Timing};
use crate::core::{err, instrument::fx::Fx, model::{TEMPO, TEMPOS}, resample::resample_channel, task::TaskCtl, Result};

/// Frames between two looks at the cancel flag.
const STEP: usize = 1 << 16;

pub struct Speed;

impl Effect for Speed {
    fn key(&self) -> &'static str {
        "speed"
    }
    fn name(&self) -> &'static str {
        "Speed"
    }
    fn description(&self) -> &'static str {
        "Faster or slower, like a tape: the pitch follows"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "speed", label: "Speed", default: 1.25, min: 0.5, max: 2.0, unit: "x" }]
    }
    fn timing(&self) -> Timing {
        Timing::Stretch
    }
    fn process(&self, _audio: &mut [Vec<f32>], _rate: u32, _values: &[f32], _ctl: &TaskCtl) -> Result<()> {
        err("Speed changes the length: it only goes on a block.")
    }
    fn render(&self, audio: Vec<Vec<f32>>, rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<Vec<Vec<f32>>> {
        let speed = values[0] as f64;
        let n = audio.first().map_or(0, Vec::len) as u64;
        if speed == 1.0 || n == 0 {
            return Ok(audio);
        }
        let target = body_len(n, speed) as usize;
        let from = ((rate as f64 * speed).round() as u32).max(1);
        let mut out = Vec::with_capacity(audio.len());
        for (c, ch) in audio.iter().enumerate() {
            ctl.check()?;
            out.push(resample_channel(ch, from, rate, target)?);
            ctl.set_progress((c + 1) as f32 / audio.len() as f32);
        }
        Ok(out)
    }
}

pub struct Eq;

impl Effect for Eq {
    fn key(&self) -> &'static str {
        "eq"
    }
    fn name(&self) -> &'static str {
        "EQ"
    }
    fn description(&self) -> &'static str {
        "More or less of the lows, the mids and the highs"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[
            Param { key: "low", label: "Low", default: 0.0, min: -18.0, max: 18.0, unit: "dB" },
            Param { key: "mid", label: "Mid", default: 0.0, min: -18.0, max: 18.0, unit: "dB" },
            Param { key: "high", label: "High", default: 0.0, min: -18.0, max: 18.0, unit: "dB" },
        ]
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        rack::whole(self.key(), audio, rate, values, ctl)
    }
}

pub struct Compressor;

impl Effect for Compressor {
    fn key(&self) -> &'static str {
        "compressor"
    }
    fn name(&self) -> &'static str {
        "Compressor"
    }
    fn description(&self) -> &'static str {
        "Denser and steadier, as loud as before"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "amount", label: "Compressor", default: 50.0, min: 0.0, max: 100.0, unit: "%" }]
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        rack::whole(self.key(), audio, rate, values, ctl)
    }
}

pub struct Pump;

impl Effect for Pump {
    fn key(&self) -> &'static str {
        "pump"
    }
    fn name(&self) -> &'static str {
        "Pump"
    }
    fn description(&self) -> &'static str {
        "The sound ducks on every beat"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        // The tempo is the song's (`Project::set_tempo`): it has no bar.
        &[Param { key: "depth", label: "Depth", default: 60.0, min: 0.0, max: 100.0, unit: "%" }, Param { key: "tempo", label: "Tempo", default: TEMPO, min: TEMPOS.0, max: TEMPOS.1, unit: "bpm" }]
    }
    /// A beat needs a song.
    fn in_place(&self) -> bool {
        false
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        rack::whole(self.key(), audio, rate, values, ctl)
    }
}

pub struct Filter;

impl Effect for Filter {
    fn key(&self) -> &'static str {
        "filter"
    }
    fn name(&self) -> &'static str {
        "Filter"
    }
    fn description(&self) -> &'static str {
        "Cut the highs: a duller, warmer sound"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "cutoff", label: "Cutoff", default: 2500.0, min: 100.0, max: 16_000.0, unit: "Hz" }]
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        // RBJ low-pass, Q = 0.707, direct form I.
        let w = std::f32::consts::TAU * values[0].min(rate as f32 * 0.45) / rate as f32;
        let alpha = w.sin() / (2.0 * 0.707);
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - w.cos()) / a0;
        let (b0, a1, a2) = (b1 / 2.0, -2.0 * w.cos() / a0, (1.0 - alpha) / a0);
        for ch in audio.iter_mut() {
            let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for part in ch.chunks_mut(STEP) {
                ctl.check()?;
                for x in part {
                    let y = b0 * *x + b1 * x1 + b0 * x2 - a1 * y1 - a2 * y2;
                    (x2, x1, y2, y1) = (x1, *x, y1, y);
                    *x = y;
                }
            }
        }
        Ok(())
    }
}

pub struct Drive;

impl Effect for Drive {
    fn key(&self) -> &'static str {
        "drive"
    }
    fn name(&self) -> &'static str {
        "Drive"
    }
    fn description(&self) -> &'static str {
        "Warm distortion"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "amount", label: "Drive", default: 40.0, min: 0.0, max: 100.0, unit: "%" }]
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        rack::whole(self.key(), audio, rate, values, ctl)
    }
}

/// Runs the delay-and-reverb line on the channels' mix and adds what it produced to each channel, turned down as the line turns the mix down.
pub(super) fn add_wet(audio: &mut [Vec<f32>], rate: u32, echo: f32, reverb: f32, ctl: &TaskCtl) -> Result<()> {
    let n = audio.first().map_or(0, Vec::len);
    let mut fx = Fx::new(rate as f32);
    let channels = audio.len();
    let dry = 1.0 - 0.4 * reverb; // what `Fx::process` keeps of the sound itself
    for at in (0..n).step_by(STEP) {
        ctl.check()?;
        ctl.set_progress(at as f32 / n as f32);
        for i in at..(at + STEP).min(n) {
            let m = audio.iter().map(|c| c[i]).sum::<f32>() / channels as f32;
            let (l, r) = fx.process(m, echo, reverb, 0.0);
            for (c, ch) in audio.iter_mut().enumerate() {
                let wet = if channels == 1 { (l + r) / 2.0 } else if c % 2 == 0 { l } else { r };
                ch[i] = ch[i] * dry + (wet - m * dry);
            }
        }
    }
    Ok(())
}

pub struct Echo;

impl Effect for Echo {
    fn key(&self) -> &'static str {
        "echo"
    }
    fn name(&self) -> &'static str {
        "Echo"
    }
    fn description(&self) -> &'static str {
        "Repeats that fade away after the sound"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "amount", label: "Echo", default: 50.0, min: 0.0, max: 100.0, unit: "%" }]
    }
    fn timing(&self) -> Timing {
        Timing::Tail
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        rack::whole(self.key(), audio, rate, values, ctl)
    }
}

pub struct Reverb;

impl Effect for Reverb {
    fn key(&self) -> &'static str {
        "reverb"
    }
    fn name(&self) -> &'static str {
        "Reverb"
    }
    fn description(&self) -> &'static str {
        "A room around the sound"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "amount", label: "Reverb", default: 35.0, min: 0.0, max: 100.0, unit: "%" }]
    }
    fn timing(&self) -> Timing {
        Timing::Tail
    }
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        rack::whole(self.key(), audio, rate, values, ctl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Echo and Reverb run in the rack now: old songs keep their sound, bit for bit.
    #[test]
    fn echo_and_reverb_are_the_line_they_were() {
        let side = |f: f32| (0..60_000).map(|i| if i < 20_000 { (i as f32 * f).sin() * 0.6 } else { 0.0 }).collect::<Vec<f32>>();
        for sound in [vec![side(0.05)], vec![side(0.05), side(0.031)]] {
            for (e, amounts) in [(&Echo as &dyn Effect, (0.7, 0.0)), (&Reverb, (0.0, 0.7))] {
                let (mut a, mut b) = (sound.clone(), sound.clone());
                e.process(&mut a, 48_000, &[70.0], &TaskCtl::default()).unwrap();
                add_wet(&mut b, 48_000, amounts.0, amounts.1, &TaskCtl::default()).unwrap();
                // As loud as the sound without.
                let even = crate::core::instrument::fx::even(amounts.0, amounts.1, 0.0);
                b.iter_mut().flatten().for_each(|x| *x *= even);
                assert!(a == b, "{}", e.key());
            }
        }
    }

    /// The rate Speed resamples from is rounded: on a long block that is more than a few frames.
    #[test]
    fn speed_works_at_any_value_on_a_long_block() {
        let mut seed = 7u64;
        let mut any = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            0.5 + (seed >> 40) as f32 / (1u64 << 24) as f32 * 1.5
        };
        for (secs, tries) in [(60, 10), (180, 4)] {
            let n = secs * 48_000usize;
            for speed in (0..tries).map(|_| any()).chain([1.354_304_7]) {
                let out = Speed.render(vec![vec![0.1; n]], 48_000, &[speed], &TaskCtl::default());
                assert_eq!(out.map(|a| a[0].len() as u64), Ok(body_len(n as u64, speed as f64)), "{speed} on {secs} s");
            }
        }
    }

    #[test]
    fn drive_at_0_is_the_input_and_reverb_leaks_no_side_into_the_other() {
        let quiet = vec![vec![0.05, -0.02, 0.3]];
        let mut a = quiet.clone();
        Drive.process(&mut a, 48_000, &[0.0], &TaskCtl::default()).unwrap();
        assert_eq!(a, quiet);
        // A click on the left only: at that instant nothing on the right (it was -0.1).
        let mut a = vec![vec![0.0; 4800], vec![0.0; 4800]];
        a[0][100] = 0.5;
        Reverb.process(&mut a, 48_000, &[100.0], &TaskCtl::default()).unwrap();
        let kept = 0.3 * crate::core::instrument::fx::even(0.0, 1.0, 0.0);
        assert!((a[0][100] - kept).abs() < 1e-4 && a[1][100].abs() < 1e-4, "{} {}", a[0][100], a[1][100]);
    }
}

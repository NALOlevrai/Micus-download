use super::{Effect, Param};
use crate::core::{task::TaskCtl, Result};

/// Peak normalize: one gain for everything covered, set by the louder channel's peak.
pub struct Normalize;

const CHUNK: usize = 1 << 20;

impl Effect for Normalize {
    fn key(&self) -> &'static str {
        "normalize"
    }
    fn name(&self) -> &'static str {
        "Normalize"
    }
    fn description(&self) -> &'static str {
        "Make the loudest peak reach the target level"
    }
    fn needs_selection(&self) -> bool {
        false
    }
    fn params(&self) -> &'static [Param] {
        &[Param { key: "target", label: "Peak level", default: -1.0, min: -60.0, max: 0.0, unit: "dB" }]
    }

    fn process(&self, audio: &mut [Vec<f32>], _rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
        let total = audio.iter().map(Vec::len).sum::<usize>().max(1) as f32;
        let mut done = 0;
        let mut peak = 0.0f32;
        for ch in audio.iter() {
            for chunk in ch.chunks(CHUNK) {
                ctl.check()?;
                peak = chunk.iter().fold(peak, |m, x| m.max(x.abs()));
                done += chunk.len();
                ctl.set_progress(done as f32 / total / 2.0);
            }
        }
        if peak < 1e-6 {
            return Ok(()); // silence stays silence (what is under -120 dB would give an endless gain)
        }
        let gain = 10f32.powf(values[0] / 20.0) / peak;
        for ch in audio.iter_mut() {
            for chunk in ch.chunks_mut(CHUNK) {
                ctl.check()?;
                chunk.iter_mut().for_each(|x| *x *= gain);
                done += chunk.len();
                ctl.set_progress(done as f32 / total / 2.0);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak_db(x: &[f32]) -> f32 {
        20.0 * x.iter().fold(0.0f32, |m, v| m.max(v.abs())).log10()
    }

    #[test]
    fn mono() {
        let mut a = vec![(0..1000).map(|i| (i as f32 * 0.05).sin() * 0.25).collect::<Vec<f32>>()];
        Normalize.process(&mut a, 48_000, &[-1.0], &TaskCtl::default()).unwrap();
        assert!((peak_db(&a[0]) + 1.0).abs() < 0.001);
    }

    #[test]
    fn stereo_uses_louder_channel_and_one_gain() {
        let l: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let r: Vec<f32> = l.iter().map(|x| x * 0.1).collect();
        let mut a = vec![l, r];
        Normalize.process(&mut a, 48_000, &[-3.0], &TaskCtl::default()).unwrap();
        assert!((peak_db(&a[0]) + 3.0).abs() < 0.001);
        assert!((peak_db(&a[1]) + 23.0).abs() < 0.01, "ratio between channels kept");
    }

    #[test]
    fn silence_is_left_alone() {
        let mut a = vec![vec![0.0; 100]];
        Normalize.process(&mut a, 48_000, &[-1.0], &TaskCtl::default()).unwrap();
        assert!(a[0].iter().all(|x| *x == 0.0));
    }
}

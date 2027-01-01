//! Streaming processors (resampler, denoiser, pitch shifter) run over a channel in place:
//! the output lags the input, so it is written back only over samples already read.
//! No second copy of the channel is ever made.

use crate::core::{err, task::TaskCtl, Error, Result};
use rubato::{audioadapter_buffers::direct::SequentialSlice, Fft, FixedSync, Resampler};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU32, Ordering},
};

/// A processor that takes any amount of input and appends what it can output so far.
pub trait Stage {
    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()>;
    /// How many leading output samples are startup latency (at the output rate).
    fn delay(&self) -> usize;
}

const CHUNK: usize = 4096;

/// Runs `stage` over `ch` in place: same length out, latency removed, the tail flushed with silence.
/// `progress(done)` gets 0..1 of this channel.
pub fn in_place(ch: &mut [f32], stage: &mut dyn Stage, ctl: &TaskCtl, progress: &dyn Fn(f32)) -> Result<()> {
    linked(&mut [ch], stage.delay(), &mut |input, out| stage.push(&input[0], &mut out[0]), ctl, progress)
}

/// What takes a stretch of every channel and appends to every output.
pub type Push<'a> = dyn FnMut(&[Vec<f32>], &mut [Vec<f32>]) -> Result<()> + 'a;

/// `in_place` over channels that go through one processor side by side: `push` gets the same stretch of each and appends as much to each output.
pub fn linked(chs: &mut [&mut [f32]], delay: usize, push: &mut Push, ctl: &TaskCtl, progress: &dyn Fn(f32)) -> Result<()> {
    let n = chs.first().map_or(0, |c| c.len());
    let (mut r, mut w) = (0, 0);
    let mut skip = delay;
    let mut pending: Vec<VecDeque<f32>> = vec![VecDeque::new(); chs.len()];
    let mut input = vec![vec![0.0f32; CHUNK]; chs.len()];
    let mut out = vec![Vec::with_capacity(4 * CHUNK); chs.len()];
    let mut flushes = 0;
    while w < n {
        ctl.check()?;
        let take = CHUNK.min(n - r);
        if take > 0 {
            for (i, ch) in input.iter_mut().zip(chs.iter()) {
                i.clear();
                i.extend_from_slice(&ch[r..r + take]);
            }
            r += take;
        } else {
            // Past the end: silence pushes out what the stage still holds.
            input.iter_mut().for_each(|i| (i.clear(), i.resize(CHUNK, 0.0)).1);
            flushes += 1;
            if flushes > 64 + delay / CHUNK {
                return err("Processing stopped producing audio (internal error).");
            }
        }
        out.iter_mut().for_each(Vec::clear);
        push(&input, &mut out)?;
        let dropped = skip.min(out[0].len());
        skip -= dropped;
        // Only over samples already read: r >= w always.
        let ready = (pending[0].len() + out[0].len() - dropped).min(r - w);
        for ((ch, p), o) in chs.iter_mut().zip(&mut pending).zip(&out) {
            p.extend(&o[dropped..]);
            ch[w..w + ready].iter_mut().zip(p.drain(..ready)).for_each(|(c, v)| *c = v);
        }
        w += ready;
        progress(w as f32 / n.max(1) as f32);
    }
    Ok(())
}

/// Runs a fresh stage from `make` over each channel in place, one thread per channel.
pub fn per_channel(audio: &mut [Vec<f32>], ctl: &TaskCtl, make: &(dyn Fn() -> Result<Box<dyn Stage + Send>> + Sync)) -> Result<()> {
    let done: Vec<AtomicU32> = audio.iter().map(|_| AtomicU32::new(0)).collect();
    let n = audio.len().max(1) as f32;
    let results: Vec<Result<()>> = std::thread::scope(|s| {
        let handles: Vec<_> = audio
            .iter_mut()
            .enumerate()
            .map(|(c, ch)| {
                let done = &done;
                s.spawn(move || {
                    let progress = |p: f32| {
                        done[c].store(p.to_bits(), Ordering::Relaxed);
                        ctl.set_progress(done.iter().map(|d| f32::from_bits(d.load(Ordering::Relaxed))).sum::<f32>() / n);
                    };
                    let r = make().and_then(|mut st| in_place(ch, st.as_mut(), ctl, &progress));
                    if r.as_ref().is_err_and(|e| *e != Error::Cancelled) {
                        ctl.cancel(); // the other channels stop too
                    }
                    r
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| err("Processing failed: internal error (see log)"))).collect()
    });
    // A real error wins over the cancels it caused.
    let errors: Vec<Error> = results.into_iter().filter_map(Result::err).collect();
    match errors.iter().find(|e| **e != Error::Cancelled).or(errors.first()) {
        Some(e) => Err(e.clone()),
        None => Ok(()),
    }
}

/// One channel through rubato's FFT resampler, fed in fixed input chunks.
pub struct Resample {
    r: Fft<f32>,
    buf: Vec<f32>,
    tmp: Vec<f32>,
}

impl Resample {
    pub fn new(from: u32, to: u32) -> Result<Self> {
        let r = Fft::<f32>::new(from as usize, to as usize, 1024, 1, FixedSync::Input).map_err(|e| Error::Msg(format!("Resampling failed: {e}")))?;
        let tmp = vec![0.0; r.output_frames_max()];
        Ok(Resample { r, buf: Vec::new(), tmp })
    }
}

impl Stage for Resample {
    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
        let fail = |e: &dyn std::fmt::Display| Error::Msg(format!("Resampling failed: {e}"));
        self.buf.extend_from_slice(input);
        let mut at = 0;
        loop {
            let need = self.r.input_frames_next();
            if self.buf.len() - at < need {
                break;
            }
            let inp = SequentialSlice::new(&self.buf[at..at + need], 1, need).map_err(|e| fail(&e))?;
            let max = self.tmp.len();
            let mut outp = SequentialSlice::new_mut(&mut self.tmp, 1, max).map_err(|e| fail(&e))?;
            let (used, made) = self.r.process_into_buffer(&inp, &mut outp, None).map_err(|e| fail(&e))?;
            out.extend_from_slice(&self.tmp[..made]);
            at += used;
        }
        self.buf.drain(..at);
        Ok(())
    }

    fn delay(&self) -> usize {
        self.r.output_delay()
    }
}

/// `inner` run at `rate`, with audio at `outer` rate resampled to it and back.
pub struct AtRate<S: Stage> {
    up: Resample,
    inner: S,
    down: Resample,
    mid: Vec<f32>,
    mid2: Vec<f32>,
    ratio: f64,
}

impl<S: Stage> AtRate<S> {
    pub fn new(outer: u32, rate: u32, inner: S) -> Result<Self> {
        Ok(AtRate { up: Resample::new(outer, rate)?, inner, down: Resample::new(rate, outer)?, mid: Vec::new(), mid2: Vec::new(), ratio: outer as f64 / rate as f64 })
    }
}

impl<S: Stage> Stage for AtRate<S> {
    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
        self.mid.clear();
        self.up.push(input, &mut self.mid)?;
        self.mid2.clear();
        self.inner.push(&self.mid, &mut self.mid2)?;
        self.down.push(&self.mid2, out)
    }

    fn delay(&self) -> usize {
        ((self.up.delay() + self.inner.delay()) as f64 * self.ratio).round() as usize + self.down.delay()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Passes audio through with a fixed latency.
    struct Late(usize);

    impl Stage for Late {
        fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
            if self.0 > 0 {
                out.extend(std::iter::repeat_n(0.0, self.0));
                self.0 = 0;
            }
            out.extend_from_slice(input);
            Ok(())
        }
        fn delay(&self) -> usize {
            self.0
        }
    }

    /// Lag (in samples, within ±`max`) that best lines `b` up with `a`.
    pub fn best_lag(a: &[f32], b: &[f32], max: i64) -> i64 {
        let score = |lag: i64| -> f64 {
            (0..a.len() as i64).filter_map(|i| Some(a[i as usize] as f64 * *b.get(usize::try_from(i + lag).ok()?)? as f64)).sum()
        };
        (-max..=max).max_by(|x, y| score(*x).total_cmp(&score(*y))).unwrap()
    }

    #[test]
    fn in_place_removes_latency_and_keeps_length() {
        let x: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut y = x.clone();
        in_place(&mut y, &mut Late(5000), &TaskCtl::default(), &|_| {}).unwrap();
        assert_eq!(y, x);
    }

    #[test]
    fn resample_round_trip_is_aligned() {
        let x: Vec<f32> = (0..44_100).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5).collect();
        let mut y = x.clone();
        struct Pass;
        impl Stage for Pass {
            fn push(&mut self, input: &[f32], out: &mut Vec<f32>) -> Result<()> {
                out.extend_from_slice(input);
                Ok(())
            }
            fn delay(&self) -> usize {
                0
            }
        }
        in_place(&mut y, &mut AtRate::new(44_100, 48_000, Pass).unwrap(), &TaskCtl::default(), &|_| {}).unwrap();
        assert_eq!(best_lag(&x[5000..6000], &y[5000..6000], 20), 0);
        let err = x[2000..40_000].iter().zip(&y[2000..40_000]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(err < 0.01, "max error {err}");
    }
}

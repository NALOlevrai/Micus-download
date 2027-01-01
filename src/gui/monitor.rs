//! Hearing yourself: the microphone's input callback puts every sample straight into this ring and the live output
//! callback reads it on its next period, so the voice reaches the ear with only the two device buffers in between.
//! One writer (the input callback), one reader (the output callback): atomics only, no lock, no allocation.
//! It carries mono samples at the input's rate; when the output runs at another one (`rate`) the reader resamples linearly.

use crate::core::instrument::NoteEvent;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*},
    Arc,
};

const CAP: usize = 1 << 13;
/// When the reader finds more than this waiting (it was not running) it skips to the newest `KEEP`. The backlog
/// left after a read is steered to `CUSHION` (5 ms: the two callbacks are not regular): the two clocks drift, and a start leaves it anywhere.
const MAX_LAG: usize = 1536;
const KEEP: usize = 720;
const CUSHION: f32 = 240.0;
/// The most the reading speed moves for that (0.2 %: 3 cents, not heard).
const NUDGE: f32 = 0.002;
/// Output samples a skip or a dry ring fades over.
const FADE: f32 = 128.0;

pub struct Monitor {
    buf: Box<[AtomicU32]>,
    /// Samples ever written / read.
    head: AtomicUsize,
    tail: AtomicUsize,
    /// The voice view is on Voice: the samples are kept.
    on: AtomicBool,
    /// The Monitor button: off = nothing of the voice is heard (the raw mic, or the live notes).
    ear: AtomicBool,
    /// The voice's ring is the gamepad's (until the microphone listens again): its notes are heard whatever the Monitor button says.
    pad: AtomicBool,
    /// The input stream's rate (0 = unknown, taken as the output's): the reader resamples to the output's.
    in_rate: AtomicU32,
    /// The reader's place between two samples (an f32's bits).
    frac: AtomicU32,
    /// The last sample given and the level of the voice (f32 bits): a dry ring fades out from there, the voice fades in again.
    last: AtomicU32,
    level: AtomicU32,
    /// The output stream's rate (0 = no output stream).
    rate: AtomicU32,
    /// Everything pushed, for `newest`.
    #[cfg(test)]
    log: std::sync::Mutex<Vec<f32>>,
}

impl Monitor {
    pub fn new() -> Arc<Monitor> {
        Arc::new(Monitor { buf: (0..CAP).map(|_| AtomicU32::new(0)).collect(), head: AtomicUsize::new(0), tail: AtomicUsize::new(0), on: AtomicBool::new(false), ear: AtomicBool::new(true), pad: AtomicBool::new(false), in_rate: AtomicU32::new(0), frac: AtomicU32::new(0), last: AtomicU32::new(0), level: AtomicU32::new(1.0f32.to_bits()), rate: AtomicU32::new(0), #[cfg(test)] log: Default::default() })
    }

    pub fn set_on(&self, on: bool) {
        self.on.store(on, Relaxed);
    }

    /// The raw mic is kept: Voice mode and the Monitor button on.
    pub fn on(&self) -> bool {
        self.on.load(Relaxed) && self.ear.load(Relaxed)
    }

    pub fn set_ear(&self, ear: bool) {
        self.ear.store(ear, Relaxed);
    }

    pub fn ear(&self) -> bool {
        self.ear.load(Relaxed)
    }

    pub fn set_pad(&self, on: bool) {
        self.pad.store(on, Relaxed);
    }

    /// Output callback: does a sung note event reach the synth? Monitor off keeps the notes silent, but what ends a note, or the
    /// gamepad's drop, always passes: it may be read after another input was chosen.
    pub fn lets(&self, e: &NoteEvent) -> bool {
        self.ear() || self.pad.load(Relaxed) || matches!(e, NoteEvent::NoteOff { .. } | NoteEvent::Drop(false) | NoteEvent::Stop)
    }

    pub fn set_in_rate(&self, rate: u32) {
        self.in_rate.store(rate, Relaxed);
    }

    pub fn set_rate(&self, rate: u32) {
        self.rate.store(rate, Relaxed);
    }

    /// Input callback: the mono frames of one period.
    pub fn push(&self, frames: impl Iterator<Item = f32>) {
        let mut h = self.head.load(Relaxed);
        for s in frames {
            self.buf[h % CAP].store(s.to_bits(), Relaxed);
            h += 1;
        }
        #[cfg(test)]
        self.log.lock().unwrap().extend((self.head.load(Relaxed)..h).map(|i| f32::from_bits(self.buf[i % CAP].load(Relaxed))));
        self.head.store(h, Release);
    }

    /// Output callback: fills `out` with the oldest waiting samples; when it runs dry it fades to silence.
    pub fn read(&self, out: &mut [f32]) {
        let (head, mut tail) = (self.head.load(Acquire), self.tail.load(Relaxed));
        let (mut last, mut level) = (f32::from_bits(self.last.load(Relaxed)), f32::from_bits(self.level.load(Relaxed)));
        // `last` fades out under the voice coming back whenever `level` starts again from 0.
        if head.saturating_sub(tail) > MAX_LAG {
            tail = head - KEEP;
            level = 0.0;
        }
        let (inr, outr) = (self.in_rate.load(Relaxed), self.rate.load(Relaxed));
        let step = if inr == 0 || outr == 0 { 1.0 } else { inr as f32 / outr as f32 };
        // How much will be left after this read, against what is wanted: a little faster or slower brings it there.
        let left = head.saturating_sub(tail) as f32 - out.len() as f32 * step;
        let step = step * (1.0 + ((left - CUSHION) / CUSHION).clamp(-1.0, 1.0) * NUDGE);
        let mut frac = f32::from_bits(self.frac.load(Relaxed));
        let at = |i: usize| f32::from_bits(self.buf[i % CAP].load(Relaxed));
        for o in out.iter_mut() {
            // Linear between two input samples; dry (or a second one missing): the last sample fades out, and the place stays.
            *o = if tail + (frac > 0.0) as usize >= head {
                level = 0.0;
                last = if last.abs() < 1e-9 { 0.0 } else { last * (1.0 - 4.0 / FADE) };
                last
            } else {
                let a = at(tail);
                let v = if frac > 0.0 { a + (at(tail + 1) - a) * frac } else { a };
                frac += step;
                while frac >= 1.0 && tail < head {
                    frac -= 1.0;
                    tail += 1;
                }
                level = (level + 1.0 / FADE).min(1.0);
                let v = last + (v - last) * level;
                if level >= 1.0 {
                    last = v;
                }
                v
            };
        }
        self.tail.store(tail, Relaxed);
        self.frac.store(frac.to_bits(), Relaxed);
        self.last.store(last.to_bits(), Relaxed);
        self.level.store(level.to_bits(), Relaxed);
    }

    /// Tests: what was pushed since the last call (as it went in, however late this is asked).
    #[cfg(test)]
    pub fn newest(&self) -> Vec<f32> {
        std::mem::take(&mut self.log.lock().unwrap())
    }

    /// Tests: how many samples were ever pushed.
    #[cfg(test)]
    pub fn pushed(&self) -> usize {
        self.head.load(Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_in_comes_out_in_order_and_a_dry_ring_is_silent() {
        let m = Monitor::new();
        m.push([0.1, 0.2, 0.3].into_iter());
        let mut out = [9.0; 5];
        m.read(&mut out);
        assert!(out.iter().zip([0.1, 0.2, 0.3]).all(|(a, b): (&f32, f32)| (a - b).abs() < 0.001));
        assert!(out[3] < 0.3 && out[3] > 0.28 && out[4] < out[3], "dry: the last sample fades out, no step");
        let mut out = [9.0; 1000];
        m.read(&mut out);
        assert!(out[999].abs() < 1e-6);
    }

    #[test]
    fn monitor_off_keeps_the_sung_notes_silent_but_lets_them_end() {
        let m = Monitor::new();
        let (on, off) = (NoteEvent::NoteOn { key: 60, velocity: 90 }, NoteEvent::NoteOff { key: 60 });
        assert!(m.lets(&on) && m.lets(&off));
        m.set_ear(false);
        assert!(!m.lets(&on) && !m.lets(&NoteEvent::Pitch(0.5)) && m.lets(&off) && m.lets(&NoteEvent::Drop(false)));
        m.set_pad(true);
        assert!(m.lets(&on), "a gamepad's note is not the voice's");
    }

    #[test]
    fn another_input_rate_is_resampled_without_a_gap_or_a_jump() {
        let m = Monitor::new();
        m.set_rate(48_000);
        m.set_in_rate(44_100);
        m.push((0..1500).map(|i| i as f32 + 1.0)); // a ramp: linear interpolation is exact on it
        let mut out = [0.0; 1300];
        m.read(&mut out);
        let step = 44_100.0 / 48_000.0;
        assert!(out.iter().enumerate().all(|(k, v)| (v - (1.0 + k as f32 * step)).abs() < 0.0021 * k as f32 + 0.01), "every output sample sits on the ramp: no gap, no click");
        m.push((1500..1800).map(|i| i as f32 + 1.0));
        let mut more = [0.0; 100];
        m.read(&mut more);
        assert!((more[0] - out[1299] - step).abs() < 0.02, "and it goes on across the reads");
    }

    #[test]
    fn a_reader_that_fell_far_behind_jumps_to_the_newest_samples() {
        let m = Monitor::new();
        m.push((0..4000).map(|i| i as f32));
        let mut out = [0.0; 200];
        m.read(&mut out);
        assert!(out[0] < 50.0, "the skip fades in");
        assert!((out[199] - (4000 - KEEP + 199) as f32).abs() < 1.0, "it skipped the old ones: the voice is not seconds late");
    }

    #[test]
    fn two_clocks_that_drift_keep_a_short_delay_and_never_step() {
        // The input runs 0.05 % faster, then slower, than the output; it starts 25 ms behind.
        for period in [480.24f64, 479.76] {
            let m = Monitor::new();
            let wave = |i: usize| (i as f32 * 0.03).sin();
            let (mut fed, mut owed, mut out, mut worst) = (0usize, 1200.0 + 480.0, [0.0f32; 480], 0.0f32);
            let mut last = 0.0;
            for k in 0..6000 {
                let n = owed as usize;
                m.push((fed..fed + n).map(wave));
                (fed, owed) = (fed + n, owed - n as f64 + period);
                m.read(&mut out);
                for v in out {
                    worst = worst.max((v - last).abs());
                    last = v;
                }
                let left = m.head.load(Relaxed) - m.tail.load(Relaxed);
                assert!(k < 2000 || (100..400).contains(&left), "block {k}: {left} samples wait");
            }
            assert!(worst < 0.032, "largest step {worst}, the wave moves 0.03");
        }
    }
}

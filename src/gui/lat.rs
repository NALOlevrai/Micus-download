//! Where the time goes between a sung onset and the note in the live output. Only in tests:
//! elsewhere every call is empty. The stamps are overwritten by every note, so a run with one onset reads them after it.
//! Stages: mic device buffer, wait in the ring before analysis, the sound the detector needed (hop phase included),
//! the decision, the note waiting to reach the synth ring, the ring until the output callback, the output device buffer.
//! A feed that knows where its onset is (`Opened` is when it began) gives the sound the detector needed too.

#[cfg(test)]
mod on {
    use std::{
        sync::{atomic::{AtomicU64, Ordering::Relaxed}, OnceLock},
        time::Instant,
    };

    pub fn now() -> u64 {
        static T0: OnceLock<Instant> = OnceLock::new();
        T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
    }

    /// One slot per `Mark`.
    pub static SLOTS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

    pub fn set(m: super::Mark, v: u64) {
        SLOTS[m as usize].store(v, Relaxed);
    }

    pub fn get(m: super::Mark) -> u64 {
        SLOTS[m as usize].load(Relaxed)
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum Mark {
    /// Value: the mic device's callback time minus the capture time of its samples (ns).
    DeviceIn,
    /// Stamp: the input callback put samples in the ring.
    Pushed,
    /// Value: how long the newest samples of a chunk waited in the ring when analysis took them (ns).
    RingWait,
    /// Stamp: analysis took a chunk of samples.
    Popped,
    /// `RingWait` and `Popped` of the chunk that held the note.
    RingWaitOn,
    PoppedOn,
    /// Stamp: a generated feed began (the onset is a known time after it).
    Opened,
    /// Stamp: the analysis thread had the note's events.
    Decided,
    /// Stamp: the note on was handed to the synth ring.
    Sent,
    /// Stamp: the output callback took it.
    Heard,
    /// Value: the output device's playback time minus the callback time (ns).
    DeviceOut,
}

/// A stamp of now.
#[inline(always)]
pub fn stamp(_m: Mark) {
    #[cfg(test)]
    on::set(_m, on::now());
}

/// The analysis thread has a note on: the chunk it came from is the one to look at.
#[inline(always)]
pub fn decided() {
    #[cfg(test)]
    {
        on::set(Mark::RingWaitOn, on::get(Mark::RingWait));
        on::set(Mark::PoppedOn, on::get(Mark::Popped));
    }
    stamp(Mark::Decided);
}

/// A measured value in nanoseconds.
#[inline(always)]
pub fn value(_m: Mark, _ns: u64) {
    #[cfg(test)]
    on::set(_m, _ns);
}

/// ring wait is a value computed from the `Pushed` stamp when the samples are taken.
#[inline(always)]
pub fn taken() {
    #[cfg(test)]
    #[cfg(test)]
    {
        let t = on::now();
        on::set(Mark::RingWait, t.saturating_sub(on::get(Mark::Pushed)));
        on::set(Mark::Popped, t);
    }
}

/// The stamp or value of `m` (ns).
#[cfg(test)]
pub fn read(m: Mark) -> u64 {
    on::get(m)
}

/// The stages of the last note, in milliseconds: (name, ms), the total last. `onset_ms`: where the generated onset is in the feed.
#[cfg(test)]
pub fn stages(onset_ms: f64) -> Vec<(&'static str, f64)> {
    use Mark::*;
    let ms = |ns: u64| ns as f64 / 1e6;
    let g = on::get;
    let onset = g(Opened) as f64 / 1e6 + onset_ms;
    let mut v = vec![
        ("mic device buffer", ms(g(DeviceIn))),
        ("ring wait before analysis", ms(g(RingWaitOn))),
        ("sound the detector needed (hop phase included)", g(PoppedOn).saturating_sub(g(RingWaitOn)) as f64 / 1e6 - onset),
        ("decision to note on", ms(g(Decided).saturating_sub(g(PoppedOn)))),
        ("note waiting to reach the synth ring", ms(g(Sent).saturating_sub(g(Decided)))),
        ("ring until the output callback", ms(g(Heard).saturating_sub(g(Sent)))),
        ("output device buffer", ms(g(DeviceOut))),
    ];
    let total: f64 = v.iter().map(|s| s.1).sum();
    v.push(("total, onset to sound at the output", total));
    v
}

//! Min/max peak pyramid, one per source, built once when the source is created.
//! Edits only move blocks, so they rebuild nothing; an effect builds peaks only for the new
//! source holding the edited range. Drawing maps each screen column through the blocks.

use super::model::{Source, Track};
use std::ops::Range;

/// Frames per bin at level 0; each next level groups `FACTOR` bins.
pub const BIN: u64 = 256;
const FACTOR: usize = 4;
/// Full scale: a 16-bit maximum (32767) decodes to just below 1.0 and still counts as clipped.
pub const CLIPPED: f32 = 32767.0 / 32768.0;

#[derive(Default)]
pub struct Peaks {
    /// `levels[l][i]` = (min, max) over all channels of bin `i`, bin size `BIN * FACTOR^l`.
    levels: Vec<Vec<(f32, f32)>>,
    /// The same pyramid for each channel alone (for L/R lanes); empty for mono.
    chans: Vec<Vec<Vec<(f32, f32)>>>,
    /// The two-tone wave: the same pyramids over (-mid, high), the peaks of the samples without their lows (above ~250 Hz) and
    /// of their highs alone (above ~2.5 kHz). Stored that way so that the (min, max) merge keeps both peaks.
    tone: Option<Box<Peaks>>,
    /// Every channel holds the same samples (a mono file in a stereo project, or Convert to mono
    /// on one track): drawn as one lane. False until the samples are loaded.
    pub dual_mono: bool,
}

impl Peaks {
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    /// (min, max) of every `BIN` frames, over all channels.
    pub fn level0(&self) -> Option<&[(f32, f32)]> {
        self.levels.first().map(Vec::as_slice)
    }

    pub fn build(data: &[Vec<f32>]) -> Self {
        let bases: Vec<Vec<(f32, f32)>> = data.iter().map(|ch| ch.chunks(BIN as usize).map(|c| c.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |m, &x| (m.0.min(x), m.1.max(x)))).collect()).collect();
        // One thread per channel: the filters run sample by sample.
        let tones = std::thread::scope(|s| {
            let jobs: Vec<_> = data.iter().map(|ch| s.spawn(move || tone_bins(ch))).collect();
            jobs.into_iter().map(|j| j.join().expect("tone")).collect()
        });
        let dual_mono = !data.is_empty() && data.windows(2).all(|w| w[0] == w[1]);
        Peaks { tone: Some(Box::new(Self::of(tones))), dual_mono, ..Self::of(bases) }
    }

    /// The pyramids over one list of level-0 bins per channel.
    fn of(bases: Vec<Vec<(f32, f32)>>) -> Self {
        let mut base = bases.first().cloned().unwrap_or_default();
        for other in bases.iter().skip(1) {
            for (b, o) in base.iter_mut().zip(other) {
                *b = merge_all(&[*b, *o]);
            }
        }
        let chans = if bases.len() > 1 { bases.into_iter().map(pyramid).collect() } else { Vec::new() };
        Peaks { levels: pyramid(base), chans, tone: None, dual_mono: false }
    }
}

fn pyramid(base: Vec<(f32, f32)>) -> Vec<Vec<(f32, f32)>> {
    let mut levels = vec![base];
    while levels.last().unwrap().len() > 1 {
        let next = levels.last().unwrap().chunks(FACTOR).map(merge_all).collect();
        levels.push(next);
    }
    levels
}

fn merge_all(bins: &[(f32, f32)]) -> (f32, f32) {
    bins.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// Level-0 bins of one channel for the two-tone wave: (-peak above ~250 Hz, peak above ~2.5 kHz), two one-pole high-passes.
fn tone_bins(ch: &[f32]) -> Vec<(f32, f32)> {
    // shortcut: coefficients for 48 kHz (a colour, not a measure), give them the rate if the tones must be exact.
    const MID: f32 = 0.9678;
    const HIGH: f32 = 0.7208;
    let (mut last, mut mid, mut high) = (0.0, 0.0f32, 0.0f32);
    ch.chunks(BIN as usize)
        .map(|c| {
            let mut m = (0.0f32, 0.0f32);
            for &x in c {
                let d = x - last;
                (last, mid, high) = (x, MID * (mid + d), HIGH * (high + d));
                m = (m.0.min(-mid.abs()), m.1.max(high.abs()));
            }
            m
        })
        .collect()
}

/// (min, max) of source frames `range`, over all channels or channel `ch` only. Exact below two
/// bins, else whole bins (may reach a bin past the edges).
pub fn source_minmax(src: &Source, range: Range<u64>, ch: Option<usize>, tone: bool) -> (f32, f32) {
    let span = range.end - range.start;
    // The tones have no per-sample form: whole bins even zoomed in.
    if span < 2 * BIN && src.is_loaded() && !tone {
        let mut m = (f32::INFINITY, f32::NEG_INFINITY);
        for (_, ch) in src.data.iter().enumerate().filter(|(i, _)| ch.is_none_or(|c| c == *i)) {
            for &x in &ch[range.start as usize..range.end as usize] {
                m = (m.0.min(x), m.1.max(x));
            }
        }
        return m;
    }
    let peaks = if tone { src.peaks.tone.as_deref() } else { Some(&*src.peaks) };
    let Some(peaks) = peaks.filter(|p| !p.is_empty()) else {
        return (0.0, 0.0); // unloaded and restored without peaks: drawn flat until loaded
    };
    let levels = match ch {
        Some(c) if c < peaks.chans.len() => &peaks.chans[c],
        _ => &peaks.levels,
    };
    // Coarsest level whose bins still fit twice in the span: a handful of bins to scan.
    let mut level = 0;
    let mut size = BIN;
    while level + 1 < levels.len() && size * FACTOR as u64 * 2 <= span {
        level += 1;
        size *= FACTOR as u64;
    }
    let bins = &levels[level];
    let a = (range.start / size) as usize;
    let b = (range.end.div_ceil(size) as usize).min(bins.len());
    merge_all(&bins[a..b])
}

/// Waveform for drawing: (min, max) for each of `columns` equal slices of `range` on `track`.
/// Gaps count as silence (0). Empty columns past the end are (0, 0). `ch`: one channel only.
pub fn columns(track: &Track, range: Range<u64>, columns: usize, ch: Option<usize>, tone: bool) -> Vec<(f32, f32)> {
    let span = range.end.saturating_sub(range.start);
    let mut out = Vec::with_capacity(columns);
    let mut i = 0;
    for c in 0..columns as u64 {
        let t0 = range.start + span * c / columns as u64;
        let t1 = (range.start + span * (c + 1) / columns as u64).max(t0 + 1);
        let mut m = (f32::INFINITY, f32::NEG_INFINITY);
        let mut covered = 0;
        while i < track.blocks.len() && track.blocks[i].end() <= t0 {
            i += 1;
        }
        let mut j = i;
        while let Some(b) = track.blocks.get(j) {
            if b.offset >= t1 {
                break;
            }
            let (s, e) = (b.offset.max(t0), b.end().min(t1));
            let bm = source_minmax(&b.source, b.start + s - b.offset..b.start + e - b.offset, ch, tone);
            m = (m.0.min(bm.0), m.1.max(bm.1));
            covered += e - s;
            j += 1;
        }
        if covered < t1 - t0 {
            m = (m.0.min(0.0), m.1.max(0.0));
        }
        out.push(m);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{Block, SourceInfo};
    use std::sync::Arc;

    fn src(n: usize) -> Arc<Source> {
        let l: Vec<f32> = (0..n).map(|i| ((i * 7919) % 1000) as f32 / 1000.0 - 0.5).collect();
        let r: Vec<f32> = l.iter().map(|x| -x * 0.5).collect();
        Arc::new(Source::new(48_000, vec![l, r], SourceInfo::default()))
    }

    fn brute(s: &Source, r: Range<u64>) -> (f32, f32) {
        s.data.iter().flat_map(|c| &c[r.start as usize..r.end as usize]).fold((f32::INFINITY, f32::NEG_INFINITY), |m, &x| (m.0.min(x), m.1.max(x)))
    }

    #[test]
    fn minmax_matches_brute_force_on_aligned_ranges() {
        let s = src(100_000);
        for r in [0..100, 0..BIN * 4, BIN * 8..BIN * 200, 0..s.len() / BIN * BIN] {
            assert_eq!(source_minmax(&s, r.clone(), None, false), brute(&s, r.clone()));
            // One channel alone, from its own pyramid.
            let right = Source::new(48_000, vec![s.data[1].clone()], SourceInfo::default());
            assert_eq!(source_minmax(&s, r.clone(), Some(1), false), brute(&right, r));
        }
    }

    #[test]
    fn dual_mono_is_identical_channels_once_loaded() {
        let s = src(1000);
        assert!(!s.peaks.dual_mono);
        let l = s.data[0].clone();
        assert!(Source::new(48_000, vec![l.clone(), l.clone()], SourceInfo::default()).peaks.dual_mono);
        assert!(Source::new(48_000, vec![l], SourceInfo::default()).peaks.dual_mono);
        assert!(!Peaks::default().dual_mono);
    }

    #[test]
    fn the_tones_keep_low_sounds_out_of_the_light_layers() {
        // (peak above ~250 Hz, peak above ~2.5 kHz) of a full-scale sine.
        let tones = |hz: f32| {
            let bins = tone_bins(&(0..48000).map(|i| (i as f32 * hz * std::f32::consts::TAU / 48000.0).sin()).collect::<Vec<_>>());
            bins.iter().skip(20).fold((0.0f32, 0.0f32), |m, b| (m.0.max(-b.0), m.1.max(b.1)))
        };
        let (low, high) = (tones(60.0), tones(8000.0));
        assert!(low.0 < 0.3 && low.1 < 0.05, "{low:?}");
        // (8 kHz at 48 kHz: its samples reach 0.87.)
        assert!(high.0 > 0.8 && high.1 > 0.7, "{high:?}");
    }

    #[test]
    fn columns_follow_blocks_and_gaps() {
        let s = src(50_000);
        let t = Track::new(
            "t",
            vec![
                Block { offset: 0, source: s.clone(), start: 10_000, len: 1000, fx: None, name: None },
                Block { offset: 3000, source: s.clone(), start: 0, len: 1000, fx: None, name: None },
            ],
        );
        let cols = columns(&t, 0..4000, 4, None, false);
        assert_eq!(cols[0], brute(&s, 10_000..11_000));
        assert_eq!(cols[1], (0.0, 0.0));
        assert_eq!(cols[3], brute(&s, 0..1000));
    }
}

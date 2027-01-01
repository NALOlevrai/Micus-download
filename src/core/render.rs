//! Renders the timeline: mixes the audible tracks (volume, pan), gaps are silence, and touching
//! blocks get a ~5 ms seam crossfade so a cut never clicks. Length never changes. Used by export
//! and playback. The mix is a plain float sum: it may go past full scale (`Chunks` and the player hold it there with the same limiter).

use super::{
    effects::rack::{Glide, Plan, Rack, SIDES, TAIL_END, TAIL_SECS},
    instrument::fx::Limiter,
    model::{Block, Project, Track},
};
use std::ops::Range;

/// Half of the seam crossfade (2.5 ms each side = ~5 ms).
pub fn seam_half(rate: u32) -> u64 {
    (rate as u64 / 400).max(1)
}

/// Renders `range` into new per-channel buffers.
pub fn render(p: &Project, range: Range<u64>) -> Vec<Vec<f32>> {
    let n = range.end.saturating_sub(range.start) as usize;
    let mut out = vec![vec![0.0; n]; p.channels as usize];
    Mixer::new(p, out.len(), n).render(p, range.start, &mut out);
    out
}

/// A track with effects of its own: its rack, what it plays before them, and where its gain is.
struct Slot {
    track: u64,
    rack: Rack,
    buf: Vec<Vec<f32>>,
    /// What the player fades out under a new place or edit, before the effects (see `Mixer::keep`).
    old: Vec<Vec<f32>>,
    gain: [Glide; SIDES],
    /// Nothing played since `reset`: the gain is taken at once.
    fresh: bool,
    /// What it was last told, for a track that is gone.
    plan: Plan,
}

/// What `render_with` lets its caller change before the effects.
type Dry<'a> = dyn FnMut(Option<(&Track, &[Vec<f32>])>, &mut [Vec<f32>]) + 'a;

/// The one way the tracks become the song, for the player and the export: each track's blocks, its effects, its volume and pan. It holds what the
/// effects remember from one stretch to the next. Only `new` and `grown` take memory.
pub struct Mixer {
    slots: Vec<Slot>,
    rate: u32,
}

impl Mixer {
    /// For `sides` channels and stretches of at most `most` frames.
    pub fn new(p: &Project, sides: usize, most: usize) -> Mixer {
        let tracks = p.tracks.iter().filter(|t| !t.fx.0.is_empty()).map(|t| t.id).collect();
        Mixer::of(tracks, p.sample_rate, sides, most)
    }

    fn of(tracks: Vec<u64>, rate: u32, sides: usize, most: usize) -> Mixer {
        let room = || (0..sides).map(|_| Vec::with_capacity(most)).collect::<Vec<_>>();
        let slot = |track| Slot { track, rack: Rack::new(rate), buf: room(), old: room(), gain: Default::default(), fresh: true, plan: Plan::default() };
        Mixer { slots: tracks.into_iter().map(slot).collect(), rate }
    }

    /// The tracks it runs effects for.
    pub fn tracks(&self) -> Vec<u64> {
        self.slots.iter().map(|s| s.track).collect()
    }

    /// The mixer `p` needs in place of the one that has `have`, when a track that had no effects has some. The tracks of before stay: what they lose
    /// fades out.
    pub fn grown(have: &[u64], p: &Project, sides: usize, most: usize) -> Option<Mixer> {
        let new: Vec<u64> = p.tracks.iter().filter(|t| !t.fx.0.is_empty() && !have.contains(&t.id)).map(|t| t.id).collect();
        (!new.is_empty()).then(|| Mixer::of([have, &new].concat(), p.sample_rate, sides, most))
    }

    /// Takes the place of `old`, with all it remembers (no allocation).
    pub fn take_over(&mut self, old: &mut Mixer) {
        for s in &mut old.slots {
            if let Some(mine) = self.slots.iter_mut().find(|m| m.track == s.track) {
                std::mem::swap(mine, s);
            }
        }
    }

    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.rack.reset();
            s.fresh = true;
        }
    }

    /// An echo or a room still sounds.
    pub fn rings(&self) -> bool {
        self.slots.iter().any(|s| s.rack.rings())
    }

    /// The tracks without effects.
    fn plain(&self, p: &Project, start: u64, out: &mut [Vec<f32>]) {
        for ch in out.iter_mut() {
            ch.fill(0.0);
        }
        let channels = out.len();
        for (i, track) in p.tracks.iter().enumerate() {
            if p.audible(i) && !self.slots.iter().any(|s| s.track == track.id) {
                let mut gains = [1.0f32; 8];
                for (c, g) in gains.iter_mut().enumerate().take(channels) {
                    *g = track.gain(c, channels);
                }
                add_track(track, p.sample_rate, start, out, &gains);
            }
        }
    }

    /// Keeps the next `n` frames from `start` as they are before the effects, each times `gain(frame)`: `out` for the tracks without any, `dry` of
    /// `render` gets the others back.
    pub fn keep(&mut self, p: &Project, start: u64, n: usize, out: &mut [Vec<f32>], gain: impl Fn(usize) -> f32) {
        out.iter_mut().for_each(|c| c.resize(n, 0.0));
        self.plain(p, start, out);
        let fade = |b: &mut [Vec<f32>]| b.iter_mut().for_each(|c| c.iter_mut().enumerate().for_each(|(i, x)| *x *= gain(i)));
        fade(out);
        for s in &mut self.slots {
            s.old.iter_mut().for_each(|c| {
                c.clear();
                c.resize(n, 0.0);
            });
            if let Some(t) = p.tracks.iter().find(|t| t.id == s.track) {
                add_track(t, p.sample_rate, start, &mut s.old, &[1.0; 8]);
                fade(&mut s.old);
            }
        }
    }

    /// Renders `out[c].len()` frames starting at `start` into `out` (one buffer per project channel). Overwrites `out`, never allocates: safe to call from an
    /// audio callback on a snapshot. The effects go on from the call before. `dry` may change what they get: it is given each track with effects, what
    /// `keep` kept of it and what it plays, then nothing and the tracks without any.
    pub fn render_with(&mut self, p: &Project, start: u64, out: &mut [Vec<f32>], dry: &mut Dry) {
        self.plain(p, start, out);
        dry(None, out);
        let (n, sides, pace) = (out.first().map_or(0, Vec::len), out.len(), Glide::pace(self.rate as f32));
        for s in &mut self.slots {
            let at = p.tracks.iter().position(|t| t.id == s.track);
            let heard = at.is_some_and(|i| p.audible(i));
            for (c, g) in s.gain.iter_mut().enumerate() {
                g.to = at.filter(|_| heard).map_or(0.0, |i| p.tracks[i].gain(c, sides));
                if s.fresh {
                    g.jump();
                }
            }
            s.fresh = false;
            if s.gain.iter().all(|g| g.now == 0.0 && g.to == 0.0) {
                s.rack.reset(); // not heard: it starts anew when it is
                continue;
            }
            s.buf.iter_mut().for_each(|c| {
                c.clear();
                c.resize(n, 0.0);
            });
            if let Some(t) = at.map(|i| &p.tracks[i]) {
                add_track(t, p.sample_rate, start, &mut s.buf, &[1.0; 8]);
                dry(Some((t, &s.old)), &mut s.buf);
                s.plan = Plan::of(&t.fx);
            }
            s.rack.run(&s.plan, &mut s.buf, n, start);
            for (c, (o, b)) in out.iter_mut().zip(&s.buf).enumerate() {
                let g = &mut s.gain[c.min(SIDES - 1)];
                if g.now == g.to {
                    o.iter_mut().zip(b).for_each(|(o, x)| *o += x * g.now);
                } else {
                    o.iter_mut().zip(b).for_each(|(o, x)| *o += x * g.step(pace));
                }
            }
        }
    }

    pub fn render(&mut self, p: &Project, start: u64, out: &mut [Vec<f32>]) {
        self.render_with(p, start, out, &mut |_, _| {});
    }
}

/// Renders one track alone, at unit gain, without its effects (detection reads a track this way).
pub fn render_track_into(track: &Track, rate: u32, start: u64, out: &mut [Vec<f32>]) {
    for ch in out.iter_mut() {
        ch.fill(0.0);
    }
    add_track(track, rate, start, out, &[1.0; 8]);
}

/// Adds `track` into `out`, channel `c` scaled by `gains[c]` (channels past 8 get the last gain).
fn add_track(track: &Track, rate: u32, start: u64, out: &mut [Vec<f32>], gains: &[f32; 8]) {
    let frames = out.first().map_or(0, Vec::len) as u64;
    let end = start + frames;
    let h = seam_half(rate);
    let g = |c: usize| gains[c.min(7)];
    let blocks = &track.blocks;
    let first = blocks.partition_point(|b| b.end() + 2 * h <= start);
    for i in first..blocks.len() {
        let b = &blocks[i];
        if b.offset >= end {
            break;
        }
        let (s, e) = (b.offset.max(start), b.end().min(end));
        if s < e {
            // Its volume and fades, and a short fade where it ends on a gap with audio left behind it (a cut, a trim).
            let env = {
                let ein = b.start > 0 && !(i > 0 && blocks[i - 1].end() == b.offset);
                let eout = b.start + b.len < b.source.len() && blocks.get(i + 1).is_none_or(|n| n.offset != b.end());
                b.env().with_edges(if ein { h } else { 0 }, if eout { h } else { 0 })
            };
            for (c, dst) in out.iter_mut().enumerate() {
                let Some(src) = b.source.data.get(c) else { continue };
                let src = &src[(b.start + s - b.offset) as usize..(b.start + e - b.offset) as usize];
                let gc = g(c);
                let dst = &mut dst[(s - start) as usize..(e - start) as usize];
                match Some(env).filter(|v| !v.is_flat()) {
                    None => dst.iter_mut().zip(src).for_each(|(d, x)| *d += x * gc),
                    Some(env) => {
                        for (k, (d, x)) in dst.iter_mut().zip(src).enumerate() {
                            *d += x * gc * env.at((s - b.offset) as i64 + k as i64);
                        }
                    }
                }
            }
        }
        if let Some(next) = blocks.get(i + 1).filter(|n| n.offset == b.end()) {
            apply_seam(b, next, h, start, out, &g);
        }
    }
}

/// Source sample of `b` at timeline position `t`, reading past the block edges into its source (with its volume and fades).
fn at(b: &Block, c: usize, t: u64) -> Option<f32> {
    let idx = (b.start + t).checked_sub(b.offset)?;
    let x = b.source.data.get(c)?.get(idx as usize).copied()?;
    Some(if b.fx.is_some() { x * b.env().at(t as i64 - b.offset as i64) } else { x })
}

/// Replaces the plain splice at the seam between `a` and `b` (touching) in `out`.
/// Crossfades over up to 2*h frames using audio past each block's edge when its source has some;
/// with less than h of it (two separate files), fades out then in over h each side instead.
fn apply_seam(a: &Block, b: &Block, h: u64, start: u64, out: &mut [Vec<f32>], g: &dyn Fn(usize) -> f32) {
    let seam = a.end();
    let after_a = a.source.len() - (a.start + a.len); // audio available past a's end
    let before_b = b.start; // audio available before b's start
    let mut pre = h.min(before_b).min(a.len);
    let post = (2 * h - pre).min(after_a).min(b.len);
    pre = (2 * h - post).min(before_b).min(a.len);
    let end = start + out.first().map_or(0, Vec::len) as u64;
    let mut put = |t: u64, value: &dyn Fn(usize) -> f32| {
        if t < start || t >= end {
            return;
        }
        for (c, dst) in out.iter_mut().enumerate() {
            let orig = if t < seam { at(a, c, t) } else { at(b, c, t) }.unwrap_or(0.0);
            dst[(t - start) as usize] += (value(c) - orig) * g(c);
        }
    };
    if pre + post >= h / 2 {
        let w0 = seam - pre;
        let len = (pre + post) as f32;
        for t in w0.max(start)..(seam + post).min(end) {
            let w = ((t - w0) as f32 + 0.5) / len;
            put(t, &|c| at(a, c, t).unwrap_or(0.0) * (1.0 - w) + at(b, c, t).unwrap_or(0.0) * w);
        }
    } else {
        let (h1, h2) = (h.min(a.len), h.min(b.len));
        for t in (seam - h1).max(start)..seam.min(end) {
            let g = ((seam - t) as f32 - 0.5) / h1 as f32;
            put(t, &|c| at(a, c, t).unwrap_or(0.0) * g);
        }
        for t in seam.max(start)..(seam + h2).min(end) {
            let g = ((t - seam) as f32 + 0.5) / h2 as f32;
            put(t, &|c| at(b, c, t).unwrap_or(0.0) * g);
        }
    }
}

/// Streams a range in fixed-size chunks with one reusable buffer (no full-length copy), under the master's limiter: what is exported. To the end of the
/// song, it goes on until the echoes and the rooms of the tracks are over.
pub struct Chunks<'a> {
    mixer: Mixer,
    /// Frames of the tail given so far, and all of it (made when the range is over).
    ring: Option<(usize, Vec<Vec<f32>>)>,
    project: &'a Project,
    pos: u64,
    range: Range<u64>,
    buf: Vec<Vec<f32>>,
    limiter: Limiter,
}

impl<'a> Chunks<'a> {
    pub fn new(project: &'a Project, range: Range<u64>, chunk: usize) -> Self {
        let buf = vec![vec![0.0; chunk]; if project.plays_mono() { 1 } else { project.channels as usize }];
        let mixer = Mixer::new(project, buf.len(), chunk);
        Chunks { mixer, ring: None, project, pos: range.start, range, buf, limiter: Limiter::master(project.sample_rate as f32) }
    }

    pub fn rate(&self) -> u32 {
        self.project.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.buf.len()
    }

    pub fn total(&self) -> u64 {
        self.range.end - self.range.start
    }

    pub fn progress(&self) -> f32 {
        if self.total() == 0 { 1.0 } else { ((self.pos - self.range.start) as f32 / self.total() as f32).min(1.0) }
    }

    /// Next chunk (last one may be shorter), `None` at the end.
    pub fn next_chunk(&mut self) -> Option<&[Vec<f32>]> {
        let n = self.range.end.saturating_sub(self.pos).min(self.buf.first()?.capacity() as u64) as usize;
        if n == 0 {
            return self.next_of_tail();
        }
        for ch in &mut self.buf {
            ch.resize(n, 0.0);
        }
        self.mixer.render(self.project, self.pos, &mut self.buf);
        self.limiter.run(&mut self.buf);
        self.pos += n as u64;
        Some(&self.buf)
    }

    fn next_of_tail(&mut self) -> Option<&[Vec<f32>]> {
        if self.ring.is_none() {
            let (mut tail, most) = (vec![Vec::new(); self.buf.len()], self.project.sample_rate as usize * TAIL_SECS as usize);
            while self.range.end >= self.project.len() && self.mixer.rings() && tail[0].len() < most {
                let n = (most - tail[0].len()).min(self.buf[0].capacity());
                self.buf.iter_mut().for_each(|c| c.resize(n, 0.0));
                self.mixer.render(self.project, self.pos, &mut self.buf);
                self.limiter.run(&mut self.buf);
                self.pos += n as u64;
                tail.iter_mut().zip(&self.buf).for_each(|(t, b)| t.extend_from_slice(b));
            }
            let end = tail.iter().filter_map(|c| c.iter().rposition(|x| x.abs() > TAIL_END)).max().map_or(0, |i| i + 1);
            tail.iter_mut().for_each(|c| c.truncate(end));
            self.ring = Some((0, tail));
        }
        let (given, tail) = self.ring.as_mut()?;
        let n = (tail[0].len() - *given).min(self.buf[0].capacity());
        for (b, t) in self.buf.iter_mut().zip(tail.iter()) {
            b.clear();
            b.extend_from_slice(&t[*given..*given + n]);
        }
        *given += n;
        (n > 0).then_some(&self.buf[..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{Source, SourceInfo};
    use std::sync::Arc;

    fn sine(n: usize, f: f32) -> Arc<Source> {
        let d: Vec<f32> = (0..n).map(|i| (i as f32 * f * std::f32::consts::TAU / 48_000.0).sin() * 0.8).collect();
        Arc::new(Source::new(48_000, vec![d], SourceInfo::default()))
    }

    fn project(blocks: Vec<Block>) -> Project {
        Project { sample_rate: 48_000, channels: 1, tracks: vec![Track::new("t", blocks)], ..Default::default() }
    }

    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn mix_follows_mute_solo_volume_pan_and_gaps() {
        let dc = |v: f32, offset: u64, ch: usize| Track::new("t", vec![Block { offset, source: Arc::new(Source::new(48_000, vec![vec![v; 1000]; ch], SourceInfo::default())), start: 0, len: 1000, fx: None, name: None }]);
        // A at 0..1000, B at 500..1500, C at 2000..3000: 1500..2000 is a gap in every track.
        let mut p = Project { sample_rate: 48_000, channels: 2, tracks: vec![dc(0.25, 0, 2), dc(0.875, 500, 2), dc(0.5, 2000, 2)], ..Default::default() };
        let at = |p: &Project, f: u64| render(p, f..f + 1).iter().map(|c| c[0]).collect::<Vec<f32>>();
        let near = |a: Vec<f32>, b: [f32; 2]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert_eq!(at(&p, 250), vec![0.25, 0.25], "unity at 0 dB, center");
        assert_eq!(at(&p, 750), vec![1.125, 1.125], "tracks add up, past full scale (the encoder clamps)");
        assert_eq!(at(&p, 1750), vec![0.0, 0.0], "a gap in every track is silent");
        assert_eq!(p.len(), 3000);
        p.tracks[1].mute = true;
        assert_eq!(at(&p, 750), vec![0.25, 0.25], "muted");
        p.tracks[1].solo = true;
        assert_eq!(at(&p, 750), vec![0.875, 0.875], "solo wins over mute, and silences the others");
        assert_eq!(at(&p, 2500), vec![0.0, 0.0]);
        p.tracks[1].solo = false;
        p.tracks[0].volume_db = -20.0 * 2f32.log10();
        assert!(near(at(&p, 250), [0.125, 0.125]), "-6.02 dB halves");
        p.tracks[0].volume_db = 0.0;
        p.tracks[0].pan = -1.0;
        assert!(near(at(&p, 250), [0.25 * std::f32::consts::SQRT_2, 0.0]), "hard left: +3 dB left, nothing right");
        p.tracks[0].pan = 1.0;
        assert!(near(at(&p, 250), [0.0, 0.25 * std::f32::consts::SQRT_2]));
        p.tracks[0].pan = 0.5;
        let lr = at(&p, 250);
        assert!((lr[0] * lr[0] + lr[1] * lr[1] - 2.0 * 0.25 * 0.25).abs() < 1e-5, "constant power");
        // A mono project ignores pan.
        let mono = Project { sample_rate: 48_000, channels: 1, tracks: vec![Track { pan: -1.0, ..dc(0.25, 0, 1) }], ..Default::default() };
        assert_eq!(at(&mono, 250), vec![0.25]);
    }

    /// E10: two loud tracks were cut at full scale in the file. A mix that never passes it is not touched.
    #[test]
    fn two_loud_tracks_are_turned_down_not_cut_and_a_quieter_mix_is_the_same_bit_for_bit() {
        let mix = |level: f32| {
            let mut p = project(vec![Block { offset: 0, source: sine(48_000, 440.0), start: 0, len: 48_000, fx: None, name: None }]);
            p.tracks.push(p.tracks[0].clone());
            p.tracks.iter_mut().for_each(|t| t.volume_db = 20.0 * level.log10());
            let mut chunks = Chunks::new(&p, 0..p.len(), 1000);
            let mut out = Vec::new();
            while let Some(c) = chunks.next_chunk() {
                out.extend_from_slice(&c[0]);
            }
            (render(&p, 0..p.len()).remove(0), out)
        };
        let (sum, out) = mix(0.62); // 2 x 0.8 x 0.62 = 0.992
        assert!(sum.iter().any(|x| *x > 0.98) && sum == out);
        let (sum, out) = mix(1.0);
        assert!(sum.iter().any(|x| *x > 1.5) && out.iter().all(|x| x.abs() <= 1.000_001));
        // A gain, not a cut: past the first swing the wave keeps its shape.
        let g = out[10_000..40_000].iter().zip(&sum[10_000..]).filter(|(_, s)| s.abs() > 0.1).map(|(o, s)| o / s);
        let (lo, hi) = g.fold((f32::MAX, 0.0f32), |(a, b), g| (a.min(g), b.max(g)));
        assert!(lo > 0.6 && hi - lo < 0.01, "{lo} {hi}");
    }

    #[test]
    fn contiguous_split_is_transparent() {
        let s = sine(10_000, 440.0);
        let p = project(vec![
            Block { offset: 0, source: s.clone(), start: 0, len: 4000, fx: None, name: None },
            Block { offset: 4000, source: s.clone(), start: 4000, len: 6000, fx: None, name: None },
        ]);
        let out = render(&p, 0..10_000);
        for (a, b) in out[0].iter().zip(&s.data[0]) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn cut_seam_is_smooth_and_keeps_length() {
        let s = sine(20_000, 440.0);
        // Cut 37 samples out of the middle: a naive splice jumps.
        let p = project(vec![
            Block { offset: 0, source: s.clone(), start: 0, len: 10_000, fx: None, name: None },
            Block { offset: 10_000, source: s.clone(), start: 10_037, len: 9_963, fx: None, name: None },
        ]);
        let out = render(&p, 0..p.len());
        assert_eq!(out[0].len(), 19_963);
        let natural = max_step(&s.data[0]);
        let mut naive = s.data[0][..10_000].to_vec();
        naive.extend_from_slice(&s.data[0][10_037..]);
        assert!(max_step(&naive) > natural * 3.0);
        assert!(max_step(&out[0]) < natural * 1.5, "{} vs {}", max_step(&out[0]), natural);
        // Chunked render gives the same samples.
        let mut chunks = Chunks::new(&p, 0..p.len(), 777);
        let mut joined = Vec::new();
        while let Some(c) = chunks.next_chunk() {
            joined.extend_from_slice(&c[0]);
        }
        assert_eq!(joined, out[0]);
    }

    #[test]
    fn a_trimmed_edge_does_not_click() {
        let s = sine(20_000, 440.0);
        let p = project(vec![Block { offset: 1000, source: s.clone(), start: 5_027, len: 10_000, fx: None, name: None }]);
        let out = render(&p, 0..12_000);
        assert!(s.data[0][5_027].abs() > 0.05 || s.data[0][15_026].abs() > 0.05, "the cut is in the middle of the wave");
        assert!(max_step(&out[0]) < max_step(&s.data[0]) * 1.1, "{} vs {}", max_step(&out[0]), max_step(&s.data[0]));
        assert_eq!(out[0][6000], s.data[0][10_027], "untouched past the edge");
    }

    #[test]
    fn a_split_inside_a_fade_does_not_change_the_sound() {
        use crate::core::{edit, effects::chain::{Mix, MixStep}};
        let dc = Arc::new(Source::new(48_000, vec![vec![0.5; 96_000]], SourceInfo::default()));
        let p = project(vec![Block { offset: 0, source: dc, start: 0, len: 96_000, fx: None, name: None }]);
        let fade = |value| Some(MixStep { value, on: true });
        let p = edit::set_fx(&p, &[(0, 0)], |f| f.mix = Mix { fade_in: fade(48_000), fade_out: fade(30_000), ..Mix::default() }).unwrap().project;
        let before = render(&p, 0..96_000);
        let mut cut = p.clone();
        // In the fade in (twice), and in the fade out.
        for at in [12_000, 24_000, 80_000] {
            cut = edit::split_at(&cut, &[0], at).unwrap().project;
        }
        assert_eq!(cut.tracks[0].blocks.len(), 4);
        let after = render(&cut, 0..96_000);
        let worst = before[0].iter().zip(&after[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.003, "the gain moved by {worst}");
        let mix = &cut.tracks[0].blocks[1].fx.as_ref().unwrap().mix;
        assert_eq!((mix.within, toml::from_str::<Mix>(&toml::to_string(mix).unwrap()).unwrap()), (Some((12_000, 72_000)), mix.clone()), "saved with the song");
        // Joined again (nothing deleted between), it is the block it was.
        let mut t = cut.tracks[0].clone();
        for at in [12_000, 24_000, 80_000] {
            edit::join(&mut t, at);
        }
        assert_eq!((t.blocks.len(), t.blocks[0].fx.as_ref().unwrap().mix.clone()), (1, p.tracks[0].blocks[0].fx.as_ref().unwrap().mix.clone()));
    }

    #[test]
    fn separate_files_fade_through_zero() {
        let dc = |v: f32| Arc::new(Source::new(48_000, vec![vec![v; 5000]], SourceInfo::default()));
        let p = project(vec![
            Block { offset: 0, source: dc(0.9), start: 0, len: 5000, fx: None, name: None },
            Block { offset: 5000, source: dc(-0.9), start: 0, len: 5000, fx: None, name: None },
        ]);
        let out = render(&p, 0..10_000);
        assert!(max_step(&out[0]) < 0.02);
        assert_eq!(out[0][0], 0.9);
        assert_eq!(out[0][9999], -0.9);
    }

    #[test]
    fn no_crossfade_across_gap() {
        let dc = Arc::new(Source::new(48_000, vec![vec![0.5; 1000]], SourceInfo::default()));
        let p = project(vec![
            Block { offset: 0, source: dc.clone(), start: 0, len: 1000, fx: None, name: None },
            Block { offset: 1500, source: dc, start: 0, len: 1000, fx: None, name: None },
        ]);
        let out = render(&p, 0..2500);
        assert_eq!(out[0][999], 0.5);
        assert_eq!(out[0][1000], 0.0);
        assert_eq!(out[0][1499], 0.0);
        assert_eq!(out[0][1500], 0.5);
    }
}

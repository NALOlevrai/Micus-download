//! Find silences and Find clicks, on one track at a time (silences also across every track). Detection only reads the project; the
//! results are timeline ranges the GUI shows as regions. Gaps between blocks are silence. Stereo:
//! the louder channel. A block's own volume and fades count (what is heard); the track's mute, solo, volume and pan do not: they only shape the mix.

use super::{
    edit::{self, Edit},
    effects::{self, chain::{Env, Geo, CLICKS}, Layout},
    model::{Block, Project, Track},
    peaks::BIN,
    render::{self, render_track_into},
    task::TaskCtl,
    Result,
};
use std::ops::Range;

/// Loudest absolute sample per `BIN` frames of the timeline, read from the peak pyramid only (no
/// sample pass, so instant on 2 h). A bin a block only partly covers counts the source samples
/// around the block edge too: louder, never quieter, so regions never eat into sound.
pub fn loudness(track: &Track) -> Vec<f32> {
    let len = track.len();
    let mut env = vec![0.0f32; len.div_ceil(BIN) as usize];
    for b in &track.blocks {
        let Some(level) = b.source.peaks.level0() else {
            // No peaks (still loading): treat the block as loud, it is never cut.
            env[(b.offset / BIN) as usize..b.end().div_ceil(BIN) as usize].fill(f32::INFINITY);
            continue;
        };
        let mix = b.fx.as_ref().map(|f| Env::new(&f.mix, b.len));
        for sbin in (b.start / BIN)..(b.start + b.len).div_ceil(BIN) {
            let (mn, mx) = level[sbin as usize];
            // Where this source bin lands on the timeline, clipped to the block.
            let t0 = (sbin * BIN).max(b.start) - b.start + b.offset;
            let t1 = ((sbin + 1) * BIN).min(b.start + b.len) - b.start + b.offset;
            // The loudest of the block's gain in the bin (a fade in or out is highest at one end, where they meet in the middle).
            let gain = mix.map_or(1.0, |m| [t0, (t0 + t1) / 2, t1 - 1].map(|t| m.at((t - b.offset) as i64)).into_iter().fold(0.0, f32::max));
            let v = mn.abs().max(mx.abs()) * gain;
            for t in t0 / BIN..t1.div_ceil(BIN) {
                env[t as usize] = env[t as usize].max(v);
            }
        }
    }
    env
}

/// `loudness` of the whole mix input: the loudest track per bin, muted tracks too, to the project end.
pub fn loudness_all(p: &Project) -> Vec<f32> {
    let mut env = vec![0.0f32; p.len().div_ceil(BIN) as usize];
    for t in &p.tracks {
        for (e, v) in env.iter_mut().zip(loudness(t)) {
            *e = e.max(v);
        }
    }
    env
}

/// Silent regions: runs of bins below `threshold_db` lasting at least `min_len` frames.
pub fn silences(env: &[f32], len: u64, threshold_db: f32, min_len: u64) -> Vec<Range<u64>> {
    let thr = 10f32.powf(threshold_db / 20.0);
    let mut out = Vec::new();
    let mut start = None;
    for (i, &v) in env.iter().chain(std::iter::once(&f32::INFINITY)).enumerate() {
        match (v < thr, start) {
            (true, None) => start = Some(i as u64 * BIN),
            (false, Some(s)) => {
                let e = (i as u64 * BIN).min(len);
                if e - s >= min_len.max(1) {
                    out.push(s..e);
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Removes `regions` (sorted, not overlapping) of track `t` as one edit, leaving `keep` frames of each.
pub fn cut_silences(p: &Project, t: usize, regions: &[Range<u64>], keep: u64) -> Edit {
    edit::delete_many(p, t, &cuts(regions, keep))
}

/// `cut_silences` on every track at once (regions silent on all of them), so the tracks stay in sync.
pub fn cut_silences_everywhere(p: &Project, regions: &[Range<u64>], keep: u64) -> Edit {
    let cuts = cuts(regions, keep);
    let mut project = p.clone();
    for t in 0..p.tracks.len() {
        project = edit::delete_many(&project, t, &cuts).project;
    }
    let len = p.len();
    let changes = cuts.iter().rev().map(|r| r.start.min(len)..r.end.min(len)).filter(|r| !r.is_empty()).map(edit::Change::Remove).collect();
    Edit { project, changes }
}

fn cuts(regions: &[Range<u64>], keep: u64) -> Vec<Range<u64>> {
    regions
        .iter()
        .filter(|r| r.end - r.start > keep)
        .map(|r| {
            let half = keep / 2;
            r.start + half..r.end - (keep - half)
        })
        .collect()
}

/// A possible click: where it is and how much it stands out (higher = surer).
#[derive(Clone, Debug, PartialEq)]
pub struct Click {
    pub range: Range<u64>,
    pub score: f32,
}

/// Score a click needs at `sensitivity` (0..100 %): 100 % takes faint ones, 0 % only huge ones.
pub fn min_score(sensitivity: f32) -> f32 {
    MAX_SCORE * (MIN_SCORE / MAX_SCORE).powf(sensitivity.clamp(0.0, 100.0) / 100.0)
}

/// A click found on the audio under a block's effects: where it is on the timeline, and in that audio (source id, frames).
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub click: Click,
    pub dry: u64,
    pub at: (u64, u64),
}

/// The clicks of the recorded blocks of track `t` inside `range`, looked for under their effects, where they are repaired
/// (`chain::CLICKS`). Not the ones a block repairs already, nor in a take of notes: a synth has attacks, not clicks.
pub fn clicks_under(p: &Project, t: usize, range: Range<u64>, ctl: &TaskCtl) -> Result<Vec<Found>> {
    let track = &p.tracks[t];
    let mut out: Vec<Found> = Vec::new();
    for (i, b) in track.blocks.iter().enumerate() {
        ctl.set_part(i, track.blocks.len());
        let dry = b.dry();
        if b.notes().is_some() || b.end() <= range.start || b.offset >= range.end || !dry.is_loaded() || dry.is_missing() {
            continue;
        }
        let geo = b.fx.as_ref().zip(b.source.fx_key.as_ref()).map(|(f, k)| (f.dry_start, Geo::of(k, b.source.len())));
        // Between a place in the block's own source and one in the audio under its effects (Speed, Reverse).
        let to_dry = |x: u64| geo.map_or(x, |(from, g)| from + g.to_dry(x));
        let from_dry = |x: u64| geo.map_or(x, |(from, g)| g.from_dry(x.saturating_sub(from)));
        let (s, e) = (range.start.max(b.offset) - b.offset + b.start, range.end.min(b.end()) - b.offset + b.start);
        let (x, y) = (to_dry(s), to_dry(e));
        let (lo, hi) = (x.min(y), x.max(y));
        let alone = Project { sample_rate: p.sample_rate, channels: p.channels, tracks: vec![Track::new("", vec![Block { offset: 0, source: dry.clone(), start: 0, len: dry.len(), fx: None, name: None }])], ..Default::default() };
        let mended = b.fx.as_ref().and_then(|f| f.chain.get(CLICKS)).filter(|s| s.on).map_or(&[][..], |s| &s.clicks);
        // From a little before: the first 20 ms only tell what the sound is like.
        let warm = lo.saturating_sub(p.sample_rate as u64 / 40);
        for c in find_clicks(&alone, 0, warm..hi, ctl)? {
            let at = (c.range.start, c.range.end);
            if at.0 < lo || at.1 > hi || mended.iter().any(|m| m.0 < at.1 && at.0 < m.1) {
                continue;
            }
            let (x, y) = (from_dry(at.0), from_dry(at.1));
            let on = |x: u64| b.offset + x.clamp(b.start, b.start + b.len) - b.start;
            out.push(Found { click: Click { range: on(x.min(y))..on(x.max(y)), score: c.score }, dry: dry.id, at });
        }
    }
    out.sort_by_key(|f| f.click.range.start);
    Ok(out)
}

/// Repairs `found` as an effect of the blocks that play that audio: it can be turned off or taken away. One edit.
pub fn repair_found(p: &Project, found: &[Found]) -> Option<Edit> {
    let holds = |b: &Block| found.iter().any(|f| f.dry == b.dry().id);
    let picks: Vec<(usize, usize)> = p.tracks.iter().enumerate().flat_map(|(t, k)| k.blocks.iter().enumerate().filter(|(_, b)| holds(b)).map(move |(i, _)| (t, i))).collect();
    edit::set_fx(p, &picks, |fx| {
        let (id, span) = (fx.dry.id, fx.dry_start..fx.dry_start + fx.dry_len);
        let mine: Vec<_> = found.iter().filter(|f| f.dry == id && f.at.0 >= span.start && f.at.1 <= span.end).map(|f| f.at).collect();
        if !mine.is_empty() {
            fx.chain.add_clicks(mine);
        }
    })
}

const MIN_SCORE: f32 = 6.0;
const MAX_SCORE: f32 = 60.0;
const RENDER: u64 = 1 << 18;

/// Every spike of track `t` inside `range` scoring above the 100 % sensitivity level, in timeline order. A sample stands out
/// when its jump from the line through the two before it (second difference) is many times the
/// average jump of the previous ~20 ms. Close jumps merge; anything longer than 4 ms is a sound,
/// not a click. One pass over the audio on a worker thread; the slider then only filters.
#[allow(clippy::needless_range_loop)] // frame i across every channel
pub fn find_clicks(p: &Project, t: usize, range: Range<u64>, ctl: &TaskCtl) -> Result<Vec<Click>> {
    let rate = p.sample_rate.max(1) as u64;
    let window = (rate / 50).max(16) as usize;
    let join = (rate / 1000).max(2); // spikes closer than 1 ms are one click
    let max_len = rate * 4 / 1000;
    let pad = (rate / 10_000).max(2); // 0.1 ms each side for the repair
    let track = &p.tracks[t];
    let len = range.end.min(track.len());
    let ch = p.channels as usize;
    let mut buf = vec![vec![0.0f32; RENDER as usize]; ch];
    let mut hist = vec![[0.0f32; 2]; ch];
    let mut ring = vec![0.0f32; window];
    let (mut sum, mut ri, mut filled) = (0.0f64, 0, 0);
    let mut out = Vec::new();
    let mut cur: Option<(u64, u64, f32)> = None;
    let flush = |cur: &mut Option<(u64, u64, f32)>, out: &mut Vec<Click>| {
        if let Some((s, e, score)) = cur.take()
            && e - s <= max_len
        {
            out.push(Click { range: s.saturating_sub(pad)..(e + 1 + pad).min(len), score });
        }
    };
    let mut at = range.start;
    while at < len {
        ctl.check()?;
        let n = RENDER.min(len - at) as usize;
        for b in &mut buf {
            b.truncate(n);
        }
        render_track_into(track, p.sample_rate, at, &mut buf);
        for i in 0..n {
            let mut d = 0.0f32;
            for c in 0..ch {
                let x = buf[c][i];
                let [x1, x2] = hist[c];
                d = d.max((x - 2.0 * x1 + x2).abs());
                hist[c] = [x, x1];
            }
            let pos = at + i as u64;
            let level = (sum / filled.max(1) as f64) as f32;
            if filled == window && d > 0.01 {
                let score = d / (level + 1e-4);
                if score >= MIN_SCORE {
                    match &mut cur {
                        Some((_, e, sc)) if pos - *e <= join => {
                            *e = pos;
                            *sc = sc.max(score);
                        }
                        _ => {
                            flush(&mut cur, &mut out);
                            cur = Some((pos, pos, score));
                        }
                    }
                }
            }
            if cur.as_ref().is_some_and(|(_, e, _)| pos - e > join) {
                flush(&mut cur, &mut out);
            }
            sum += d as f64 - ring[ri] as f64;
            ring[ri] = d;
            ri = (ri + 1) % window;
            filled = (filled + 1).min(window);
        }
        at += n as u64;
        ctl.set_progress((at - range.start) as f32 / (len - range.start) as f32);
    }
    flush(&mut cur, &mut out);
    Ok(out)
}

/// Replaces each range with a smooth curve (cubic Hermite) between the samples around it.
/// `layout` maps the timeline to `audio` (gaps excluded). Never changes the length.
pub fn repair(audio: &mut [Vec<f32>], layout: &Layout, clicks: &[Range<u64>]) {
    let mut base = 0u64; // buffer index where the current block starts
    let mut bi = 0;
    for r in clicks {
        while bi < layout.len() && layout[bi].0 + layout[bi].1 <= r.start {
            base += layout[bi].1;
            bi += 1;
        }
        let Some(&(off, blen)) = layout.get(bi) else { break };
        if r.start < off || r.end > off + blen {
            continue; // across a block edge or a gap: leave it
        }
        let (s, e) = ((base + r.start - off) as usize, (base + r.end - off) as usize);
        for ch in audio.iter_mut() {
            if s < 2 || e + 1 >= ch.len() {
                continue;
            }
            let (y0, y1) = (ch[s - 1], ch[e]);
            let (m0, m1) = (ch[s - 1] - ch[s - 2], ch[e + 1] - ch[e]);
            let n = (e - s + 1) as f32;
            for (j, v) in ch[s..e].iter_mut().enumerate() {
                let t = (j + 1) as f32 / n;
                let (t2, t3) = (t * t, t * t * t);
                *v = (2.0 * t3 - 3.0 * t2 + 1.0) * y0 + (t3 - 2.0 * t2 + t) * m0 * n + (-2.0 * t3 + 3.0 * t2) * y1 + (t3 - t2) * m1 * n;
            }
        }
    }
}

/// Repairs `clicks` (sorted timeline ranges of track `t`) in the audio they span: the batch window and the CLI, which write a new file.
pub fn repair_clicks(p: Project, t: usize, clicks: Vec<Range<u64>>, ctl: &TaskCtl) -> Result<Edit> {
    let (Some(first), Some(last)) = (clicks.first(), clicks.last()) else { return Ok(Edit { project: p, changes: vec![] }) };
    // Margin each side: the curve needs the slopes around a click, and the seams of the new audio
    // (crossfaded at playback) must fall where nothing changed, or they would mix the click back in.
    let margin = 2 * render::seam_half(p.sample_rate) + 2;
    let span = first.start.saturating_sub(margin)..(last.end + margin).min(p.tracks[t].len());
    effects::apply_with(p, t, span.clone(), false, ctl, |audio, layout, _| {
        let rel: Vec<Range<u64>> = clicks.iter().map(|r| r.start - span.start..r.end - span.start).collect();
        let layout: Vec<(u64, u64)> = layout.iter().map(|(o, l)| (o - span.start, *l)).collect();
        repair(audio, &layout, &rel);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        edit::Change,
        model::{Source, SourceInfo},
        render::render,
    };
    use std::sync::Arc;

    const R: u64 = 48_000;

    /// 1 s tone, 1 s near-silence (-60 dB hiss), 1 s tone, as stereo with the tone louder on the right.
    fn speech_with_pauses() -> Arc<Source> {
        let n = 3 * R as usize;
        let l: Vec<f32> = (0..n)
            .map(|i| {
                let quiet = (R as usize..2 * R as usize).contains(&i);
                let s = (i as f32 * 0.05).sin();
                if quiet { s * 0.001 } else { s * 0.1 }
            })
            .collect();
        let r = l.iter().map(|x| x * 3.0).collect();
        Arc::new(Source::new(48_000, vec![l, r], SourceInfo::default()))
    }

    /// D21: a block turned down to -40 dB, and the end of a long fade out, are silence.
    #[test]
    fn a_blocks_own_volume_and_fades_count() {
        use crate::core::effects::chain::set_value;
        let x: Vec<f32> = (0..4 * R).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let p = Project::from_source(Arc::new(Source::new(R as u32, vec![x], SourceInfo::default())));
        let with = |key: &str, v: f32| {
            let e = edit::set_fx(&p, &[(0, 0)], |f| {
                crate::core::effects::chain::add_default(f, key, R as u32);
                set_value(f, key, 0, v, R as u32);
            });
            silences(&loudness(&e.unwrap().project.tracks[0]), p.len(), -45.0, R / 100)
        };
        assert!(silences(&loudness(&p.tracks[0]), p.len(), -45.0, R / 100).is_empty());
        assert_eq!(with("amplify", -40.0), vec![0..p.len()]);
        let tail = with("fade-out", 3.0);
        assert!(tail.len() == 1 && tail[0].end == p.len() && tail[0].start > 3 * R, "{tail:?}");
    }

    #[test]
    fn silences_with_gaps_and_min_length() {
        let s = speech_with_pauses();
        let mut p = Project::from_source(s.clone());
        // Second copy after a 0.25 s gap: the gap is silence too.
        p.tracks[0].blocks.push(Block { offset: 3 * R + R / 4, source: s, start: 0, len: R, fx: None, name: None });
        let env = loudness(&p.tracks[0]);
        let found = silences(&env, p.len(), -45.0, R / 2);
        assert_eq!(found.len(), 1, "{found:?}");
        let quiet = &found[0];
        assert!(quiet.start >= R && quiet.start <= R + BIN, "{quiet:?}");
        assert!(quiet.end <= 2 * R && quiet.end >= 2 * R - BIN, "{quiet:?}");
        // A shorter minimum also finds the gap.
        let found = silences(&env, p.len(), -45.0, R / 10);
        assert_eq!(found.len(), 2);
        assert!(found[1].start >= 3 * R && found[1].end <= 3 * R + R / 4 + BIN);
        // A higher threshold reaches into the quiet tone on the left only if the right is quiet too.
        assert!(silences(&env, p.len(), -10.0, R / 2).len() <= 2);
        // A track that ends in silence: the region stops at the end.
        let tail = silences(&env[..(2 * R / BIN) as usize], 2 * R, -45.0, R / 2);
        assert_eq!(tail.last().map(|r| r.end), Some(2 * R));
    }

    #[test]
    fn cut_silences_keeps_a_pause_in_one_step() {
        let p = Project::from_source(speech_with_pauses());
        let regions = vec![R..2 * R, 2 * R + 100..2 * R + 200];
        let keep = R / 5;
        let e = cut_silences(&p, 0, &regions, keep);
        // The first region leaves 0.2 s; the second is shorter than the pause and stays.
        assert_eq!(e.project.len(), 3 * R - (R - keep));
        assert_eq!(e.changes, vec![Change::Remove(R + keep / 2..2 * R - keep / 2)]);
        let out = render(&e.project, 0..e.project.len());
        assert_eq!(out[0][(R / 2) as usize], p.tracks[0].blocks[0].source.data[0][(R / 2) as usize]);
        // No pause: the whole region goes.
        assert_eq!(cut_silences(&p, 0, &regions, 0).project.len(), 3 * R - R - 100);
    }

    #[test]
    fn silences_of_every_track_are_cut_everywhere() {
        // Voice with a pause at 1-2 s, music silent at 1.5-2.5 s, a short track and an empty one.
        let voice = speech_with_pauses();
        let mut p = Project::from_source(voice.clone());
        let music: Vec<f32> = (0..3 * R).map(|i| if (3 * R / 2..5 * R / 2).contains(&i) { 0.0 } else { (i as f32 * 0.05).sin() * 0.5 }).collect();
        let music = Arc::new(Source::new(R as u32, vec![music.clone(), music], SourceInfo::default()));
        p.tracks.push(Track::new("Music", vec![Block { offset: 0, source: music, start: 0, len: 3 * R, fx: None, name: None }]));
        p.tracks.push(Track::new("Short", vec![Block { offset: 0, source: voice, start: 0, len: R / 2, fx: None, name: None }]));
        p.tracks.push(Track::new("Empty", Vec::new()));
        p.tracks[1].mute = true; // muted tracks count too
        let found = silences(&loudness_all(&p), p.len(), -45.0, R / 4);
        assert_eq!(found.len(), 1, "{found:?}");
        let r = found[0].clone();
        assert!(r.start >= 3 * R / 2 && r.start <= 3 * R / 2 + BIN && r.end <= 2 * R && r.end >= 2 * R - BIN, "{r:?}");
        let e = cut_silences_everywhere(&p, &found, 0);
        let cut = r.end - r.start;
        let lens: Vec<u64> = e.project.tracks.iter().map(Track::len).collect();
        assert_eq!(lens, [3 * R - cut, 3 * R - cut, R / 2, 0], "every track loses the same span");
        assert_eq!(e.changes, vec![Change::Remove(r)]);
    }

    fn with_clicks(at: &[u64]) -> Vec<f32> {
        let mut x: Vec<f32> = (0..2 * R as usize).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / R as f32).sin() * 0.3).collect();
        for &a in at {
            x[a as usize] += 0.6;
            x[a as usize + 1] -= 0.4;
        }
        x
    }

    #[test]
    fn finds_clicks_and_repair_keeps_length() {
        let at = [20_000u64, 50_000, 70_001];
        let x = with_clicks(&at);
        let p = Project::from_source(Arc::new(Source::new(48_000, vec![x.clone()], SourceInfo::default())));
        let clicks = find_clicks(&p, 0, 0..p.len(), &TaskCtl::default()).unwrap();
        assert_eq!(clicks.len(), 3, "{clicks:?}");
        for (c, a) in clicks.iter().zip(at) {
            assert!(c.range.contains(&a) && c.range.end - c.range.start < 200, "{c:?}");
            assert!(c.score >= min_score(60.0), "found at the default sensitivity: {c:?}");
        }
        // A clean tone has none.
        let clean = Project::from_source(Arc::new(Source::new(48_000, vec![with_clicks(&[])], SourceInfo::default())));
        assert!(find_clicks(&clean, 0, 0..clean.len(), &TaskCtl::default()).unwrap().is_empty());

        let ranges: Vec<_> = clicks.iter().map(|c| c.range.clone()).collect();
        let e = repair_clicks(p.clone(), 0, ranges[..2].to_vec(), &TaskCtl::default()).unwrap();
        assert_eq!(e.project.len(), p.len());
        assert!(e.changes.is_empty());
        let out = render(&e.project, 0..p.len())[0].clone();
        let clean = with_clicks(&[]);
        for r in &ranges[..2] {
            let err = (r.start..r.end).map(|i| (out[i as usize] - clean[i as usize]).abs()).fold(0.0f32, f32::max);
            assert!(err < 0.02, "repaired close to the clean tone: {err}");
        }
        assert_eq!(out[70_001], x[70_001], "unselected click left alone");
        assert_eq!(out[30_000], x[30_000]);
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn repair_maps_through_blocks_and_gaps() {
        let mut a = vec![(0..20).map(|i| i as f32).collect::<Vec<f32>>()];
        a[0][14] = 100.0;
        // Two blocks of 10 at timeline 0 and 50: buffer index 14 is timeline 54.
        repair(&mut a, &[(0, 10), (50, 10)], &[54..55]);
        assert!((a[0][14] - 14.0).abs() < 1e-4, "{}", a[0][14]);
        assert_eq!(a[0][13], 13.0);
        assert_eq!(a[0][15], 15.0);
    }
}

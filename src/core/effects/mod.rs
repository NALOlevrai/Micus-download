//! Effects. Adding one = a new file implementing `Effect` + one line in `EFFECTS`; the menu,
//! parameter dialog, batch window, CLI flags and shortcuts all read this list.
//! The list order is also the processing order in batch and CLI.

mod basic;
pub mod chain;
mod denoise;
mod live;
mod more;
mod normalize;
mod pitch;
pub(crate) mod psola;
pub mod rack;
mod stream;
mod vocoder;
mod voice;

pub use live::LiveVoice;
#[cfg(test)]
pub(crate) use live::tests::allocations;
pub use voice::{tau_ms, VoiceFx, VoiceSet, KNOBS as VOICE_KNOBS, NAMES as VOICE_STYLES, SHOWN as VOICE_STYLES_SHOWN, TALK_BOX};

use super::{
    decode, sys,
    edit::{self, Edit},
    export,
    model::{Block, Project, Source, Track},
    task::TaskCtl,
    err, Result,
};
use std::{ops::Range, sync::Arc};

pub struct Param {
    /// CLI flag name for every parameter after the first (the first is the effect flag's value).
    pub key: &'static str,
    pub label: &'static str,
    pub default: f32,
    pub min: f32,
    pub max: f32,
    pub unit: &'static str,
}

impl Param {
    pub fn check(&self, v: f32) -> Result<()> {
        if v.is_finite() && (self.min..=self.max).contains(&v) {
            Ok(())
        } else {
            err(format!("{} must be between {} and {} {}", self.label, self.min, self.max, self.unit))
        }
    }
}

/// How an effect changes the length of what it processes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Timing {
    /// Same length out (every effect that runs in place: the batch window and the CLI only take these).
    Same,
    /// The length changes with the values (Speed): it runs through `render`.
    Stretch,
    /// Something rings on after the end (Echo, Reverb): a block effect pads the audio with room for it first.
    Tail,
}

pub trait Effect: Sync {
    /// Identifier and CLI flag (`--normalize`).
    fn key(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    /// Greyed out without a selection; otherwise applies to the whole track when nothing is selected.
    fn needs_selection(&self) -> bool;
    fn params(&self) -> &'static [Param];
    /// Processes the covered audio in place (one buffer per channel, gaps excluded, same length out).
    /// `values` follow `params()`. Call `ctl.check()` and `ctl.set_progress()` in long loops.
    fn process(&self, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()>;
    fn timing(&self) -> Timing {
        Timing::Same
    }
    /// Whether the batch window and the CLI take it: they run in place, so the effects that change the length or ring on do not
    /// (unless they also work cut at the file's end, like a style's reverb).
    fn in_batch(&self) -> bool {
        self.timing() == Timing::Same
    }
    /// `process` that may change the length (a block effect's render step).
    fn render(&self, mut audio: Vec<Vec<f32>>, rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<Vec<Vec<f32>>> {
        self.process(&mut audio, rate, values, ctl)?;
        Ok(audio)
    }
    /// Convert to mono: on the whole track the result keeps one channel and the project becomes mono.
    fn makes_mono(&self) -> bool {
        false
    }
}

/// Registry order = processing order in batch and CLI.
pub static EFFECTS: &[&dyn Effect] = &[
    &basic::Mono,
    &basic::RemoveDc,
    &denoise::Denoise,
    &voice::VoiceStyle,
    &pitch::PitchShift,
    &basic::Amplify,
    &normalize::Normalize,
    &basic::FadeIn,
    &basic::FadeOut,
    &basic::Reverse,
    &more::Speed,
    &more::Eq,
    &more::Compressor,
    &more::Filter,
    &more::Drive,
    &more::Pump,
    &more::Echo,
    &more::Reverb,
];

/// What the right panel offers to add, to a block or a track, in this order: each does what no other one can. (Filter is an EQ with the highs down: songs that have one play and show it. A voice's style is its track's, fades are the block's handles.)
pub const LIST: [&str; 9] = ["amplify", "speed", "pitch", "eq", "compressor", "drive", "pump", "echo", "reverb"];
/// What mends a sound: the Effects menu.
pub const CLEAN_UP: [&str; 4] = ["denoise", "remove-dc", "normalize", "mono"];

/// What of `LIST` is offered for the whole track `t`: what runs as the sound goes by. Without audio, not what its sound has knobs for.
pub fn offered_on(t: &Track) -> Vec<&'static str> {
    let audio = t.blocks.iter().any(|b| b.notes().is_none());
    LIST.into_iter().filter(|k| rack::KINDS.contains(k) && (audio || !matches!(*k, "drive" | "echo" | "reverb"))).collect()
}

/// Where the covered audio sits on the timeline: (offset, len) of each block, in buffer order.
pub type Layout = [(u64, u64)];

pub fn find(key: &str) -> Option<&'static dyn Effect> {
    EFFECTS.iter().copied().find(|e| e.key() == key)
}

pub fn defaults(effect: &dyn Effect) -> Vec<f32> {
    effect.params().iter().map(|p| p.default).collect()
}

/// Splits the track at `r` and returns the blocks inside it.
fn covered(t: &mut Track, r: Range<u64>) -> Vec<usize> {
    edit::split(t, r.start);
    edit::split(t, r.end);
    (0..t.blocks.len()).filter(|&i| t.blocks[i].offset >= r.start && t.blocks[i].end() <= r.end).collect()
}

/// The source an effect on `range` can process in place: the covered blocks all come from it,
/// in order without overlap, and nothing else on the track uses it.
fn sole(t: &Track, covered: &[usize]) -> Option<Arc<Source>> {
    // Blocks with effects have a mix that only the copying path bakes in.
    if covered.iter().any(|&i| t.blocks[i].fx.is_some()) {
        return None;
    }
    let s = &t.blocks[*covered.first()?].source;
    let ours = |i: usize| Arc::ptr_eq(&t.blocks[i].source, s);
    let only_covered = (0..t.blocks.len()).all(|i| ours(i) == covered.contains(&i));
    let ordered = covered.windows(2).all(|w| t.blocks[w[0]].start + t.blocks[w[0]].len <= t.blocks[w[1]].start);
    (only_covered && ordered).then(|| s.clone())
}

/// Takes the samples of the covered blocks out of their source when `project` holds the only
/// reference to it, packing them to the front of its buffers: no second copy in memory.
fn take_in_place(t: &mut Track, covered: &[usize]) -> Option<Vec<Vec<f32>>> {
    let s = sole(t, covered)?;
    let husk = Arc::new(s.with_data(Vec::new()));
    for &i in covered {
        t.blocks[i].source = husk.clone();
    }
    let mut data = match Arc::try_unwrap(s) {
        Ok(src) => src.data,
        Err(s) => {
            for &i in covered {
                t.blocks[i].source = s.clone();
            }
            return None;
        }
    };
    for ch in &mut data {
        let mut w = 0;
        for &i in covered {
            let b = &t.blocks[i];
            ch.copy_within(b.start as usize..(b.start + b.len) as usize, w);
            w += b.len as usize;
        }
        ch.truncate(w); // no shrink_to_fit: it would copy the buffer
    }
    Some(data)
}

/// Applies `effect` to the audio covered by `range` on track `t`. The result goes into one new
/// source. When `p` is the only holder of the covered source, its buffer is reused; otherwise the
/// covered audio is copied and the old sources stay. Convert to mono makes the project mono when it covers every track whole.
pub fn apply(p: Project, t: usize, effect: &dyn Effect, values: &[f32], range: Range<u64>, ctl: &TaskCtl) -> Result<Edit> {
    check_values(effect, values)?;
    let rate = p.sample_rate;
    let whole = range.start == 0 && p.tracks.iter().enumerate().all(|(i, k)| k.is_empty() || i == t && range.end >= k.len());
    let to_mono = effect.makes_mono() && whole;
    let mut project = apply_with(p, t, range, to_mono, ctl, |audio, _, ctl| effect.process(audio, rate, values, ctl))?.project;
    if to_mono && project.channels > 1 {
        project.channels = 1;
    }
    Ok(Edit { project, changes: vec![] })
}

pub fn check_values(effect: &dyn Effect, values: &[f32]) -> Result<()> {
    if values.len() != effect.params().len() {
        return err(format!("{}: expected {} values", effect.name(), effect.params().len()));
    }
    effect.params().iter().zip(values).try_for_each(|(param, v)| param.check(*v))
}

/// `apply` with any processing `f` (click repair, which needs to know where the audio sits). The batch window and the CLI only, which
/// write a new file: in a song an effect is a step of the block's chain.
/// `to_mono`: when the range covers the whole track, the result keeps only its first channel (the
/// caller makes the project mono once every track is).
pub fn apply_with(p: Project, t: usize, range: Range<u64>, to_mono: bool, ctl: &TaskCtl, f: impl FnOnce(&mut [Vec<f32>], &Layout, &TaskCtl) -> Result<()>) -> Result<Edit> {
    let whole = range.start == 0 && range.end >= p.tracks[t].len();
    let r = edit::clamp(&p, t, range);
    let (rate, channels) = (p.sample_rate, p.channels);
    let mut project = p;
    let t = &mut project.tracks[t];
    let covered = covered(t, r);
    if covered.is_empty() {
        return Ok(Edit { project, changes: vec![] });
    }
    if let Some(&i) = covered.iter().find(|&&i| t.blocks[i].source.is_missing()) {
        return err(format!("{} is missing. Locate it or remove its block first.", t.blocks[i].source.info.name));
    }
    if covered.iter().any(|&i| !t.blocks[i].source.is_loaded()) {
        return err("This audio could not be read back from disk.");
    }
    let total: u64 = covered.iter().map(|&i| t.blocks[i].len).sum();
    let info = export::best_info(covered.iter().map(|&i| &t.blocks[i].source.info));
    let mut audio = match take_in_place(t, &covered) {
        Some(a) => a,
        None => {
            decode::check_fits(decode::estimate_bytes(total, channels as u64), sys::free_ram())?;
            let mut audio: Vec<Vec<f32>> = (0..channels).map(|_| Vec::with_capacity(total as usize)).collect();
            for &i in &covered {
                let b = &t.blocks[i];
                // The block's volume and fades are baked in: the new audio sounds the same.
                let env = b.env();
                for (c, dst) in audio.iter_mut().enumerate() {
                    let src = &b.source.data[c][b.start as usize..(b.start + b.len) as usize];
                    if env.is_flat() {
                        dst.extend_from_slice(src);
                    } else {
                        dst.extend(src.iter().enumerate().map(|(k, x)| x * env.at(k as i64)));
                    }
                }
            }
            audio
        }
    };
    let layout: Vec<(u64, u64)> = covered.iter().map(|&i| (t.blocks[i].offset, t.blocks[i].len)).collect();
    f(&mut audio, &layout, ctl)?;
    ctl.check()?;
    let mono = to_mono && whole && channels > 1;
    if mono {
        audio.truncate(1);
    }
    let src = Arc::new(Source::new(rate, audio, info));
    let mut pos = 0;
    for &i in &covered {
        t.blocks[i] = Block { offset: t.blocks[i].offset, source: src.clone(), start: pos, len: t.blocks[i].len, fx: None, name: t.blocks[i].name.clone() };
        pos += t.blocks[i].len;
    }
    // The pieces written together are one block again where they touch.
    layout.iter().for_each(|&(offset, _)| edit::join(t, offset));
    Ok(Edit { project, changes: vec![] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{edit::tests::ramp, render::render};

    #[test]
    fn registry_is_consistent() {
        for e in EFFECTS {
            assert!(find(e.key()).is_some());
            for p in e.params() {
                p.check(p.default).unwrap();
            }
        }
    }

    #[test]
    fn a_track_is_offered_the_same_list_without_what_its_sound_has() {
        let notes = crate::core::instrument::render::test_block(48_000, 1, 0, 1000, vec![], Default::default());
        let audio = Block { offset: 2000, source: ramp(48_000, 1, 1000), start: 0, len: 1000, fx: None, name: None };
        let t = |blocks: Vec<Block>| offered_on(&Track::new("t", blocks));
        assert_eq!(t(vec![audio.clone()]), rack::KINDS, "all that runs on a track, in the order of the list");
        assert_eq!(t(vec![notes.clone(), audio]), rack::KINDS, "the sound's knobs do not reach its audio");
        assert_eq!((t(vec![notes]), t(vec![])), (vec!["eq", "compressor", "pump"], vec!["eq", "compressor", "pump"]));
        assert!(LIST.iter().chain(&CLEAN_UP).all(|k| find(k).is_some() && *k != "filter"));
    }

    #[test]
    fn effect_on_part_keeps_layout_and_gaps() {
        let s = ramp(48_000, 1, 10_000);
        let mut p = Project::from_source(s.clone());
        p.tracks[0].blocks = vec![
            Block { offset: 0, source: s.clone(), start: 0, len: 1000, fx: None, name: None },
            Block { offset: 2000, source: s.clone(), start: 5000, len: 1000, fx: None, name: None },
        ];
        let n = find("normalize").unwrap();
        let e = apply(p.clone(), 0, n, &[-6.0], 500..2500, &TaskCtl::default()).unwrap();
        let b = &e.project.tracks[0].blocks;
        let lay: Vec<_> = b.iter().map(|b| (b.offset, b.len)).collect();
        assert_eq!(lay, vec![(0, 500), (500, 500), (2000, 500), (2500, 500)]);
        assert!(Arc::ptr_eq(&b[1].source, &b[2].source));
        assert_eq!(e.project.len(), 3000);
        // Outside the range: untouched. Inside: louder peak = -6 dB.
        let out = render(&e.project, 0..3000);
        assert_eq!(out[0][100], s.data[0][100]);
        let peak = b[1].source.data[0].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((20.0 * peak.log10() + 6.0).abs() < 0.01);
        assert_eq!(out[0][1500], 0.0);
    }

    #[test]
    fn sole_owner_is_processed_in_place() {
        let s = ramp(48_000, 2, 10_000);
        let expect: Vec<Vec<f32>> = s.data.iter().map(|c| [&c[1000..3000], &c[6000..9000]].concat()).collect();
        let ptr = s.data[0].as_ptr();
        let mut p = Project::from_source(s);
        p.tracks[0].blocks = vec![
            Block { offset: 0, source: p.tracks[0].blocks[0].source.clone(), start: 1000, len: 2000, fx: None, name: None },
            Block { offset: 2000, source: p.tracks[0].blocks[0].source.clone(), start: 6000, len: 3000, fx: None, name: None },
        ];
        let gain = find("normalize").unwrap();
        let peak = expect.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
        let e = apply(p, 0, gain, &[-6.0], 0..5000, &TaskCtl::default()).unwrap();
        let b = &e.project.tracks[0].blocks;
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].source.data[0].as_ptr(), ptr, "same buffer, no copy");
        let g = 10f32.powf(-6.0 / 20.0) / peak;
        for (c, ch) in expect.iter().enumerate() {
            assert!(ch.iter().zip(&b[0].source.data[c]).all(|(x, y)| (x * g - y).abs() < 1e-6));
        }
        // Shared elsewhere: copied, the original stays intact.
        let s = ramp(48_000, 1, 1000);
        let keep = Project::from_source(s.clone());
        let e = apply(keep.clone(), 0, gain, &[-1.0], 0..1000, &TaskCtl::default()).unwrap();
        assert!(!Arc::ptr_eq(&e.project.tracks[0].blocks[0].source, &s));
        assert_eq!(render(&keep, 0..1000)[0], s.data[0]);
    }
}

#[cfg(test)]
pub(crate) mod chain_tests;

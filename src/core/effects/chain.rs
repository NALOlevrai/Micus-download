//! Per-block effects, kept apart from the audio: a block holds a `BlockFx` (a chain of steps, a mix of
//! volume and fades, and the audio the chain runs on) and plays a cache made from it, like a note take plays
//! the audio rendered from its notes (see `instrument::render::refresh`). Volume and fades are applied while
//! mixing (`Env`), the other steps are rendered into the cache in the background.

use super::{find, voice, Timing, VoiceFx};
use crate::core::{
    decode, detect, kept,
    instrument::render::audible_end,
    model::Source,
    sys,
    task::TaskCtl,
    Error, Result,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Every kind of step (a chain holds at most one of each), in the order a song's were rendered in before they could be dragged (see `Chain::by_kind`).
pub const ORDER: [&str; 16] = [CLICKS, "denoise", "remove-dc", "speed", "pitch", "reverse", "voice-style", "filter", "drive", "echo", "reverb", "mono", "normalize", "eq", "compressor", "pump"];
/// The step that repairs the clicks it lists (`Step::clicks`), found on the audio under the effects: it runs first. Not an `Effect`: Find clicks makes it.
pub const CLICKS: &str = "repair-clicks";
/// The most an echo or a reverb can add after the audio.
pub const TAIL_CAP_SECS: u64 = 5;
/// What a fade added from the menu or the bubble lasts.
pub const FADE_SECS: f32 = 0.5;

/// One rendered effect of a block: its `effects::find` key, whether it is on (bypass), its values (see `Effect::params`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub key: String,
    pub on: bool,
    pub values: Vec<f32>,
    /// `CLICKS` only: the clicks (start, end), in frames of the audio under the effects, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clicks: Vec<(u64, u64)>,
}

impl Step {
    pub fn new(key: &str, values: Vec<f32>) -> Step {
        Step { key: key.into(), on: true, values, clicks: Vec::new() }
    }

    /// The name shown on the step's line.
    pub fn name(&self) -> Option<&'static str> {
        if self.key == CLICKS { Some("Repair clicks") } else { find(&self.key).map(|e| e.name()) }
    }
}

/// Which part of a chain a new step goes in: the clean-up first, what finishes the sound last.
fn part(key: &str) -> u8 {
    match key {
        CLICKS => 0,
        "denoise" | "remove-dc" => 1,
        "mono" | "normalize" => 3,
        _ => 2,
    }
}

/// The rendered steps of a block, in the order they run (`CLICKS` always first), at most one per kind.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chain(pub Vec<Step>);

impl Chain {
    pub fn get(&self, key: &str) -> Option<&Step> {
        self.0.iter().find(|s| s.key == key)
    }

    /// Adds the step or sets its values (and turns it on).
    pub fn set(&mut self, key: &str, values: Vec<f32>) {
        self.put(Step::new(key, values));
    }

    fn put(&mut self, step: Step) {
        match self.0.iter_mut().find(|s| s.key == step.key) {
            Some(s) => *s = step,
            // A new one goes last of its part.
            None => {
                let at = self.0.iter().rposition(|s| part(&s.key) <= part(&step.key)).map_or(0, |i| i + 1);
                self.0.insert(at, step);
            }
        }
    }

    /// Puts the steps in the order of `keys` (a drag). The clicks stay first: they are places in the audio under the effects.
    pub fn arrange(&mut self, keys: &[&str]) {
        self.0.sort_by_key(|s| if s.key == CLICKS { 0 } else { 1 + keys.iter().position(|k| *k == s.key).unwrap_or(keys.len()) });
    }

    /// In the order every song was rendered in up to v1.11.
    pub fn by_kind(mut self) -> Chain {
        self.arrange(&ORDER);
        self
    }

    /// Whether both sides are the same at its end: Convert to mono is on, with no echo or room after it.
    pub fn ends_mono(&self) -> bool {
        let last = |keys: &[&str]| self.0.iter().rposition(|s| s.on && keys.contains(&s.key.as_str()));
        last(&["mono"]).is_some_and(|m| last(&["echo", "reverb"]).is_none_or(|e| e < m))
    }

    /// Adds `found` to the clicks the block repairs (and turns the step on).
    pub fn add_clicks(&mut self, found: impl IntoIterator<Item = (u64, u64)>) {
        let mut clicks = self.get(CLICKS).map_or(Vec::new(), |s| s.clicks.clone());
        clicks.extend(found);
        clicks.sort_unstable();
        clicks.dedup();
        self.put(Step { clicks, ..Step::new(CLICKS, Vec::new()) });
    }

    pub fn remove(&mut self, key: &str) {
        self.0.retain(|s| s.key != key);
    }

    /// Sets value `param` of the step `key`, if there is one.
    pub fn turn(&mut self, key: &str, param: usize, value: f32) {
        self.0.iter_mut().filter(|s| s.key == key).filter_map(|s| s.values.get_mut(param)).for_each(|v| *v = value);
    }

    /// Bypasses the step `key`, or turns it on again.
    pub fn toggle(&mut self, key: &str) {
        self.0.iter_mut().filter(|s| s.key == key).for_each(|s| s.on = !s.on);
    }

    /// The steps that are on.
    pub fn active(&self) -> Vec<Step> {
        self.0.iter().filter(|s| s.on).cloned().collect()
    }

    /// Without the steps that do not exist (a song written by another version) or whose values are out of range.
    pub fn known(self) -> Chain {
        let ok = |s: &Step| match find(&s.key) {
            Some(e) => ORDER.contains(&s.key.as_str()) && super::check_values(e, &s.values).is_ok(),
            None => s.key == CLICKS && s.clicks.iter().all(|c| c.0 < c.1),
        };
        // Up to v1.9.0 Noise reduction had no amount: all of it.
        let whole = |s: Step| if s.key == "denoise" && s.values.is_empty() { Step { values: vec![100.0], ..s } } else { s };
        Chain(self.0.into_iter().map(whole).filter(ok).collect())
    }

    /// `known`, without what cannot run on a track.
    pub fn live(self) -> Chain {
        Chain(self.known().0.into_iter().filter(|s| super::rack::KINDS.contains(&s.key.as_str())).collect())
    }

    /// `known`, with the steps an older version wrote turned into today's.
    pub fn checked(self) -> Chain {
        // A v0.2.59 Vocoder step (mix, harmony) is the Talk box style with the mix as its Amount.
        let steps: Vec<Step> = self.0.into_iter().map(|s| if s.key == "vocoder" && s.values.len() == 2 { Step { on: s.on, ..Step::new("voice-style", vec![voice::TALK_BOX, s.values[0]]) } } else { s }).collect();
        Chain(steps).known()
    }
}

/// A mix setting that can be bypassed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixStep<T> {
    pub value: T,
    pub on: bool,
}

/// Volume and fades of a block (frames for fades): a multiply while mixing, no render. A fade follows the block's edges.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mix {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_db: Option<MixStep<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<MixStep<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<MixStep<u64>>,
    /// A block split inside a fade: how many frames of the whole block came before this piece, and after it. Its fades are the whole's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<(u64, u64)>,
}

impl Mix {
    /// The mix of the piece `from..from + len` of a block of `whole` frames: every frame keeps the gain it had.
    pub fn cut(&self, whole: u64, from: u64, len: u64) -> Mix {
        let (b, a) = self.within.unwrap_or_default();
        let (before, after) = (b.saturating_add(from), a.saturating_add(whole.saturating_sub(from + len)));
        // A fade that is over before the piece (or begins after it) goes; `within` is only needed when a fade is cut in two.
        let fade_in = self.fade_in.filter(|f| f.value > before);
        let fade_out = self.fade_out.filter(|f| f.value > after);
        let split = fade_in.is_some_and(|f| before > 0 || f.value > len) || fade_out.is_some_and(|f| after > 0 || f.value > len);
        Mix { volume_db: self.volume_db, fade_in, fade_out, within: split.then_some((before, after)) }
    }

    /// The mix of two touching pieces made one again.
    pub fn joined(&self, right: &Mix) -> Mix {
        let (before, after) = (self.within.unwrap_or_default().0, right.within.unwrap_or_default().1);
        Mix { volume_db: self.volume_db, fade_in: self.fade_in, fade_out: right.fade_out, within: (before + after > 0).then_some((before, after)) }
    }

    pub fn is_empty(&self) -> bool {
        self.volume_db.is_none() && self.fade_in.is_none() && self.fade_out.is_none()
    }
}

/// `Mix` ready to evaluate for a block of `len` frames.
#[derive(Clone, Copy, Debug)]
pub struct Env {
    gain: f32,
    fin: u64,
    fout: u64,
    len: u64,
    /// Where the block starts in the block its fades are made for, and that one's length (`Mix::within`).
    before: u64,
    whole: u64,
    /// Short fades where a block with effects ends on a gap but its audio goes on (an echo's tail, a trim): no click.
    ein: u64,
    eout: u64,
}

impl Env {
    pub fn new(m: &Mix, len: u64) -> Env {
        let (before, after) = m.within.unwrap_or_default();
        let whole = before.saturating_add(len).saturating_add(after);
        let gain = m.volume_db.filter(|v| v.on).map_or(1.0, |v| 10f32.powf(v.value / 20.0));
        let fin = m.fade_in.filter(|v| v.on).map_or(0, |v| v.value).min(whole);
        let fout = m.fade_out.filter(|v| v.on).map_or(0, |v| v.value).min(whole - fin);
        Env { gain, fin, fout, len, before, whole, ein: 0, eout: 0 }
    }

    pub fn with_edges(self, ein: u64, eout: u64) -> Env {
        Env { ein: ein.min(self.len), eout: eout.min(self.len), ..self }
    }

    pub fn is_flat(&self) -> bool {
        self.gain == 1.0 && self.fin == 0 && self.fout == 0 && self.ein == 0 && self.eout == 0
    }

    /// Gain at frame `pos` of the block (outside it: the value at the nearest edge).
    pub fn at(&self, pos: i64) -> f32 {
        let pos = pos.clamp(0, self.len.saturating_sub(1) as i64) as u64;
        let (mut g, at) = (self.gain, pos + self.before);
        if at < self.fin {
            g *= (at as f32 + 0.5) / self.fin as f32;
        }
        if self.fout > 0 && at + self.fout >= self.whole {
            g *= ((self.whole - at) as f32 - 0.5) / self.fout as f32;
        }
        if pos < self.ein {
            g *= (pos as f32 + 0.5) / self.ein as f32;
        }
        if self.eout > 0 && pos + self.eout >= self.len {
            g *= ((self.len - pos) as f32 - 0.5) / self.eout as f32;
        }
        g
    }
}

/// What a cache was rendered from. A value: no `Arc` to the audio, which history may unload.
#[derive(Clone, Debug, PartialEq)]
pub struct FxKey {
    pub dry_id: u64,
    pub dry_start: u64,
    pub dry_len: u64,
    /// The steps that are on.
    pub chain: Vec<Step>,
    /// The track's voice setting and instrument when the block's track is a voice track: it runs before the first step that shapes the tone (see `render`).
    pub voice: Option<VoiceFx>,
}

/// The effects of a block: what to render (`chain`, over `dry_start..dry_start+dry_len` of `dry`) and the mix.
#[derive(Clone)]
pub struct BlockFx {
    pub chain: Chain,
    pub mix: Mix,
    pub dry: Arc<Source>,
    pub dry_start: u64,
    pub dry_len: u64,
}

impl BlockFx {
    /// No steps and no mix.
    pub fn is_empty(&self) -> bool {
        self.chain.0.is_empty() && self.mix.is_empty()
    }

    /// `None` when no step is on: the block plays the dry. `voice`: its track's (see `Track::voice`), for audio only.
    pub fn key(&self, voice: Option<&VoiceFx>) -> Option<FxKey> {
        let chain = self.chain.active();
        let voice = voice.filter(|_| self.dry.notes.is_none()).cloned();
        (!chain.is_empty() || voice.is_some()).then(|| FxKey { dry_id: self.dry.id, dry_start: self.dry_start, dry_len: self.dry_len, chain, voice })
    }

    /// The same effects and dry range with another mix.
    pub fn with_mix(&self, mix: Mix) -> Arc<BlockFx> {
        Arc::new(BlockFx { mix, ..self.clone() })
    }

    /// Whether `other` renders the same cache and can share the volume (touching pieces of one block merge into one).
    pub fn continues(&self, other: &BlockFx) -> bool {
        self.dry.id == other.dry.id && self.dry_start == other.dry_start && self.dry_len == other.dry_len && self.chain == other.chain && self.mix.volume_db == other.mix.volume_db
    }
}

/// Where the parts of a cache come from: body (the dry range, played at `speed`, maybe reversed) then the tail an echo or reverb adds.
#[derive(Clone, Copy, Debug)]
pub struct Geo {
    pub speed: f64,
    pub reverse: bool,
    pub dry_len: u64,
    pub body: u64,
    pub frames: u64,
}

impl Geo {
    /// The geometry of the cache of `key`, which has `frames` frames.
    pub fn of(key: &FxKey, frames: u64) -> Geo {
        let speed = key.chain.iter().find(|s| s.key == "speed").map_or(1.0, |s| s.values[0] as f64);
        let reverse = key.chain.iter().any(|s| s.key == "reverse");
        let body = body_len(key.dry_len, speed);
        Geo { speed, reverse, dry_len: key.dry_len, body, frames: frames.max(body) }
    }

    pub fn tail(&self) -> u64 {
        self.frames - self.body
    }

    /// A position in the body (0..=body) as a position in the dry range.
    pub fn to_dry(&self, p: u64) -> u64 {
        let p = p.min(self.body);
        let d = if self.reverse { self.body - p } else { p };
        ((d as f64 * self.speed).round() as u64).min(self.dry_len)
    }

    /// A position in the dry range as a position in the body.
    pub fn from_dry(&self, d: u64) -> u64 {
        let p = ((d.min(self.dry_len) as f64 / self.speed).round() as u64).min(self.body);
        if self.reverse { self.body - p } else { p }
    }
}

/// Frames of the dry range once played at `speed`.
pub fn body_len(dry_len: u64, speed: f64) -> u64 {
    (dry_len as f64 / speed).ceil() as u64
}

/// A menu command on a block: volume and fades go to the mix (a fade lasts `FADE_SECS`), Reverse toggles, the rest sets its step.
pub fn add(fx: &mut BlockFx, key: &str, values: &[f32], rate: u32) {
    let fade = MixStep { value: (FADE_SECS * rate as f32) as u64, on: true };
    // A fade set by hand is this block's own, whatever it was cut from.
    if key.starts_with("fade-") {
        fx.mix.within = None;
    }
    match key {
        "amplify" => fx.mix.volume_db = Some(MixStep { value: values[0], on: true }),
        "fade-in" => fx.mix.fade_in = Some(fade),
        "fade-out" => fx.mix.fade_out = Some(fade),
        "reverse" if fx.chain.get("reverse").is_some() => fx.chain.remove("reverse"),
        _ => fx.chain.set(key, values.to_vec()),
    }
}

/// The bubble's "+ Effect": the step with the values the menu starts from.
pub fn add_default(fx: &mut BlockFx, key: &str, rate: u32) {
    add(fx, key, &find(key).map(super::defaults).unwrap_or_default(), rate);
}

/// Sets value `param` of the setting `key` (a fade takes seconds). Nothing happens when the block has no such setting.
pub fn set_value(fx: &mut BlockFx, key: &str, param: usize, value: f32, rate: u32) {
    let frames = (value.max(0.0) * rate as f32).round() as u64;
    if key.starts_with("fade-") {
        fx.mix.within = None;
    }
    match key {
        // The block's volume line creates the setting when the block has none.
        "amplify" => fx.mix.volume_db.get_or_insert(MixStep { value, on: true }).value = value,
        "fade-in" => fx.mix.fade_in.iter_mut().for_each(|s| s.value = frames),
        "fade-out" => fx.mix.fade_out.iter_mut().for_each(|s| s.value = frames),
        _ => fx.chain.turn(key, param, value),
    }
}

/// Whether the block has the setting `key`, and if so whether it is on.
pub fn state(fx: &BlockFx, key: &str) -> Option<bool> {
    match key {
        "amplify" => fx.mix.volume_db.map(|s| s.on),
        "fade-in" => fx.mix.fade_in.map(|s| s.on),
        "fade-out" => fx.mix.fade_out.map(|s| s.on),
        _ => fx.chain.get(key).map(|s| s.on),
    }
}

/// Bypasses the setting `key`, or turns it on again.
pub fn toggle(fx: &mut BlockFx, key: &str) {
    match key {
        "amplify" => fx.mix.volume_db.iter_mut().for_each(|s| s.on = !s.on),
        "fade-in" => fx.mix.fade_in.iter_mut().for_each(|s| s.on = !s.on),
        "fade-out" => fx.mix.fade_out.iter_mut().for_each(|s| s.on = !s.on),
        _ => fx.chain.toggle(key),
    }
}

/// Takes the setting `key` off the block.
pub fn remove(fx: &mut BlockFx, key: &str) {
    match key {
        "amplify" => fx.mix.volume_db = None,
        "fade-in" => fx.mix.fade_in = None,
        "fade-out" => fx.mix.fade_out = None,
        _ => fx.chain.remove(key),
    }
}

/// The cache of `key` made from `dry`: the chain on the range, then the tail up to where it falls under -60 dB.
/// Deterministic: the same key and dry give the same samples.
pub fn render(dry: &Source, key: &FxKey, ctl: &TaskCtl) -> Result<Source> {
    let (start, len) = (key.dry_start as usize, key.dry_len as usize);
    let channels = dry.channels() as u64;
    decode::check_fits(decode::estimate_bytes((len as u64 + dry.rate as u64 * TAIL_CAP_SECS) * 2, channels), sys::free_ram()).map_err(|_| Error::Msg("Too long for effects.".into()))?;
    let made = |audio| {
        let mut out = Source::new(dry.rate, audio, dry.info.clone());
        out.fx_key = Some(key.clone());
        out
    };
    if let Some(audio) = kept::effects(dry, key).map(|f| kept::read(&f, ctl)).transpose()?.flatten() {
        return Ok(made(audio));
    }
    let mut audio: Vec<Vec<f32>> = dry.data.iter().map(|c| c[start.min(c.len())..(start + len).min(c.len())].to_vec()).collect();
    let mut body = audio.first().map_or(0, Vec::len);
    let mut padded = false;
    // The track's voice sings what is cleaned up and moved in time or pitch, before anything that shapes the tone.
    let mut ops: Vec<std::result::Result<&Step, &VoiceFx>> = key.chain.iter().map(Ok).collect();
    if let Some(v) = &key.voice {
        let raw = |s: &Step| part(&s.key) < 2 || matches!(s.key.as_str(), "speed" | "pitch" | "reverse");
        ops.insert(key.chain.iter().position(|s| !raw(s)).unwrap_or(ops.len()), Err(v));
    }
    for (i, op) in ops.iter().enumerate() {
        ctl.set_part(i, ops.len());
        let tail = match op {
            Ok(step) => find(&step.key).is_some_and(|e| e.timing() == Timing::Tail),
            Err(_) => true,
        };
        if tail && !padded {
            let pad = (dry.rate as u64 * TAIL_CAP_SECS) as usize;
            audio.iter_mut().for_each(|c| c.resize(c.len() + pad, 0.0));
            padded = true;
        }
        match op {
            // What rings on would come before the sound: it is cut where the sound ends, with a short fade.
            // shortcut: the reversed tail is not heard, let a block begin before its sound if someone asks for it.
            Ok(step) if step.key == "reverse" && padded => {
                let fade = (dry.rate as usize / 200).min(body);
                for c in &mut audio {
                    c.truncate(body);
                    c[body - fade..].iter_mut().rev().enumerate().for_each(|(i, x)| *x *= (i as f32 + 0.5) / fade as f32);
                    c.reverse();
                }
                padded = false;
            }
            Ok(step) if step.key == CLICKS => {
                let clicks: Vec<_> = step.clicks.iter().map(|&(s, e)| s..e).collect();
                detect::repair(&mut audio, &[(key.dry_start, body as u64)], &clicks);
            }
            Ok(step) => {
                let Some(e) = find(&step.key) else { continue };
                audio = e.render(audio, dry.rate, &step.values, ctl)?;
                if padded && e.timing() == Timing::Stretch {
                    body = (body_len(body as u64, step.values[0] as f64) as usize).min(audio.first().map_or(0, Vec::len));
                }
            }
            Err(v) => voice::render_fx(&mut audio, dry.rate, v, ctl)?,
        }
        if !padded {
            body = audio.first().map_or(0, Vec::len);
        }
    }
    if padded {
        let end = (audible_end(&audio) as usize).clamp(body, body + (dry.rate as u64 * TAIL_CAP_SECS) as usize);
        audio.iter_mut().for_each(|c| c.truncate(end));
    }
    Ok(made(audio))
}
